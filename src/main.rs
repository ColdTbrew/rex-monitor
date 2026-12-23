mod collector;
mod discovery;
mod frame;
mod model;
mod plugin;
mod ui;
mod update;

use anyhow::Result;
use clap::Parser;
use collector::{Collector, Event};
use model::{Host, Link};
use std::time::Instant;
use tokio::sync::mpsc;

#[derive(Parser, Debug)]
#[command(
    version,
    args_conflicts_with_subcommands = true,
    about = "Live resource monitor for the hosts of your Rex servers"
)]
pub struct Args {
    #[command(subcommand)]
    command: Option<Command>,
    #[arg(
        long,
        value_delimiter = ',',
        help = "Rex host labels to watch (default: all from `rex hosts`)"
    )]
    pub hosts: Vec<String>,
    #[arg(long, default_value_t = 2, help = "Seconds between samples", value_parser = clap::value_parser!(u32).range(1..=60))]
    pub interval: u32,
    #[arg(long, help = "Print JSON lines per sample instead of the dashboard")]
    pub dump: bool,
    #[arg(
        long,
        default_value_t = 0,
        help = "With --dump, stop after N samples per host"
    )]
    pub count: u32,
    /// Check GitHub for a newer stable release and exit
    #[arg(long, conflicts_with_all = ["update", "dump"])]
    pub check_update: bool,
    /// Verify and install the latest stable release, then exit
    #[arg(long, conflicts_with_all = ["dump", "no_auto_update"])]
    pub update: bool,
    /// Disable background updates for this dashboard
    #[arg(long)]
    pub no_auto_update: bool,
}

#[derive(Debug, clap::Subcommand)]
enum Command {
    /// Manage Rex dashboard actions and shortcuts
    #[command(subcommand)]
    Rex(plugin::Action),
    /// Invoked by the previous binary after a manual replacement.
    #[command(hide = true)]
    SyncPlugin,
}

pub fn apply_event(hosts: &mut Vec<Host>, ev: &Event, now: Instant) -> Option<usize> {
    let find = |hosts: &mut Vec<Host>, name: &str| -> usize {
        match hosts.iter().position(|h| h.name == name) {
            Some(i) => i,
            None => {
                hosts.push(Host::new(name));
                hosts.len() - 1
            }
        }
    };
    match ev {
        Event::Hello { hosts: names } => {
            for n in names {
                find(hosts, n);
            }
            None
        }
        Event::State { host, state, err } => {
            let i = find(hosts, host);
            hosts[i].link = match state.as_str() {
                "online" => Link::Online,
                "offline" => Link::Offline,
                "paused" => hosts[i].link,
                _ => Link::Connecting,
            };
            hosts[i].error = err.clone();
            Some(i)
        }
        Event::Meta { host, version, rev } => {
            let i = find(hosts, host);
            hosts[i].version = version.clone();
            hosts[i].rev = *rev;
            Some(i)
        }
        Event::Frame {
            host, block, body, ..
        } => {
            let f = frame::parse(body)?;
            let i = find(hosts, host);
            if !hosts[i].accept(block.as_deref(), f.seq) {
                return None;
            }
            hosts[i].apply(f, now);
            Some(i)
        }
        _ => None,
    }
}

#[cfg(windows)]
pub async fn terminated() {
    use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_logoff, ctrl_shutdown};
    let mut interrupt = ctrl_break().expect("Ctrl+Break handler");
    let mut close = ctrl_close().expect("console close handler");
    let mut logoff = ctrl_logoff().expect("logoff handler");
    let mut shutdown = ctrl_shutdown().expect("shutdown handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = interrupt.recv() => {}
        _ = close.recv() => {}
        _ = logoff.recv() => {}
        _ = shutdown.recv() => {}
    }
}

#[cfg(unix)]
pub async fn terminated() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut hup = signal(SignalKind::hangup()).expect("SIGHUP handler");
    let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = hup.recv() => {}
        _ = term.recv() => {}
    }
}

