//! One local Rex process per host set and sampling interval. The lock lives
//! with the serving TUI. On disconnect peers elect a replacement.
use super::{Control, Event, Worker, hash8, state_dir};
use anyhow::Result;
use std::collections::HashMap;
use std::fs::{File, TryLockError};
#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
#[cfg(unix)]
use tokio::net::{UnixListener as Listener, UnixStream as Incoming};
#[cfg(windows)]
mod windows;
use tokio::sync::{broadcast, mpsc, watch};
#[cfg(windows)]
use windows::{Incoming, Listener};

type Events = mpsc::UnboundedSender<Event>;

pub struct Collector {
    control: watch::Sender<Control>,
    pid: Arc<AtomicU32>,
    task: tokio::task::JoinHandle<()>,
}

impl Collector {
    pub fn spawn(hosts: &[String], interval: u32, tx: Events) -> Result<Self> {
        let mut hosts = hosts.to_vec();
        hosts.sort();
        hosts.dedup();
        let key = hash8(&format!(
            "v2/{}/{interval}/{hosts:?}",
            env!("CARGO_PKG_VERSION")
        ));
        // The Windows endpoint file holds a secret. Never place it in a
        // fallback directory that may be shared with other accounts.
        #[cfg(windows)]
        anyhow::ensure!(dirs::cache_dir().is_some(), "LocalAppData not available");
        let dir = state_dir().join("ipc");
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        builder.recursive(true).create(&dir)?;
        let lock = File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(dir.join(format!("{key}.lock")))?;
        let path = dir.join(key);
        let (control, mut rx) = watch::channel(Control::default());
        let pid = Arc::new(AtomicU32::new(0));
        let shared_pid = pid.clone();
        let task = tokio::spawn(async move {
            while !rx.borrow().quit && !tx.is_closed() {
                match lock.try_lock() {
                    Ok(()) => {
                        let _ = std::fs::remove_file(&path);
                        let result =
                            serve(&path, &hosts, interval, &tx, &mut rx, &shared_pid).await;
                        let _ = std::fs::remove_file(&path);
                        if let Err(e) = result {
                            let _ = tx.send(Event::Fatal { err: e.to_string() });
                        }
                        break;
                    }
                    Err(TryLockError::WouldBlock) => {
                        let _ = follow(&path, &tx, &mut rx, &shared_pid).await;
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                    Err(e) => {
                        let _ = tx.send(Event::Fatal { err: e.to_string() });
                        break;
                    }
                }
            }
        });
        Ok(Self { control, pid, task })
    }

    pub fn pid(&self) -> u32 {
        self.pid.load(Ordering::Relaxed)
    }

    pub fn control(&self, control: &Control) {
        self.control.send_replace(control.clone());
    }

    pub async fn shutdown(self) {
        self.control(&Control {
            quit: true,
            ..Default::default()
        });
        let _ = self.task.await;
    }
}

async fn follow(
    path: &Path,
    tx: &Events,
    ctl: &mut watch::Receiver<Control>,
    pid: &AtomicU32,
) -> Result<()> {
    #[cfg(unix)]
    let stream = Incoming::connect(path).await?;
    #[cfg(windows)]
    let stream = windows::connect(path).await?;
    let (input, mut output) = tokio::io::split(stream);
    let mut lines = BufReader::new(input).lines();
    ctl.mark_changed();
    loop {
        tokio::select! {
            changed = ctl.changed() => {
                changed?;
                let c = ctl.borrow_and_update().clone();
                if c.quit {break;}
                output.write_all(format!("{}\n",serde_json::to_string(&c)?).as_bytes()).await?;
            }
            line = lines.next_line() => {
                let Some(line) = line? else {break};
                if let Some(id) = line.strip_prefix("pid ") {
                    pid.store(id.parse()?, Ordering::Relaxed);
                } else {
                    let ev = serde_json::from_str(&line)?;
                    if !ctl.borrow().paused || !matches!(ev, Event::Frame{..}) {tx.send(ev)?;}
                }
            }
        }
    }
    Ok(())
}

async fn peer(
    stream: Incoming,
    id: u64,
    updates: mpsc::UnboundedSender<(u64, Option<Control>)>,
    mut events: broadcast::Receiver<Arc<str>>,
    initial: String,
) -> Result<()> {
    #[cfg(windows)]
    let stream = stream.authenticate().await?;
    let (input, mut output) = tokio::io::split(stream);
    let mut lines = BufReader::new(input).lines();
    output.write_all(initial.as_bytes()).await?;
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else {break};
                updates.send((id,Some(serde_json::from_str(&line)?)))?;
            }
            msg = events.recv() => output.write_all(msg?.as_bytes()).await?,
        }
    }
    Ok(())
}

