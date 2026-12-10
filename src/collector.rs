use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::io::BufRead;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

const COLLECTOR_LUA: &str = include_str!("../lua/collector.lua");
const PROBE_LINUX: &str = include_str!("../probe/linux.sh");

#[derive(Debug, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Event {
    Hello { hosts: Vec<String> },
    State { host: String, state: String, err: Option<String> },
    Frame { host: String, body: String },
    Meta { host: String, version: Option<String>, rev: Option<u32> },
    Fatal { err: String },
    Bye,
    #[serde(skip)]
    Exited(String),
}

#[derive(Debug, Default, Clone, PartialEq, serde::Serialize)]
pub struct Control {
    pub quit: bool,
    pub paused: bool,
    pub detail: Option<String>,
}

#[derive(serde::Serialize)]
struct Wire<'a> {
    #[serde(flatten)]
    control: &'a Control,
    beat: u64,
}

struct Shared {
    control: Control,
    beat: u64,
}

pub struct Collector {
    child: Child,
    ctl_path: PathBuf,
    fifo_path: PathBuf,
    shared: Arc<Mutex<Shared>>,
    heartbeat: tokio::task::JoinHandle<()>,
}

fn write_ctl(path: &Path, sh: &Shared) {
    let tmp = path.with_extension("tmp");
    if let Ok(s) = serde_json::to_string(&Wire { control: &sh.control, beat: sh.beat }) {
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

fn install_assets(dir: &Path) -> Result<(PathBuf, PathBuf)> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let write = |name: &str, body: &str| -> Result<PathBuf> {
        let p = dir.join(name);
        if std::fs::read_to_string(&p).ok().as_deref() != Some(body) {
            let tmp = dir.join(format!(".{name}.{}", std::process::id()));
            std::fs::write(&tmp, body)?;
            std::fs::rename(&tmp, &p)?;
        }
        Ok(p)
    };
    Ok((write("collector.lua", COLLECTOR_LUA)?, write("linux.sh", PROBE_LINUX)?))
}

fn sweep(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(pid) = name.strip_prefix("ctl-").and_then(|n| n.strip_suffix(".json")) else { continue };
        let stale = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d > Duration::from_secs(120));
        if stale {
            let _ = std::fs::remove_file(e.path());
            let _ = std::fs::remove_file(dir.join(format!("events-{pid}.fifo")));
            let _ = std::fs::remove_file(dir.join(format!("collector-{pid}.log")));
        }
    }
}

fn tail(path: &Path) -> Option<String> {
    let s = std::fs::read_to_string(path).ok()?;
    s.lines().rev().find(|l| !l.trim().is_empty() && !l.starts_with("running:")).map(str::to_string)
}

pub fn state_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("rex-monitor")
}

impl Collector {
    pub fn spawn(hosts: &[String], interval: u32, tx: mpsc::UnboundedSender<Event>) -> Result<Self> {
        let dir = state_dir();
        let (lua, probe) = install_assets(&dir)?;
        sweep(&dir);
        let pid = std::process::id();
        let ctl_path = dir.join(format!("ctl-{pid}.json"));
        let fifo_path = dir.join(format!("events-{pid}.fifo"));
        let log_path = dir.join(format!("collector-{pid}.log"));
        std::fs::write(&ctl_path, r#"{"beat":0}"#)?;
        let _ = std::fs::remove_file(&fifo_path);
        let ok = std::process::Command::new("mkfifo").arg(&fifo_path).status().map(|s| s.success()).unwrap_or(false);
        anyhow::ensure!(ok, "mkfifo {} failed", fifo_path.display());
        let fifo = std::fs::OpenOptions::new().read(true).write(true).open(&fifo_path).context("opening event fifo")?;
        let log = std::fs::File::create(&log_path)?;

        let mut cmd = Command::new("rex");
        cmd.arg("do")
            .arg(&lua)
            .arg(format!("probe={}", probe.display()))
            .arg(format!("ctl={}", ctl_path.display()))
            .arg(format!("events={}", fifo_path.display()))
            .arg(format!("interval={interval}"));
        if !hosts.is_empty() {
            cmd.arg(format!("hosts={}", hosts.join(",")));
        }
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::from(log)).kill_on_drop(false).process_group(0);
        let mut child = cmd.spawn().context("starting `rex do` (is rex on PATH?)")?;

        let mut stdout = child.stdout.take().expect("piped");
        let tx2 = tx.clone();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(fifo).lines() {
                let Ok(line) = line else { break };
                if let Ok(ev) = serde_json::from_str::<Event>(&line) {
                    if tx2.send(ev).is_err() {
                        break;
                    }
                }
            }
        });
        tokio::spawn(async move {
            let mut sink = Vec::new();
            let _ = stdout.read_to_end(&mut sink).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            let why = tail(&log_path).unwrap_or_else(|| "collector stopped".into());
            let _ = tx.send(Event::Exited(why));
        });
        let shared = Arc::new(Mutex::new(Shared { control: Control::default(), beat: 0 }));
        let (sh, path) = (shared.clone(), ctl_path.clone());
        let heartbeat = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                tick.tick().await;
                let Ok(mut g) = sh.lock() else { break };
                g.beat += 1;
                write_ctl(&path, &g);
            }
        });
        Ok(Self { child, ctl_path, fifo_path, shared, heartbeat })
    }

    pub fn pid(&self) -> u32 {
        self.child.id().unwrap_or(0)
    }

    pub fn control(&self, c: &Control) {
        if let Ok(mut g) = self.shared.lock() {
            g.control = c.clone();
            write_ctl(&self.ctl_path, &g);
        }
    }

    pub async fn shutdown(mut self, interval: u32) {
        self.heartbeat.abort();
        self.control(&Control { quit: true, ..Default::default() });
        let wait = Duration::from_secs(interval as u64 + 2);
        if tokio::time::timeout(wait, self.child.wait()).await.is_err() {
            let _ = self.child.kill().await;
        }
        let _ = std::fs::remove_file(&self.ctl_path);
        let _ = std::fs::remove_file(&self.fifo_path);
        let _ = std::fs::remove_file(self.fifo_path.with_file_name(format!("collector-{}.log", std::process::id())));
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        self.heartbeat.abort();
        let _ = std::fs::remove_file(&self.ctl_path);
        let _ = std::fs::remove_file(&self.fifo_path);
    }
}
