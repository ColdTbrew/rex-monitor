use anyhow::{Context, Result};
use serde::Deserialize;
#[cfg(unix)]
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

const COLLECTOR_LUA: &str = include_str!("../lua/collector.lua");
const PROBE_LINUX: &str = include_str!("../probe/linux.sh");
const RESTART_MIN: Duration = Duration::from_secs(2);
const RESTART_MAX: Duration = Duration::from_secs(30);
const HEALTHY_RUN: Duration = Duration::from_secs(60);
const STALE_FILES: Duration = Duration::from_secs(60);

#[derive(Debug, Deserialize, serde::Serialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Event {
    Hello {
        hosts: Vec<String>,
    },
    State {
        host: String,
        state: String,
        err: Option<String>,
    },
    Frame {
        host: String,
        block: Option<String>,
        rtt_ms: Option<u32>,
        body: String,
    },
    Meta {
        host: String,
        version: Option<String>,
        rev: Option<u32>,
    },
    Tick {
        seq: u64,
    },
    Fatal {
        err: String,
    },
    Upgrade {
        version: String,
    },
    Bye,
    #[serde(skip)]
    Exited(String),
}

#[derive(Debug, Default, Clone, PartialEq, Deserialize, serde::Serialize)]
pub struct Control {
    pub quit: bool,
    pub paused: bool,
    pub detail: Option<String>,
}

#[derive(serde::Serialize)]
struct Wire<'a> {
    nonce: &'a str,
    #[serde(flatten)]
    control: &'a Control,
    interval: u32,
    beat: u64,
}

struct Shared {
    control: Control,
    beat: u64,
}

mod share;
pub use share::Collector;

struct Worker {
    ctl_path: PathBuf,
    #[cfg(unix)]
    fifo_path: PathBuf,
    log_path: PathBuf,
    nonce: String,
    interval: u32,
    shared: Arc<Mutex<Shared>>,
    pid: Arc<Mutex<u32>>,
    stop: watch::Sender<bool>,
    supervisor: tokio::task::JoinHandle<()>,
}

pub fn hash8(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{:08x}", (h >> 32) as u32 ^ h as u32)
}

pub fn asset_name(stem: &str, ext: &str, body: &str) -> String {
    format!("{stem}-{}.{ext}", hash8(body))
}

fn install(dir: &Path, name: &str, body: &str) -> Result<PathBuf> {
    let p = dir.join(name);
    if std::fs::read_to_string(&p).ok().as_deref() != Some(body) {
        let tmp = dir.join(format!(".{name}.{}", std::process::id()));
        std::fs::write(&tmp, body)?;
        std::fs::rename(&tmp, &p)?;
    }
    Ok(p)
}

fn install_assets(dir: &Path) -> Result<(PathBuf, PathBuf)> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok((
        install(
            dir,
            &asset_name("collector", "lua", COLLECTOR_LUA),
            COLLECTOR_LUA,
        )?,
        install(dir, &asset_name("linux", "sh", PROBE_LINUX), PROBE_LINUX)?,
    ))
}

pub fn sweep(dir: &Path, own_pid: u32, max_age: Duration) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(pid) = name
            .strip_prefix("ctl-")
            .and_then(|n| n.strip_suffix(".json"))
        else {
            continue;
        };
        if pid == own_pid.to_string() {
            continue;
        }
        let stale = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|d| d > max_age);
        if stale {
            let _ = std::fs::remove_file(e.path());
            let _ = std::fs::remove_file(dir.join(format!("events-{pid}.fifo")));
            let _ = std::fs::remove_file(dir.join(format!("collector-{pid}.log")));
        }
    }
}

fn tail(path: &Path) -> Option<String> {
    let s = std::fs::read_to_string(path).ok()?;
    s.lines()
        .rev()
        .find(|l| !l.trim().is_empty() && !l.starts_with("running:"))
        .map(str::to_string)
}

pub fn state_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("rex-monitor")
}

