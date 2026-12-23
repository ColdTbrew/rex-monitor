use crate::frame::{CpuTimes, Frame, Gpu, GpuProc, Iface, Mount, Proc};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub const HISTORY: usize = 450;

#[derive(Debug, Clone, Default)]
pub struct Ring {
    buf: VecDeque<f32>,
}

impl Ring {
    pub fn push(&mut self, v: f64) {
        if self.buf.len() == HISTORY {
            self.buf.pop_front();
        }
        self.buf.push_back(v as f32);
    }
    // Keep only consecutive valid readings so gaps never appear as zero usage.
    fn push_reading(&mut self, value: Option<f64>) {
        if let Some(v) = value {
            self.push(v);
        } else {
            self.buf.clear();
        }
    }
    pub fn tail(&self, n: usize) -> Vec<f64> {
        let skip = self.buf.len().saturating_sub(n);
        self.buf.iter().skip(skip).map(|&v| v as f64).collect()
    }
    pub fn last(&self) -> Option<f64> {
        self.buf.back().map(|&v| v as f64)
    }
    pub fn prev(&self) -> Option<f64> {
        self.buf.iter().rev().nth(1).map(|&v| v as f64)
    }
    pub fn max_tail(&self, n: usize) -> f64 {
        self.tail(n).into_iter().fold(0.0, f64::max)
    }
    pub fn avg_tail(&self, n: usize) -> Option<f64> {
        let t = self.tail(n);
        (!t.is_empty()).then(|| t.iter().sum::<f64>() / t.len() as f64)
    }
    pub fn len(&self) -> usize {
        self.buf.len()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Ok,
    Warn,
    Crit,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Threshold {
    pub warn: f64,
    pub crit: f64,
    pub release: f64,
}

pub const CPU: Threshold = Threshold {
    warn: 75.0,
    crit: 90.0,
    release: 5.0,
};
pub const MEM: Threshold = Threshold {
    warn: 80.0,
    crit: 90.0,
    release: 5.0,
};
pub const LOAD_PER_CORE: Threshold = Threshold {
    warn: 1.0,
    crit: 1.5,
    release: 0.1,
};
pub const GPU_TEMP: Threshold = Threshold {
    warn: 85.0,
    crit: 95.0,
    release: 3.0,
};

impl Threshold {
    pub fn level(&self, v: f64) -> Level {
        if v >= self.crit {
            Level::Crit
        } else if v >= self.warn {
            Level::Warn
        } else {
            Level::Ok
        }
    }

    fn holds(&self, v: f64, l: Level) -> bool {
        match l {
            Level::Ok => true,
            Level::Warn => v >= self.warn - self.release,
            Level::Crit => v >= self.crit - self.release,
        }
    }

    pub fn ramp(&self, v: f64) -> f64 {
        let (w, c) = (self.warn, self.crit);
        let top = c + (c - w) * 10.0 / 15.0;
        let r = if v < w {
            75.0 * v / w
        } else if v < c {
            75.0 + 15.0 * (v - w) / (c - w)
        } else {
            90.0 + 10.0 * ((v - c) / (top - c)).min(1.0)
        };
        r.clamp(0.0, 100.0)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Gate {
    pub level: Level,
    pending: Option<(Level, u8)>,
}

impl Default for Gate {
    fn default() -> Self {
        Self {
            level: Level::Ok,
            pending: None,
        }
    }
}

impl Gate {
    pub fn feed(&mut self, th: &Threshold, v: f64) -> Option<(Level, Level)> {
        let raw = th.level(v);
        let target = if raw > self.level {
            raw
        } else if th.holds(v, self.level) {
            self.level
        } else {
            raw
        };
        if target == self.level {
            self.pending = None;
            return None;
        }
        let n = match self.pending {
            Some((l, n)) if l == target => n + 1,
            _ => 1,
        };
        if n >= 2 {
            let from = self.level;
            self.level = target;
            self.pending = None;
            Some((from, target))
        } else {
            self.pending = Some((target, n));
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Connecting,
    Online,
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Connecting,
    Online,
    Stale,
    Offline,
}

#[derive(Debug, Default, Clone)]
pub struct GpuHistory {
    pub util: Ring,
    pub vram: Ring,
}

#[derive(Debug, Default, Clone)]
pub struct History {
    pub cpu: Ring,
    pub mem: Ring,
    pub load_pc: Ring,
    pub gpu: Ring,
    pub vram: Ring,
    pub by_gpu: std::collections::BTreeMap<u32, GpuHistory>,
    pub rx: Ring,
    pub tx: Ring,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct CpuSplit {
    pub user: f64,
    pub system: f64,
    pub iowait: f64,
}

#[derive(Debug, Default, Clone)]
pub struct Gates {
    pub cpu: Gate,
    pub mem: Gate,
    pub load: Gate,
}

#[derive(Debug, Clone)]
pub struct Alert {
    pub metric: &'static str,
    pub from: Level,
    pub to: Level,
    pub value: f64,
    pub threshold: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub user: String,
    pub cmd: String,
    pub gpus: Vec<u32>,
    pub pids: usize,
    pub vram_mib: f64,
}

impl Job {
    pub fn name(&self) -> &str {
        let mut it = self.cmd.split_whitespace();
        match it.next() {
            Some("-m") => it.next().unwrap_or("?"),
            Some(n) => n,
            None => "?",
        }
    }

    pub fn gpu_label(&self) -> String {
        let g = &self.gpus;
        match g.as_slice() {
            [] => "g?".into(),
            [one] => format!("g{one}"),
            _ if g.windows(2).all(|w| w[1] == w[0] + 1) => {
                format!("g{}-{}", g[0], g[g.len() - 1])
            }
            _ => format!(
                "g{}",
                g.iter().map(u32::to_string).collect::<Vec<_>>().join(",")
            ),
        }
    }
}

pub fn jobs(procs: &[GpuProc]) -> Vec<Job> {
    let mut out: Vec<Job> = Vec::new();
    for p in procs {
        let i = match out.iter().position(|j| j.user == p.user && j.cmd == p.cmd) {
            Some(i) => i,
            None => {
                out.push(Job {
                    user: p.user.clone(),
                    cmd: p.cmd.clone(),
                    gpus: Vec::new(),
                    pids: 0,
                    vram_mib: 0.0,
                });
                out.len() - 1
            }
        };
        let j = &mut out[i];
        if let Some(g) = p.gpu
            && !j.gpus.contains(&g)
        {
            j.gpus.push(g);
        }
        j.pids += 1;
        j.vram_mib += p.vram_mib.unwrap_or(0.0);
    }
    for j in &mut out {
        j.gpus.sort_unstable();
    }
    out.sort_by(|a, b| {
        b.gpus
            .len()
            .cmp(&a.gpus.len())
            .then(b.vram_mib.total_cmp(&a.vram_mib))
    });
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub level: Option<Level>,
    pub glyph: char,
    pub text: String,
}

#[derive(Debug)]
pub struct Host {
    pub name: String,
    pub link: Link,
    pub error: Option<String>,
    pub version: Option<String>,
    pub rev: Option<u32>,
    pub last_frame: Option<Instant>,
    pub first_seen: Instant,
    pub frame: Option<Frame>,
    pub cpu_pct: Option<f64>,
    pub split: CpuSplit,
    pub core_pct: Vec<f64>,
    pub rx_bps: Option<f64>,
    pub tx_bps: Option<f64>,
    pub mounts: Vec<Mount>,
    pub procs: Vec<Proc>,
    pub jobs: Vec<Job>,
    pub shm_kb: Option<(u64, u64)>,
    pub oom_kills: Option<u64>,
    pub oom_start: Option<u64>,
    pub notes: Vec<Note>,
    pub hist: History,
    pub gates: Gates,
    pub level_since: Instant,
    pub last_key: Option<(Option<String>, u64)>,
}

pub const MAX_NET_BPS: f64 = 100e9 / 8.0;

pub fn cpu_pct(prev: &CpuTimes, cur: &CpuTimes) -> Option<f64> {
    let dt = cur.total.checked_sub(prev.total)?;
    let di = cur.idle.checked_sub(prev.idle)?;
    if dt == 0 {
        return None;
    }
    Some((100.0 * (dt.saturating_sub(di)) as f64 / dt as f64).clamp(0.0, 100.0))
}

fn split(prev: &CpuTimes, cur: &CpuTimes) -> Option<CpuSplit> {
    let dt = cur.total.checked_sub(prev.total)? as f64;
    if dt <= 0.0 {
        return None;
    }
    let p = |a: u64, b: u64| {
        b.checked_sub(a)
            .map(|d| 100.0 * d as f64 / dt)
            .unwrap_or(0.0)
    };
    Some(CpuSplit {
        user: p(prev.user, cur.user),
        system: p(prev.system, cur.system),
        iowait: p(prev.iowait, cur.iowait),
    })
}

pub fn net_rates(prev: &[Iface], cur: &[Iface], secs: f64) -> Option<(f64, f64)> {
    if secs <= 0.0 {
        return None;
    }
    let (mut rx, mut tx) = (0u64, 0u64);
    for c in cur {
        let Some(p) = prev.iter().find(|p| p.name == c.name) else {
            continue;
        };
        let (Some(dr), Some(dt)) = (c.rx.checked_sub(p.rx), c.tx.checked_sub(p.tx)) else {
            continue;
        };
        rx += dr;
        tx += dt;
    }
    let (r, t) = (rx as f64 / secs, tx as f64 / secs);
    (r <= MAX_NET_BPS && t <= MAX_NET_BPS).then_some((r, t))
}

impl Host {
    pub fn new(name: impl Into<String>) -> Self {
        let now = Instant::now();
        Self {
            name: name.into(),
            link: Link::Connecting,
            error: None,
            version: None,
            rev: None,
            last_frame: None,
            first_seen: now,
            frame: None,
            cpu_pct: None,
            split: CpuSplit::default(),
            core_pct: Vec::new(),
            rx_bps: None,
            tx_bps: None,
            mounts: Vec::new(),
            procs: Vec::new(),
            jobs: Vec::new(),
            shm_kb: None,
            oom_kills: None,
            oom_start: None,
            notes: Vec::new(),
            hist: History::default(),
            gates: Gates::default(),
            level_since: now,
            last_key: None,
        }
    }

    pub fn accept(&mut self, block: Option<&str>, seq: u64) -> bool {
        let key = (block.map(str::to_string), seq);
        if self.last_key.as_ref() == Some(&key) {
            return false;
        }
        self.last_key = Some(key);
        true
    }

    pub fn status(&self, now: Instant, interval: Duration) -> Status {
        match (self.link, self.last_frame) {
            (Link::Offline, _) => Status::Offline,
            (_, None) => Status::Connecting,
            (_, Some(t)) if now.duration_since(t) <= interval * 2 + Duration::from_millis(500) => {
                Status::Online
            }
            _ => Status::Stale,
        }
    }

    pub fn level(&self) -> Level {
        self.gates
            .cpu
            .level
            .max(self.gates.mem.level)
            .max(self.gates.load.level)
    }

    pub fn mem_pct(&self) -> Option<f64> {
        let f = self.frame.as_ref()?;
        (f.mem_total_kb > 0).then(|| {
            100.0 * (f.mem_total_kb - f.mem_avail_kb.min(f.mem_total_kb)) as f64
                / f.mem_total_kb as f64
        })
    }

    pub fn load_per_core(&self) -> Option<f64> {
        let f = self.frame.as_ref()?;
        (f.ncpu > 0).then(|| f.load[0] as f64 / f.ncpu as f64)
    }

    pub fn gpus(&self) -> &[Gpu] {
        self.frame
            .as_ref()
            .map(|f| f.gpus.as_slice())
            .unwrap_or(&[])
    }

    pub fn gpu_avg(&self) -> Option<f64> {
        let g = self.gpus();
        (!g.is_empty()).then(|| g.iter().map(|g| g.util as f64).sum::<f64>() / g.len() as f64)
    }

    pub fn training(&self) -> bool {
        !self.jobs.is_empty() && !self.gpus().is_empty()
    }

    pub fn vram_pct(&self) -> Option<f64> {
        let (u, t) = self.gpus().iter().fold((0.0, 0.0), |a, g| {
            (a.0 + g.mem_used_mib, a.1 + g.mem_total_mib)
        });
        (t > 0.0).then(|| 100.0 * u / t)
    }

    pub fn shm_pct(&self) -> Option<f64> {
        let (size, used) = self.shm_kb?;
        (size > 0).then(|| 100.0 * used as f64 / size as f64)
    }

    pub fn oom_new(&self) -> u64 {
        match (self.oom_kills, self.oom_start) {
            (Some(n), Some(s)) => n.saturating_sub(s),
            _ => 0,
        }
    }

    pub fn throttled(&self) -> Vec<(u32, Vec<&'static str>)> {
        self.gpus()
            .iter()
            .map(|g| (g.index, g.throttle_tags()))
            .filter(|(_, t)| !t.is_empty())
            .collect()
    }

    fn track_gpu_work(&mut self, f: &mut Frame) {
        if let Some(p) = f.gpu_procs.take() {
            let new = jobs(&p);
            for j in &new {
                if !self.jobs.iter().any(|o| o.user == j.user && o.cmd == j.cmd) {
                    self.notes.push(Note {
                        level: None,
                        glyph: '▸',
                        text: format!("job {} · {} · {}", j.name(), j.user, j.gpu_label()),
                    });
                }
            }
            for o in &self.jobs {
                if !new.iter().any(|j| j.user == o.user && j.cmd == o.cmd) {
                    self.notes.push(Note {
                        level: None,
                        glyph: '◦',
                        text: format!("job ended {} · {}", o.name(), o.user),
                    });
                }
            }
            self.jobs = new;
        }
        if let Some(s) = f.shm_kb {
            self.shm_kb = Some(s);
        }
        if let Some(n) = f.oom_kills {
            if let Some(prev) = self.oom_kills
                && n > prev
            {
                self.notes.push(Note {
                    level: Some(Level::Crit),
                    glyph: '■',
                    text: format!("OOM kill +{} (total {n})", n - prev),
                });
            }
            self.oom_kills = Some(n);
            self.oom_start.get_or_insert(n);
        }
    }

    pub fn disk_max(&self) -> Option<&Mount> {
        self.mounts.iter().filter(|m| m.size_kb > 0).max_by(|a, b| {
            let pa = a.used_kb as f64 / a.size_kb as f64;
            let pb = b.used_kb as f64 / b.size_kb as f64;
            pa.total_cmp(&pb)
        })
    }

    pub fn apply(&mut self, f: Frame, now: Instant) -> Vec<Alert> {
        let mut f = f;
        if let Some(p) = &self.frame {
            if f.info.is_none() {
                f.hostname = p.hostname.clone();
                f.kernel = p.kernel.clone();
                f.ncpu = p.ncpu;
            }
            if f.gpu_info.is_empty() {
                f.gpu_info = p.gpu_info.clone();
            }
        }
        let rebooted = self.frame.as_ref().is_some_and(|p| f.uptime_s < p.uptime_s);
        if rebooted {
            self.frame = None;
            self.cpu_pct = None;
            self.rx_bps = None;
            self.tx_bps = None;
            self.core_pct.clear();
            self.oom_kills = None;
            self.oom_start = None;
        }
        if let Some(p) = &self.frame {
            let secs = f.uptime_s - p.uptime_s;
            self.cpu_pct = cpu_pct(&p.cpu, &f.cpu);
            if let Some(s) = split(&p.cpu, &f.cpu) {
                self.split = s;
            }
            match net_rates(&p.net, &f.net, secs) {
                Some((r, t)) => {
                    self.rx_bps = Some(r);
                    self.tx_bps = Some(t);
                }
                None => {
                    self.rx_bps = None;
                    self.tx_bps = None;
                }
            }
            if !f.cores.is_empty() && p.cores.len() == f.cores.len() {
                self.core_pct = p
                    .cores
                    .iter()
                    .zip(&f.cores)
                    .map(|(a, b)| cpu_pct(&a.1, &b.1).unwrap_or(0.0))
                    .collect();
            }
            if let Some(v) = self.cpu_pct {
                self.hist.cpu.push(v);
            }
            if let Some(v) = self.rx_bps {
                self.hist.rx.push(v);
            }
            if let Some(v) = self.tx_bps {
                self.hist.tx.push(v);
            }
        }
        if f.detail || !f.procs.is_empty() {
            self.procs = f.procs.clone();
        }
        if let Some(m) = f.mounts.take() {
            self.mounts = m;
        }
        self.track_gpu_work(&mut f);
        self.hist
            .by_gpu
            .retain(|id, _| f.gpus.iter().any(|g| g.index == *id));
        for g in &f.gpus {
            let history = self.hist.by_gpu.entry(g.index).or_default();
            history.util.push(g.util as f64);
            history.vram.push_reading(g.vram_pct());
        }
        if f.cores.is_empty() {
            if let Some(p) = &mut self.frame {
                f.cores = std::mem::take(&mut p.cores);
            }
        }
        self.frame = Some(f);
        let mem = self.mem_pct();
        let lpc = self.load_per_core();
        if let Some(m) = mem {
            self.hist.mem.push(m);
        }
        if let Some(l) = lpc {
            self.hist.load_pc.push(l);
        }
        if let Some(g) = self.gpu_avg() {
            self.hist.gpu.push(g);
        }
        self.hist.vram.push_reading(self.vram_pct());
        self.last_frame = Some(now);
        self.link = Link::Online;
        self.error = None;

        let before = self.level();
        let mut alerts = Vec::new();
        let mut feed = |gate: &mut Gate, th: &Threshold, v: Option<f64>, metric: &'static str| {
            if let Some(v) = v {
                if let Some((from, to)) = gate.feed(th, v) {
                    let threshold = if to >= from {
                        if to == Level::Crit { th.crit } else { th.warn }
                    } else {
                        th.warn
                    };
                    alerts.push(Alert {
                        metric,
                        from,
                        to,
                        value: v,
                        threshold,
                    });
                }
            }
        };
        feed(&mut self.gates.cpu, &CPU, self.cpu_pct, "cpu");
        feed(&mut self.gates.mem, &MEM, mem, "mem");
        feed(&mut self.gates.load, &LOAD_PER_CORE, lpc, "load/core");
        if self.level() != before {
            self.level_since = now;
        }
        alerts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::parse;

    fn ct(total: u64, idle: u64) -> CpuTimes {
        CpuTimes {
            total,
            idle,
            ..Default::default()
        }
    }

    #[test]
    fn cpu_delta() {
        assert_eq!(cpu_pct(&ct(1000, 800), &ct(1100, 850)), Some(50.0));
        assert_eq!(cpu_pct(&ct(1100, 850), &ct(1000, 800)), None);
        assert_eq!(cpu_pct(&ct(1000, 800), &ct(1000, 800)), None);
    }

    #[test]
    fn rates_use_uptime_delta() {
        let mut h = Host::new("s2");
        let t = Instant::now();
        h.apply(
            parse("N 1 \nC 100 0 0 900\nU 100.0\nNET eth0 1000 0\nM 100 25 0 0\nEND 1").unwrap(),
            t,
        );
        h.apply(parse("N 2 \nC 200 0 0 1800\nU 102.0\nNET eth0 5000 2000\nNET eth1 9000 9000\nM 100 50 0 0\nEND 2").unwrap(), t);
        assert_eq!(h.rx_bps, Some(2000.0));
        assert_eq!(h.tx_bps, Some(1000.0));
        assert_eq!(h.cpu_pct, Some(10.0));
        assert_eq!(h.split.user, 10.0);
        assert_eq!(h.mem_pct(), Some(50.0));
        assert_eq!(h.hist.mem.len(), 2);
    }

    #[test]
    fn counter_reset_on_one_iface_drops_only_that_iface() {
        let a = vec![
            Iface {
                name: "a".into(),
                rx: 100,
                tx: 100,
            },
            Iface {
                name: "b".into(),
                rx: 500,
                tx: 500,
            },
        ];
        let b = vec![
            Iface {
                name: "a".into(),
                rx: 300,
                tx: 100,
            },
            Iface {
                name: "b".into(),
                rx: 10,
                tx: 10,
            },
        ];
        assert_eq!(net_rates(&a, &b, 2.0), Some((100.0, 0.0)));
    }

    #[test]
    fn impossible_net_jump_is_dropped() {
        let a = vec![Iface {
            name: "a".into(),
            rx: 0,
            tx: 0,
        }];
        let b = vec![Iface {
            name: "a".into(),
            rx: u64::MAX / 2,
            tx: 0,
        }];
        assert_eq!(net_rates(&a, &b, 2.0), None);
    }

    #[test]
    fn reboot_drops_baseline_and_info_is_carried() {
        let mut h = Host::new("s2");
        let t = Instant::now();
        h.apply(
            parse("N 0 \nC 100 0 0 900\nI box 6.1 8 5.1\nU 100.0\nEND 0").unwrap(),
            t,
        );
        h.apply(parse("N 1 \nC 200 0 0 1800\nU 102.0\nEND 1").unwrap(), t);
        assert_eq!(h.frame.as_ref().unwrap().ncpu, 8);
        assert_eq!(h.cpu_pct, Some(10.0));
        h.apply(parse("N 2 \nC 10 0 0 90\nU 5.0\nEND 2").unwrap(), t);
        assert_eq!(h.cpu_pct, None);
        assert_eq!(h.frame.as_ref().unwrap().ncpu, 8);
    }

    #[test]
    fn duplicate_frames_are_skipped_per_block() {
        let mut h = Host::new("s2");
        assert!(h.accept(Some("b1"), 3));
        assert!(!h.accept(Some("b1"), 3));
        assert!(h.accept(Some("b1"), 4));
        assert!(h.accept(Some("b2"), 0));
    }

    #[test]
    fn jobs_group_ranks_and_label_gpus() {
        let p = |gpu: u32, pid: u32, user: &str, cmd: &str| GpuProc {
            gpu: Some(gpu),
            pid,
            vram_mib: Some(1000.0),
            user: user.into(),
            cmd: cmd.into(),
        };
        let j = jobs(&[
            p(1, 11, "bob", "eval.py"),
            p(0, 1, "alice", "train.py --cfg a"),
            p(1, 2, "alice", "train.py --cfg a"),
            p(3, 3, "alice", "train.py --cfg a"),
            p(2, 4, "alice", "train.py --cfg a"),
        ]);
        assert_eq!(j.len(), 2);
        assert_eq!(j[0].name(), "train.py");
        assert_eq!(j[0].gpu_label(), "g0-3");
        assert_eq!(j[0].pids, 4);
        assert_eq!(j[1].gpu_label(), "g1");
        let gap = Job {
            gpus: vec![0, 2],
            ..j[1].clone()
        };
        assert_eq!(gap.gpu_label(), "g0,2");
        let m = Job {
            cmd: "-m torch.distributed.run x.py".into(),
            ..j[1].clone()
        };
        assert_eq!(m.name(), "torch.distributed.run");
    }

    #[test]
    fn training_mode_job_events_and_oom() {
        let mut h = Host::new("s2");
        let t = Instant::now();
        h.apply(
            parse("N 0 \nC 1 0 0 9\nU 1.0\nOOM 2\nSHM 1000 500\nGP -\nG 0,90,40000,80000 0\nEND 0")
                .unwrap(),
            t,
        );
        assert!(!h.training());
        assert!(h.notes.is_empty(), "first OOM reading is only a baseline");
        h.apply(
            parse("N 1 \nC 2 0 0 18\nU 3.0\nOOM 3\nGP -\nGP 0 7 40000 alice train.py\nG 0,90,40000,80000 0\nEND 1").unwrap(),
            t,
        );
        assert!(h.training());
        assert_eq!(h.vram_pct(), Some(50.0));
        assert_eq!(h.shm_pct(), Some(50.0));
        let texts: Vec<_> = h.notes.drain(..).map(|n| n.text).collect();
        assert_eq!(
            texts,
            ["job train.py · alice · g0", "OOM kill +1 (total 3)"]
        );
        h.apply(
            parse("N 2 \nC 3 0 0 27\nU 5.0\nOOM 3\nG 0,90,40000,80000 0\nEND 2").unwrap(),
            t,
        );
        assert!(h.training(), "frames without GP keep the last job list");
        h.apply(
            parse("N 3 \nC 4 0 0 36\nU 7.0\nGP -\nG 0,0,0,80000 0\nEND 3").unwrap(),
            t,
        );
        assert!(!h.training());
        assert_eq!(h.notes[0].text, "job ended train.py · alice");
    }

    #[test]
    fn procs_refresh_after_keepalive_clears_echoed_request() {
        let mut h = Host::new("s2");
        let t = Instant::now();
        h.apply(
            parse("N 1 d\nC 1 0 0 9\nP 1 a 1.0 1.0 10 x\nEND 1").unwrap(),
            t,
        );
        h.apply(
            parse("N 6 \nC 2 0 0 18\nP 2 b 2.0 1.0 10 y\nEND 6").unwrap(),
            t,
        );
        assert_eq!(h.procs[0].pid, 2);
        h.apply(parse("N 7 \nC 3 0 0 27\nEND 7").unwrap(), t);
        assert_eq!(h.procs[0].pid, 2);
    }

    #[test]
    fn ring_is_bounded() {
        let mut r = Ring::default();
        for i in 0..HISTORY + 10 {
            r.push(i as f64);
        }
        assert_eq!(r.len(), HISTORY);
        assert_eq!(r.tail(HISTORY)[0], 10.0);
        assert_eq!(r.prev(), Some((HISTORY + 8) as f64));
    }

    #[test]
    fn status_goes_stale_after_two_ticks() {
        let mut h = Host::new("x");
        let t0 = Instant::now();
        h.apply(parse("N 1 \nC 1 0 0 1\nEND 1").unwrap(), t0);
        let iv = Duration::from_secs(2);
        assert_eq!(h.status(t0, iv), Status::Online);
        assert_eq!(h.status(t0 + Duration::from_secs(5), iv), Status::Stale);
        h.link = Link::Offline;
        assert_eq!(h.status(t0, iv), Status::Offline);
    }

    #[test]
    fn gate_needs_two_ticks_and_releases_with_margin() {
        let mut g = Gate::default();
        assert_eq!(g.feed(&CPU, 80.0), None);
        assert_eq!(g.feed(&CPU, 80.0), Some((Level::Ok, Level::Warn)));
        assert_eq!(g.feed(&CPU, 72.0), None);
        assert_eq!(g.feed(&CPU, 72.0), None, "within release margin");
        assert_eq!(g.feed(&CPU, 60.0), None);
        assert_eq!(g.feed(&CPU, 60.0), Some((Level::Warn, Level::Ok)));
        assert_eq!(g.feed(&CPU, 95.0), None);
        assert_eq!(g.feed(&CPU, 95.0), Some((Level::Ok, Level::Crit)));
    }

    #[test]
    fn ramp_maps_thresholds_to_shared_stops() {
        assert_eq!(CPU.ramp(75.0), 75.0);
        assert_eq!(CPU.ramp(90.0), 90.0);
        assert_eq!(MEM.ramp(80.0), 75.0);
        assert_eq!(LOAD_PER_CORE.ramp(1.0), 75.0);
        assert_eq!(LOAD_PER_CORE.ramp(1.5), 90.0);
        assert_eq!(CPU.ramp(100.0), 100.0);
        assert_eq!(CPU.ramp(0.0), 0.0);
    }
}