pub async fn resolve_hosts(args: &Args) -> Vec<String> {
    if !args.hosts.is_empty() {
        return args.hosts.clone();
    }
    match discovery::discover().await {
        Ok(h) => h,
        Err(e) => {
            eprintln!("rex-monitor: {e:#}; falling back to rex.servers()");
            Vec::new()
        }
    }
}

async fn dump(args: &Args) -> Result<()> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let wanted = resolve_hosts(args).await;
    let col = Collector::spawn(&wanted, args.interval, tx)?;
    let mut hosts = Vec::new();
    let mut failure = None;
    let mut samples: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    let stop = terminated();
    tokio::pin!(stop);
    loop {
        tokio::select! {
            ev = rx.recv() => {
                let Some(ev) = ev else { break };
                match &ev {
                    Event::Fatal { err } => { failure = Some(err.clone()); break; }
                    Event::Upgrade { version } => {
                        failure = Some(format!("v{version} required. Run rex-monitor --update"));
                        break;
                    }
                    Event::State { err: Some(err), .. } if err.starts_with("legacy probe:") => {
                        failure = Some(err.clone());
                        break;
                    }
                    Event::Exited(msg) => {
                        eprintln!("collector exited ({msg}), restarting");
                        continue;
                    }
                    _ => {}
                }
                if let Some(i) = apply_event(&mut hosts, &ev, Instant::now()) {
                    let h = &hosts[i];
                    if matches!(ev, Event::Frame { .. }) && h.cpu_pct.is_some() {
                        println!("{}", serde_json::json!({
                            "host": h.name, "cpu": h.cpu_pct, "mem": h.mem_pct(),
                            "load1": h.frame.as_ref().map(|f| f.load[0]),
                            "rx_bps": h.rx_bps, "tx_bps": h.tx_bps, "gpu": h.gpu_avg(),
                            "disk_max": h.disk_max().map(|m| (m.path.clone(), 100.0 * m.used_kb as f64 / m.size_kb as f64)),
                            "vram": h.vram_pct(), "shm": h.shm_pct(), "oom_kills": h.oom_kills,
                            "throttle": h.throttled(),
                            "jobs": h.jobs.iter().map(|j| serde_json::json!({
                                "name": j.name(), "user": j.user, "gpus": j.gpus, "vram_mib": j.vram_mib,
                            })).collect::<Vec<_>>(),
                        }));
                        *samples.entry(h.name.clone()).or_default() += 1;
                        if args.count > 0 && wanted.iter().all(|w| samples.get(w.as_str()).is_some_and(|&n| n >= args.count)) { break; }
                    } else if let Event::State { host, state, err } = &ev {
                        eprintln!("{host}: {state}{}", err.as_deref().map(|e| format!(" ({e})")).unwrap_or_default());
                    }
                }
            }
            _ = &mut stop => break,
        }
    }
    col.shutdown().await;
    if let Some(err) = failure {
        anyhow::bail!("collector: {err}");
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args = Args::parse();
    match args.command {
        Some(Command::Rex(action)) => return plugin::run(action),
        Some(Command::SyncPlugin) => return plugin::sync_if_installed(),
        None => {}
    }
    if args.update || args.check_update {
        return update::manual(args.update);
    }
    if args.dump {
        return dump(&args).await;
    }
    // Background upgrades re-exec here. A config error must not disable the TUI.
    if let Err(err) = plugin::sync_if_installed() {
        eprintln!("Rex plugin sync failed: {err:#}. Check rex-monitor rex status");
    }
    ui::run(&args).await
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    #[test]
    fn plugin_commands_are_separate_from_monitoring() {
        for action in ["install", "status", "uninstall"] {
            let args = Args::try_parse_from(["rex-monitor", "rex", action]).unwrap();
            assert!(matches!(args.command, Some(Command::Rex(_))));
        }
        assert!(Args::try_parse_from(["rex-monitor", "rex"]).is_err());
        assert!(Args::try_parse_from(["rex-monitor", "--dump", "rex", "install"]).is_err());
        assert!(
            Args::try_parse_from(["rex-monitor"])
                .unwrap()
                .command
                .is_none()
        );
    }
}
