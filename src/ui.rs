mod glyph;
mod theme;
mod view;

use crate::collector::{Collector, Control, Event};
use crate::model::{Alert, Host, Level, Status};
use crate::{Args, apply_event};
use anyhow::Result;
use ratatui::crossterm::event::{
    self, Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
};
use std::cell::Cell;
use std::collections::VecDeque;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;

pub const FRAME_MIN: Duration = Duration::from_millis(66);
pub const TWEEN: Duration = Duration::from_millis(240);
pub const GLOW: Duration = Duration::from_millis(600);
const EVENTS_KEPT: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    Alerts,
    Name,
    Cpu,
    Mem,
    Load,
}

fn host_order(a: &str, b: &str) -> std::cmp::Ordering {
    // Compare digit runs by magnitude without parsing them into a bounded integer.
    fn parts(name: &str) -> impl Iterator<Item = (usize, &[u8])> {
        name.as_bytes()
            .chunk_by(|x, y| x.is_ascii_digit() == y.is_ascii_digit())
            .map(|part| {
                if part[0].is_ascii_digit() {
                    let first = part
                        .iter()
                        .position(|&c| c != b'0')
                        .unwrap_or(part.len() - 1);
                    (part.len() - first, &part[first..])
                } else {
                    (0, part)
                }
            })
    }
    parts(&a.to_ascii_lowercase())
        .cmp(parts(&b.to_ascii_lowercase()))
        .then(a.cmp(b))
}