async fn serve(
    path: &Path,
    hosts: &[String],
    interval: u32,
    tx: &Events,
    ctl: &mut watch::Receiver<Control>,
    pid: &AtomicU32,
) -> Result<()> {
    let listener = Listener::bind(path)?;
    #[cfg(windows)]
    let mut listener = listener;
    let (send, mut events) = mpsc::unbounded_channel();
    let worker = Worker::spawn(hosts, interval, send)?;
    pid.store(worker.pid(), Ordering::Relaxed);
    let (broadcast, _) = broadcast::channel::<Arc<str>>(128);
    let (updates, mut changes) = mpsc::unbounded_channel();
    let mut clients = HashMap::<u64, Control>::new();
    let mut initial = HashMap::<String, Arc<str>>::new();
    let mut next = 0;
    let mut previous = Control::default();
    ctl.mark_changed();
    loop {
        tokio::select! {
            changed = ctl.changed() => if changed.is_err() || ctl.borrow_and_update().quit {break},
            accepted = listener.accept() => {
                let (stream, _) = match accepted {
                    Ok(connection) => connection,
                    Err(err) => {
                        worker.shutdown().await;
                        return Err(err.into());
                    }
                };
                next += 1;
                let id = next;
                let updates = updates.clone();
                let rx = broadcast.subscribe();
                let mut replay = format!("pid {}\n",worker.pid());
                for line in initial.values() {replay.push_str(line);}
                tokio::spawn(async move {
                    let _ = peer(stream,id,updates.clone(),rx,replay).await;
                    let _ = updates.send((id,None));
                });
            }
            Some((id,change)) = changes.recv() => {
                if let Some(c) = change {clients.insert(id,c);} else {clients.remove(&id);}
            }
            Some(ev) = events.recv() => {
                if matches!(ev,Event::Tick{..}) {worker.beat();}
                pid.store(worker.pid(),Ordering::Relaxed);
                if !matches!(ev,Event::Exited(_)|Event::Bye) {
                    let key = match &ev {
                        Event::Hello{..} => Some("hello".to_string()),
                        Event::Meta{host,..} => Some(format!("meta/{host}")),
                        Event::State{host,..} => Some(format!("state/{host}")),
                        Event::Frame{host,..} => Some(format!("frame/{host}")),
                        _ => None,
                    };
                    if let Ok(json) = serde_json::to_string(&ev) {
                        let line:Arc<str> = format!("{json}\n").into();
                        if let Some(key) = key {initial.insert(key,line.clone());}
                        let _ = broadcast.send(line);
                    }
                }
                if (!ctl.borrow().paused || !matches!(ev,Event::Frame{..})) && tx.send(ev).is_err() {break;}
                continue;
            }
        }
        let mut merged = ctl.borrow().clone();
        if merged.paused {
            merged.detail = None;
        }
        for c in clients.values().filter(|c| !c.paused) {
            merged.paused = false;
            if merged.detail.is_none() {
                merged.detail.clone_from(&c.detail);
            }
        }
        if merged != previous {
            worker.control(&merged);
            previous = merged;
        }
    }
    worker.shutdown().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn follower_receives_shared_frames_and_disconnects_on_owner_exit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ipc");
        let listener = Listener::bind(&path).unwrap();
        #[cfg(windows)]
        let mut listener = listener;
        let (tx, mut events) = mpsc::unbounded_channel();
        let (control, mut rx) = watch::channel(Control::default());
        let pid = AtomicU32::new(0);
        let server = async {
            let (stream, _) = listener.accept().await.unwrap();
            #[cfg(windows)]
            let stream = stream.authenticate().await.unwrap();
            let (mut input, mut output) = tokio::io::split(stream);
            output
                .write_all(b"pid 123\n{\"t\":\"frame\",\"host\":\"s2\",\"body\":\"sample\"}\n")
                .await
                .unwrap();
            let mut line = String::new();
            BufReader::new(&mut input)
                .read_line(&mut line)
                .await
                .unwrap();
            assert_eq!(
                serde_json::from_str::<Control>(&line).unwrap(),
                *control.borrow()
            );
        };
        let client = follow(&path, &tx, &mut rx, &pid);
        let ((), result) = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(server, client)
        })
        .await
        .unwrap();
        std::fs::remove_file(path).unwrap();
        result.unwrap();
        assert_eq!(pid.load(Ordering::Relaxed), 123);
        assert!(matches!(events.try_recv(), Ok(Event::Frame{host,..}) if host=="s2"));
    }
}