fn write_ctl(path: &Path, nonce: &str, interval: u32, sh: &Shared) {
    let tmp = path.with_extension("tmp");
    let wire = Wire {
        nonce,
        control: &sh.control,
        interval,
        beat: sh.beat,
    };
    if let Ok(s) = serde_json::to_string(&wire) {
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

pub fn next_backoff(cur: Duration, ran_for: Duration) -> Duration {
    if ran_for >= HEALTHY_RUN {
        RESTART_MIN
    } else {
        (cur * 2).min(RESTART_MAX)
    }
}

struct Launch {
    lua: PathBuf,
    probe: PathBuf,
    ctl: PathBuf,
    #[cfg(unix)]
    fifo: PathBuf,
    log: PathBuf,
    nonce: String,
    interval: u32,
    hosts: Vec<String>,
}

impl Launch {
    fn spawn(&self) -> Result<tokio::process::Child> {
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log)?;
        let mut cmd = Command::new("rex");
        cmd.arg("do")
            .arg(&self.lua)
            .arg(format!("probe={}", self.probe.display()))
            .arg(format!("ctl={}", self.ctl.display()))
            .arg(format!("nonce={}", self.nonce))
            .arg(concat!("monitor_version=", env!("CARGO_PKG_VERSION")))
            .arg(format!("interval={}", self.interval));
        if !self.hosts.is_empty() {
            cmd.arg(format!("hosts={}", self.hosts.join(",")));
        }
        cmd.stdin(Stdio::null())
            .stderr(Stdio::from(log))
            .kill_on_drop(false);
        #[cfg(unix)]
        cmd.arg(format!("events={}", self.fifo.display()))
            .stdout(Stdio::null())
            .process_group(0);
        // Windows has no mkfifo or SIGPIPE. Use the child's private stdout
        // pipe, with one flushed JSON event per line and no extra console.
        #[cfg(windows)]
        cmd.arg("events=stdout")
            .stdout(Stdio::piped())
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        cmd.spawn().context("starting `rex do` (is rex on PATH?)")
    }
}

impl Worker {
    pub fn spawn(
        hosts: &[String],
        interval: u32,
        tx: mpsc::UnboundedSender<Event>,
    ) -> Result<Self> {
        let dir = state_dir();
        let (lua, probe) = install_assets(&dir)?;
        let pid = std::process::id();
        sweep(&dir, pid, STALE_FILES);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let nonce = hash8(&format!("{pid}-{nanos}"));
        let ctl_path = dir.join(format!("ctl-{pid}.json"));
        let log_path = dir.join(format!("collector-{pid}.log"));
        let shared = Arc::new(Mutex::new(Shared {
            control: Control::default(),
            beat: 0,
        }));
        write_ctl(
            &ctl_path,
            &nonce,
            interval,
            &shared.lock().expect("fresh lock"),
        );

        #[cfg(unix)]
        let fifo_path = {
            let fifo_path = dir.join(format!("events-{pid}.fifo"));
            let _ = std::fs::remove_file(&fifo_path);
            let ok = std::process::Command::new("mkfifo")
                .arg(&fifo_path)
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            anyhow::ensure!(ok, "mkfifo {} failed", fifo_path.display());
            let fifo = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&fifo_path)
                .context("opening event fifo")?;
            let tx_fifo = tx.clone();
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(fifo).lines() {
                    let Ok(line) = line else { break };
                    if let Ok(ev) = serde_json::from_str::<Event>(&line) {
                        if tx_fifo.send(ev).is_err() {
                            break;
                        }
                    }
                }
            });

            fifo_path
        };

        let launch = Launch {
            lua,
            probe,
            ctl: ctl_path.clone(),
            #[cfg(unix)]
            fifo: fifo_path.clone(),
            log: log_path.clone(),
            nonce: nonce.clone(),
            interval,
            hosts: hosts.to_vec(),
        };
        let first = launch.spawn()?;
        let child_pid = Arc::new(Mutex::new(first.id().unwrap_or(0)));
        let (stop, mut stop_rx) = watch::channel(false);
        let pid_slot = child_pid.clone();
        let grace = Duration::from_secs(interval as u64 + 2);
        let supervisor = tokio::spawn(async move {
            let mut backoff = RESTART_MIN;
            let mut child = Some(first);
            loop {
                let started = Instant::now();
                if let Some(mut c) = child.take() {
                    #[cfg(windows)]
                    if let Some(stdout) = c.stdout.take() {
                        let sink = tx.clone();
                        tokio::spawn(async move {
                            use tokio::io::{AsyncBufReadExt, BufReader};
                            let mut lines = BufReader::new(stdout).lines();
                            while let Ok(Some(line)) = lines.next_line().await {
                                if let Ok(event) = serde_json::from_str::<Event>(&line)
                                    && sink.send(event).is_err()
                                {
                                    break;
                                }
                            }
                        });
                    }
                    tokio::select! {
                        _ = c.wait() => {}
                        _ = stop_rx.changed() => {
                            if tokio::time::timeout(grace, c.wait()).await.is_err() {
                                let _ = c.kill().await;
                            }
                            return;
                        }
                    }
                    let why = tail(&launch.log).unwrap_or_else(|| "collector stopped".into());
                    let _ = tx.send(Event::Exited(why));
                    backoff = next_backoff(backoff, started.elapsed());
                }
                tokio::select! {
                    _ = tokio::time::sleep(backoff) => {}
                    _ = stop_rx.changed() => return,
                }
                match launch.spawn() {
                    Ok(c) => {
                        if let Ok(mut g) = pid_slot.lock() {
                            *g = c.id().unwrap_or(0);
                        }
                        child = Some(c);
                    }
                    Err(e) => {
                        let _ = tx.send(Event::Exited(e.to_string()));
                        backoff = (backoff * 2).min(RESTART_MAX);
                    }
                }
            }
        });
        Ok(Self {
            ctl_path,
            #[cfg(unix)]
            fifo_path,
            log_path,
            nonce,
            interval,
            shared,
            pid: child_pid,
            stop,
            supervisor,
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid.lock().map(|g| *g).unwrap_or(0)
    }

    pub fn control(&self, c: &Control) {
        if let Ok(mut g) = self.shared.lock() {
            g.control = c.clone();
            write_ctl(&self.ctl_path, &self.nonce, self.interval, &g);
        }
    }

    pub fn beat(&self) {
        if let Ok(mut g) = self.shared.lock() {
            g.beat += 1;
            write_ctl(&self.ctl_path, &self.nonce, self.interval, &g);
        }
    }

    pub async fn shutdown(self) {
        self.control(&Control {
            quit: true,
            ..Default::default()
        });
        let _ = self.stop.send(true);
        let _ = self.supervisor.await;
        let _ = std::fs::remove_file(&self.ctl_path);
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.fifo_path);
        let _ = std::fs::remove_file(&self.log_path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_names_follow_content() {
        let a = asset_name("collector", "lua", "print(1)");
        let b = asset_name("collector", "lua", "print(2)");
        assert_ne!(a, b);
        assert_eq!(a, asset_name("collector", "lua", "print(1)"));
        assert!(
            a.starts_with("collector-")
                && a.ends_with(".lua")
                && a.len() == "collector-".len() + 8 + 4
        );
    }

    #[test]
    fn backoff_doubles_and_resets_after_a_healthy_run() {
        let mut b = RESTART_MIN;
        for _ in 0..10 {
            b = next_backoff(b, Duration::from_secs(1));
        }
        assert_eq!(b, RESTART_MAX);
        assert_eq!(next_backoff(b, Duration::from_secs(120)), RESTART_MIN);
    }

    #[test]
    fn sweep_removes_only_old_foreign_files() {
        let dir = std::env::temp_dir().join(format!("rexmon-sweep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for p in ["ctl-1.json", "events-1.fifo", "ctl-2.json"] {
            std::fs::write(dir.join(p), "{}").unwrap();
        }
        std::thread::sleep(Duration::from_millis(20));
        sweep(&dir, 2, Duration::from_millis(1));
        assert!(!dir.join("ctl-1.json").exists());
        assert!(!dir.join("events-1.fifo").exists());
        assert!(dir.join("ctl-2.json").exists(), "own ctl file kept");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn lua_collector_scenarios() {
        if std::process::Command::new("lua5.1")
            .arg("-v")
            .output()
            .is_err()
        {
            eprintln!("lua5.1 not installed, skipping");
            return;
        }
        let root = env!("CARGO_MANIFEST_DIR");
        let out = std::process::Command::new("lua5.1")
            .args([&format!("{root}/tests/collector_harness.lua"), root])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{text}{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