impl Sort {
    fn next(self) -> Self {
        match self {
            Sort::Alerts => Sort::Name,
            Sort::Name => Sort::Cpu,
            Sort::Cpu => Sort::Mem,
            Sort::Mem => Sort::Load,
            Sort::Load => Sort::Alerts,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Sort::Alerts => "alerts",
            Sort::Name => "name",
            Sort::Cpu => "cpu",
            Sort::Mem => "mem",
            Sort::Load => "load/c",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Density {
    Auto,
    Full,
    Compact,
    List,
}

impl Density {
    fn next(self) -> Self {
        match self {
            Density::Auto => Density::Full,
            Density::Full => Density::Compact,
            Density::Compact => Density::List,
            Density::List => Density::Auto,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Density::Auto => "auto",
            Density::Full => "full",
            Density::Compact => "compact",
            Density::List => "list",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heat {
    Cpu,
    Mem,
    Load,
    Gpu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Overview,
    Zoom,
    Help,
    Filter,
}

pub struct LogLine {
    pub at: SystemTime,
    pub host: String,
    pub level: Option<Level>,
    pub glyph: char,
    pub text: String,
}

pub struct App {
    pub hosts: Vec<Host>,
    pub selected: usize,
    pub sort: Sort,
    pub density: Density,
    pub heat: Heat,
    pub filter: String,
    pub mode: Mode,
    pub paused: Option<Instant>,
    pub motion: bool,
    pub interval: Duration,
    pub window: usize,
    pub notice: Option<(String, Instant)>,
    pub log: VecDeque<LogLine>,
    pub acked: bool,
    pub quit: bool,
    pub jump: Option<String>,
    pub theme: theme::Theme,
    pub cols: Cell<usize>,
    pub tz_offset: i64,
    pub last_tick: Option<SystemTime>,
    pub collector_rss_kb: Option<u64>,
    pub fps: f64,
    pub started: Instant,
}

#[cfg(windows)]
fn local_offset() -> i64 {
    use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    let mut zone = TIME_ZONE_INFORMATION::default();
    // The system fills the entire output structure before returning the active bias.
    let extra = match unsafe { GetTimeZoneInformation(&mut zone) } {
        0 => 0,
        1 => zone.StandardBias,
        2 => zone.DaylightBias,
        _ => return 0,
    };
    -60 * (i64::from(zone.Bias) + i64::from(extra))
}

#[cfg(unix)]
fn local_offset() -> i64 {
    std::process::Command::new("date")
        .arg("+%z")
        .output()
        .ok()
        .and_then(|o| {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            let sign = if s.starts_with('-') { -1 } else { 1 };
            let d = s.trim_start_matches(['+', '-']);
            let h: i64 = d.get(0..2)?.parse().ok()?;
            let m: i64 = d.get(2..4)?.parse().ok()?;
            Some(sign * (h * 3600 + m * 60))
        })
        .unwrap_or(0)
}

impl App {
    pub fn new(interval: u32) -> Self {
        Self {
            hosts: Vec::new(),
            selected: 0,
            sort: Sort::Name,
            density: Density::Auto,
            heat: Heat::Cpu,
            filter: String::new(),
            mode: Mode::Overview,
            paused: None,
            motion: std::env::var("REX_MONITOR_MOTION")
                .map(|v| v != "off")
                .unwrap_or(true),
            interval: Duration::from_secs(interval as u64),
            window: 1,
            notice: None,
            log: VecDeque::new(),
            acked: false,
            quit: false,
            jump: None,
            theme: theme::Theme::detect(),
            cols: Cell::new(1),
            tz_offset: local_offset(),
            last_tick: None,
            collector_rss_kb: None,
            fps: 0.0,
            started: Instant::now(),
        }
    }

    pub fn clock(&self, t: SystemTime) -> String {
        let s = t
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
            + self.tz_offset;
        let d = s.rem_euclid(86_400);
        format!("{:02}:{:02}:{:02}", d / 3600, (d % 3600) / 60, d % 60)
    }

    fn rank(&self, h: &Host, now: Instant) -> u8 {
        match (h.status(now, self.interval), h.level()) {
            (Status::Online, Level::Crit) => 0,
            (Status::Offline, _) => 1,
            (Status::Stale, _) => 2,
            (Status::Online, Level::Warn) => 3,
            (Status::Online, Level::Ok) => 4,
            (Status::Connecting, _) => 5,
        }
    }

    pub fn visible(&self) -> Vec<usize> {
        let now = Instant::now();
        let f = self.filter.to_lowercase();
        let mut idx: Vec<usize> = (0..self.hosts.len())
            .filter(|&i| f.is_empty() || self.hosts[i].name.to_lowercase().contains(&f))
            .collect();
        let num = |h: &Host| -> f64 {
            match self.sort {
                Sort::Cpu | Sort::Alerts => h.cpu_pct.unwrap_or(-1.0),
                Sort::Mem => h.mem_pct().unwrap_or(-1.0),
                Sort::Load => h.load_per_core().unwrap_or(-1.0),
                Sort::Name => 0.0,
            }
        };
        idx.sort_by(|&a, &b| {
            let (ha, hb) = (&self.hosts[a], &self.hosts[b]);
            match self.sort {
                Sort::Name => host_order(&ha.name, &hb.name),
                Sort::Alerts => self
                    .rank(ha, now)
                    .cmp(&self.rank(hb, now))
                    .then(num(hb).total_cmp(&num(ha)))
                    .then_with(|| host_order(&ha.name, &hb.name)),
                _ => num(hb)
                    .total_cmp(&num(ha))
                    .then_with(|| host_order(&ha.name, &hb.name)),
            }
        });
        idx
    }

    pub fn selected_host(&self) -> Option<&Host> {
        self.visible().get(self.selected).map(|&i| &self.hosts[i])
    }

    fn notify(&mut self, msg: impl Into<String>) {
        self.notice = Some((msg.into(), Instant::now()));
    }

    pub fn push_log(&mut self, host: &str, level: Option<Level>, glyph: char, text: String) {
        self.log.push_front(LogLine {
            at: SystemTime::now(),
            host: host.to_string(),
            level,
            glyph,
            text,
        });
        self.log.truncate(EVENTS_KEPT);
        if level.is_some_and(|l| l > Level::Ok) {
            self.acked = false;
        }
    }

    pub fn on_alerts(&mut self, host: &str, alerts: Vec<Alert>) {
        for a in alerts {
            let (glyph, word) = match a.to {
                Level::Crit => ('■', "CRIT"),
                Level::Warn => ('▲', "WARN"),
                Level::Ok => ('●', "ok"),
            };
            let fmt = |v: f64| {
                if a.metric == "load/core" {
                    format!("{v:.2}")
                } else {
                    format!("{v:.0}%")
                }
            };
            let text = if a.to > a.from {
                format!(
                    "{} {} ≥ {}  {word}",
                    a.metric,
                    fmt(a.value),
                    fmt(a.threshold)
                )
            } else {
                format!("{} back to {} · {word}", a.metric, fmt(a.value))
            };
            self.push_log(host, Some(a.to), glyph, text);
        }
    }

    fn control(&self) -> Control {
        Control {
            quit: false,
            paused: self.paused.is_some(),
            detail: (self.mode == Mode::Zoom)
                .then(|| self.selected_host().map(|h| h.name.clone()))
                .flatten(),
        }
    }

    fn move_sel(&mut self, delta: isize) {
        let n = self.visible().len() as isize;
        if n > 0 {
            self.selected = (self.selected as isize + delta).rem_euclid(n) as usize;
        }
    }

    fn key(&mut self, k: KeyEvent) {
        if k.kind != KeyEventKind::Press {
            return;
        }
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        let cols = self.cols.get().max(1) as isize;
        match self.mode {
            Mode::Filter => match k.code {
                KeyCode::Esc => {
                    self.filter.clear();
                    self.mode = Mode::Overview;
                }
                KeyCode::Enter => self.mode = Mode::Overview,
                KeyCode::Backspace => {
                    self.filter.pop();
                }
                KeyCode::Char(c) => {
                    self.filter.push(c);
                    self.selected = 0;
                }
                _ => {}
            },
            Mode::Help => self.mode = Mode::Overview,
            Mode::Overview | Mode::Zoom => {
                let zoom = self.mode == Mode::Zoom;
                match k.code {
                    KeyCode::Char('q') if zoom => self.mode = Mode::Overview,
                    KeyCode::Char('q') => self.quit = true,
                    KeyCode::Esc | KeyCode::Backspace if zoom => self.mode = Mode::Overview,
                    KeyCode::Esc | KeyCode::Backspace => self.filter.clear(),
                    KeyCode::Char('?') => self.mode = Mode::Help,
                    KeyCode::Char('p') => {
                        self.paused = match self.paused {
                            Some(_) => {
                                self.notify("resuming — starting probes");
                                None
                            }
                            None => {
                                self.notify("paused — remote probes stop within seconds");
                                Some(Instant::now())
                            }
                        }
                    }
                    KeyCode::Char('t') => self.theme = self.theme.toggled(),
                    KeyCode::Char('m') => {
                        self.motion = !self.motion;
                        self.notify(if self.motion {
                            "motion on"
                        } else {
                            "motion off"
                        });
                    }
                    KeyCode::Char('a') => self.acked = true,
                    KeyCode::Char('o') => self.jump = self.selected_host().map(|h| h.name.clone()),
                    KeyCode::Char('/') => self.mode = Mode::Filter,
                    KeyCode::Char(c @ '1'..='9') => {
                        let i = c as usize - '1' as usize;
                        if i < self.visible().len() {
                            self.selected = i;
                        }
                    }
                    KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') if zoom => self.move_sel(1),
                    KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') if zoom => {
                        self.move_sel(-1)
                    }
                    KeyCode::Char('z') if zoom => self.window = (self.window + 1) % 3,
                    KeyCode::Right | KeyCode::Char('l') => self.move_sel(1),
                    KeyCode::Left | KeyCode::Char('h') => self.move_sel(-1),
                    KeyCode::Down | KeyCode::Char('j') => self.move_sel(cols),
                    KeyCode::Up | KeyCode::Char('k') => self.move_sel(-cols),
                    KeyCode::Enter | KeyCode::Char(' ') if !zoom && !self.visible().is_empty() => {
                        self.mode = Mode::Zoom
                    }
                    KeyCode::Char('s') => {
                        self.sort = self.sort.next();
                        self.notify(format!("sort: {}", self.sort.label()));
                    }
                    KeyCode::Char('v') => {
                        self.density = self.density.next();
                        self.notify(format!("density: {}", self.density.label()));
                    }
                    KeyCode::Char('H') => {
                        self.heat = match self.heat {
                            Heat::Cpu => Heat::Mem,
                            Heat::Mem => Heat::Load,
                            Heat::Load => Heat::Gpu,
                            Heat::Gpu => Heat::Cpu,
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    pub fn next_wake(&self, now: Instant) -> Duration {
        let mut wake = Duration::from_secs(60);
        for h in &self.hosts {
            match h.status(now, self.interval) {
                Status::Connecting => wake = wake.min(Duration::from_millis(125)),
                Status::Stale | Status::Offline => wake = wake.min(Duration::from_secs(1)),
                Status::Online => {}
            }
            if self.motion {
                if let Some(t) = h.last_frame {
                    if now.duration_since(t) < TWEEN {
                        wake = wake.min(FRAME_MIN);
                    }
                }
                if now.duration_since(h.level_since) < GLOW {
                    wake = wake.min(FRAME_MIN);
                }
            }
        }
        if self.paused.is_some()
            || self
                .notice
                .as_ref()
                .is_some_and(|(_, t)| now.duration_since(*t) < Duration::from_secs(4))
        {
            wake = wake.min(Duration::from_secs(1));
        }
        wake
    }
}

fn write_snapshot(app: &App, now: Instant) {
    let hosts: Vec<_> = app
        .hosts
        .iter()
        .map(|h| {
            let status = match h.status(now, app.interval) {
                Status::Online => "online",
                Status::Stale => "stale",
                Status::Offline => "offline",
                Status::Connecting => "connecting",
            };
            let summary = h
                .frame
                .as_ref()
                .map(|f| format!("{}c · load {:.2} · {} GPU", f.ncpu, f.load[0], f.gpus.len()));
            serde_json::json!({
                "name": h.name, "status": status, "cpu": h.cpu_pct, "mem": h.mem_pct(),
                "gpu": h.gpu_avg(), "summary": summary,
            })
        })
        .collect();
    let dir = crate::collector::state_dir();
    let tmp = dir.join(format!(".snapshot.{}", std::process::id()));
    let updated_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let snapshot = serde_json::json!({ "hosts": hosts, "updated_at": updated_at });
    if std::fs::write(&tmp, snapshot.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join("snapshot.json"));
    }
}

#[cfg(windows)]
fn rss_kb(pid: u32) -> Option<u64> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::{
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        },
    };
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // The process handle is owned here. Close it even if the collector exits mid-query.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let ok = K32GetProcessMemoryInfo(process, &mut counters, size);
        CloseHandle(process);
        (ok != 0).then_some((counters.WorkingSetSize / 1024) as u64)
    }
}

#[cfg(unix)]
fn rss_kb(pid: u32) -> Option<u64> {
    let o = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&o.stdout).trim().parse().ok()
}

fn spawn_input(tx: mpsc::UnboundedSender<TermEvent>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        while !tx.is_closed() {
            // A Windows restart waits for the child in the same console. Stop
            // reading input before handing the console over to that child.
            #[cfg(windows)]
            match event::poll(Duration::from_millis(100)) {
                Ok(false) => continue,
                Err(_) => break,
                Ok(true) => {}
            }
            let Ok(ev) = event::read() else { break };
            if tx.send(ev).is_err() {
                break;
            }
        }
    })
}

fn open_shell(host: &str) -> std::io::Result<std::process::Output> {
    std::process::Command::new("rex")
        .args(["-S", host, "new", host, "--json"])
        .output()
}

fn on_collector_event(app: &mut App, ev: Event) {
    let now = Instant::now();
    match &ev {
        Event::State { host, state, err } => {
            let before = app.hosts.iter().find(|h| &h.name == host).map(|h| h.link);
            apply_event(&mut app.hosts, &ev, now);
            let after = app.hosts.iter().find(|h| &h.name == host).map(|h| h.link);
            if before != after {
                match state.as_str() {
                    "online" => app.push_log(host, None, '●', "online".into()),
                    "offline" => app.push_log(
                        host,
                        Some(Level::Crit),
                        '○',
                        format!("offline · {}", err.as_deref().unwrap_or("unreachable")),
                    ),
                    _ => {}
                }
            }
        }
        Event::Meta { host, version, rev } => {
            apply_event(&mut app.hosts, &ev, now);
            app.push_log(
                host,
                None,
                '·',
                format!(
                    "rex {} · rev {}",
                    version
                        .as_deref()
                        .map(glyph::short_version)
                        .unwrap_or_default(),
                    rev.map(|r| r.to_string()).unwrap_or_default()
                ),
            );
        }
        Event::Frame {
            host, block, body, ..
        } => {
            let host = host.clone();
            if let Some(f) = crate::frame::parse(body) {
                let i = match app.hosts.iter().position(|h| h.name == host) {
                    Some(i) => i,
                    None => {
                        app.hosts.push(Host::new(&host));
                        app.hosts.len() - 1
                    }
                };
                if !app.hosts[i].accept(block.as_deref(), f.seq) {
                    return;
                }
                let alerts = app.hosts[i].apply(f, now);
                app.on_alerts(&host, alerts);
                for n in std::mem::take(&mut app.hosts[i].notes) {
                    app.push_log(&host, n.level, n.glyph, n.text);
                }
                app.last_tick = Some(SystemTime::now());
            }
        }
        _ => {
            apply_event(&mut app.hosts, &ev, now);
        }
    }
}

pub async fn run(args: &Args) -> Result<()> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let collector = Collector::spawn(&crate::resolve_hosts(args).await, args.interval, tx)?;
    let (ktx, mut krx) = mpsc::unbounded_channel();
    let _input = spawn_input(ktx);

    let mut terminal = ratatui::try_init()?;
    let mut app = App::new(args.interval);
    let mut updates = crate::update::background(args.no_auto_update);
    let mut restart = None;
    let mut last_ctl = app.control();
    let mut fatal = None;
    let mut housekeeping = Instant::now() - Duration::from_secs(60);
    let mut frames: VecDeque<Instant> = VecDeque::new();
    let mut last_draw = Instant::now() - FRAME_MIN;
    let mut dirty = true;
    let stop = crate::terminated();
    tokio::pin!(stop);

    loop {
        let now = Instant::now();
        if dirty && now.duration_since(last_draw) >= FRAME_MIN {
            terminal.draw(|f| view::draw(f, &app, now))?;
            last_draw = now;
            dirty = false;
            frames.push_back(now);
            while frames
                .front()
                .is_some_and(|t| now.duration_since(*t) > Duration::from_secs(10))
            {
                frames.pop_front();
            }
            app.fps = frames.len() as f64 / 10.0;
        }
        let wait = if dirty {
            FRAME_MIN.saturating_sub(now.duration_since(last_draw))
        } else {
            app.next_wake(now)
        };
        tokio::select! {
            ev = rx.recv() => match ev {
                Some(Event::Upgrade { version }) => {
                    app.notify(format!("v{version} required · rex-monitor --update"));
                    updates.request();
                    dirty = true;
                }
                Some(Event::Fatal { err }) => { fatal = Some(err); break; }
                Some(Event::Exited(msg)) => {
                    app.notify(format!("collector restarting: {msg}"));
                    dirty = true;
                }
                Some(Event::Tick { .. }) => {
                    app.last_tick = Some(SystemTime::now());
                    dirty = true;
                }
                Some(ev) => {
                    let keep = app.selected_host().map(|h| h.name.clone());
                    on_collector_event(&mut app, ev);
                    if let Some(name) = keep {
                        if let Some(i) = app.visible().iter().position(|&i| app.hosts[i].name == name) {
                            app.selected = i;
                        }
                    }
                    dirty = true;
                }
                None => break,
            },
            Some(path) = updates.ready.recv() => {
                restart = Some(path);
                break;
            }
            Some(ev) = krx.recv() => {
                match ev {
                    TermEvent::Key(k) => app.key(k),
                    TermEvent::Resize(..) => {}
                    _ => continue,
                }
                dirty = true;
            }
            _ = tokio::time::sleep(wait) => { dirty = true; }
            _ = &mut stop => break,
        }
        if app.quit {
            break;
        }
        if let Some(host) = app.jump.take() {
            match open_shell(&host) {
                Ok(o) if o.status.success() => app.notify(format!(
                    "new session on {host} — find it under {host} in the sidebar"
                )),
                Ok(o) => app.notify(String::from_utf8_lossy(&o.stderr).trim().to_string()),
                Err(e) => app.notify(e.to_string()),
            }
        }
        if housekeeping.elapsed() >= Duration::from_secs(10) {
            write_snapshot(&app, Instant::now());
            app.collector_rss_kb = rss_kb(collector.pid());
            housekeeping = Instant::now();
        }
        let ctl = app.control();
        if ctl != last_ctl {
            collector.control(&ctl);
            last_ctl = ctl;
        }
    }
    #[cfg(windows)]
    {
        drop(krx);
        let _ = _input.join();
    }
    ratatui::restore();
    collector.shutdown().await;
    if let Some(path) = restart {
        let mut command = std::process::Command::new(path);
        command.args(std::env::args_os().skip(1));
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            return Err(command.exec().into());
        }
        #[cfg(windows)]
        {
            let status = command.status()?;
            anyhow::ensure!(status.success(), "updated dashboard exited with {status}");
        }
    }
    if let Some(err) = fatal {
        anyhow::bail!("collector: {err}");
    }
    Ok(())
}

#[test]
fn default_sort_is_natural_host_order() {
    let mut app = App::new(2);
    app.hosts = ["s15", "s6", "s3", "s2", "A1"].map(Host::new).into();
    app.hosts[0].cpu_pct = Some(99.0);
    assert_eq!(app.visible(), [4, 3, 2, 1, 0]);
}
