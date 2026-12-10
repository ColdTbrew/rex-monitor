#[derive(Debug, Clone, Default, PartialEq)]
pub struct CpuTimes {
    pub total: u64,
    pub idle: u64,
    pub user: u64,
    pub system: u64,
    pub iowait: u64,
}

impl CpuTimes {
    fn parse(fields: &str) -> Option<Self> {
        let v: Vec<u64> = fields.split_whitespace().take(8).filter_map(|x| x.parse().ok()).collect();
        if v.len() < 4 {
            return None;
        }
        let iowait = v.get(4).copied().unwrap_or(0);
        Some(Self {
            total: v.iter().sum(),
            idle: v[3] + iowait,
            user: v[0] + v[1],
            system: v[2] + v.get(5).copied().unwrap_or(0) + v.get(6).copied().unwrap_or(0),
            iowait,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Gpu {
    pub index: u32,
    pub util: f32,
    pub mem_used_mib: f64,
    pub mem_total_mib: f64,
    pub temp_c: Option<f32>,
    pub power_w: Option<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Mount {
    pub path: String,
    pub size_kb: u64,
    pub used_kb: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Proc {
    pub pid: u32,
    pub cpu: f32,
    pub mem: f32,
    pub comm: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Frame {
    pub seq: u64,
    pub detail: bool,
    pub hostname: String,
    pub kernel: String,
    pub ncpu: u32,
    pub cpu: CpuTimes,
    pub cores: Vec<CpuTimes>,
    pub mem_total_kb: u64,
    pub mem_avail_kb: u64,
    pub swap_total_kb: u64,
    pub swap_free_kb: u64,
    pub buffers_kb: u64,
    pub cached_kb: u64,
    pub load: [f32; 3],
    pub tasks: String,
    pub uptime_s: f64,
    pub net_rx: u64,
    pub net_tx: u64,
    pub mounts: Option<Vec<Mount>>,
    pub gpus: Vec<Gpu>,
    pub procs: Vec<Proc>,
}

fn num<T: std::str::FromStr>(s: Option<&str>) -> Option<T> {
    s.and_then(|x| x.trim().parse().ok())
}

pub fn parse(body: &str) -> Option<Frame> {
    let mut f = Frame::default();
    let mut ended = false;
    let mut mounts = Vec::new();
    for line in body.lines() {
        let line = line.trim_end();
        let (key, rest) = line.split_once(' ').unwrap_or((line, ""));
        let mut it = rest.split_whitespace();
        match key {
            "N" => {
                f.seq = num(it.next())?;
                f.detail = it.next() == Some("d");
            }
            "C" => f.cpu = CpuTimes::parse(rest)?,
            "K" => {
                if let Some((_, times)) = rest.split_once(' ') {
                    f.cores.extend(CpuTimes::parse(times));
                }
            }
            "I" => {
                f.hostname = it.next().unwrap_or_default().to_string();
                f.kernel = it.next().unwrap_or_default().to_string();
                f.ncpu = num(it.next()).unwrap_or(0);
            }
            "M" => {
                f.mem_total_kb = num(it.next()).unwrap_or(0);
                f.mem_avail_kb = num(it.next()).unwrap_or(0);
                f.swap_total_kb = num(it.next()).unwrap_or(0);
                f.swap_free_kb = num(it.next()).unwrap_or(0);
                f.buffers_kb = num(it.next()).unwrap_or(0);
                f.cached_kb = num(it.next()).unwrap_or(0);
            }
            "L" => {
                for slot in &mut f.load {
                    *slot = num(it.next()).unwrap_or(0.0);
                }
                f.tasks = it.next().unwrap_or_default().to_string();
            }
            "U" => f.uptime_s = num(it.next()).unwrap_or(0.0),
            "NET" => {
                f.net_rx = num(it.next()).unwrap_or(0);
                f.net_tx = num(it.next()).unwrap_or(0);
            }
            "D" => {
                let path = it.next().unwrap_or_default().to_string();
                if let (Some(size_kb), Some(used_kb)) = (num(it.next()), num(it.next())) {
                    mounts.push(Mount { path, size_kb, used_kb });
                }
            }
            "G" => {
                let c: Vec<&str> = rest.split(',').map(str::trim).collect();
                if c.len() >= 4 {
                    f.gpus.push(Gpu {
                        index: num(c.first().copied()).unwrap_or(0),
                        util: num(c.get(1).copied()).unwrap_or(0.0),
                        mem_used_mib: num(c.get(2).copied()).unwrap_or(0.0),
                        mem_total_mib: num(c.get(3).copied()).unwrap_or(0.0),
                        temp_c: num(c.get(4).copied()),
                        power_w: num(c.get(5).copied()),
                    });
                }
            }
            "P" => {
                if let (Some(pid), Some(cpu), Some(mem)) = (num(it.next()), num(it.next()), num(it.next())) {
                    let comm = it.collect::<Vec<_>>().join(" ");
                    f.procs.push(Proc { pid, cpu, mem, comm });
                }
            }
            "END" => {
                ended = true;
                break;
            }
            _ => {}
        }
    }
    if !ended {
        return None;
    }
    if !mounts.is_empty() {
        f.mounts = Some(mounts);
    }
    f.gpus.sort_by_key(|g| g.index);
    Some(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    const S2: &str = "N 1 \nC 2285136586 34037251 483415202 18345081987 340358705 0 26028862 0 0 0\nI dev02 5.15.0-198-generic 48\nM 131432296 67200948 67108860 54697172\nL 16.31 16.21 15.69\nU 4514616.02\nNET 5377697866748 4382150479727\nD / 853155300 695033052\nD /data 2305645836 1927744240\nG 0, 100, 64011, 81920, 64, 275.70\nEND 1";

    #[test]
    fn parses_real_s2_frame() {
        let f = parse(S2).unwrap();
        assert_eq!(f.seq, 1);
        assert!(!f.detail);
        assert_eq!(f.hostname, "dev02");
        assert_eq!(f.ncpu, 48);
        assert_eq!(f.cpu.idle, 18345081987 + 340358705);
        assert_eq!(f.mem_total_kb, 131432296);
        assert_eq!(f.load, [16.31, 16.21, 15.69]);
        assert_eq!(f.cpu.iowait, 340358705);
        assert_eq!(f.cpu.user, 2285136586 + 34037251);
        assert_eq!(f.net_rx, 5377697866748);
        assert_eq!(f.mounts.as_ref().unwrap().len(), 2);
        assert_eq!(f.gpus[0].mem_total_mib, 81920.0);
        assert_eq!(f.gpus[0].power_w, Some(275.70));
    }

    #[test]
    fn incomplete_frame_is_rejected() {
        assert!(parse("N 3 \nC 1 2 3 4\n").is_none());
    }

    #[test]
    fn detail_frame_has_cores_and_procs() {
        let f = parse("N 5 d\nC 10 0 10 70 10 0 0 0\nK 0 5 0 5 30 5 0 0 0\nK 1 5 0 5 40 5 0 0 0\nP 42 99.5 1.2 python train.py\nEND 5").unwrap();
        assert!(f.detail);
        assert_eq!(f.cores.len(), 2);
        assert_eq!(f.procs[0].comm, "python train.py");
        assert!(f.mounts.is_none());
    }

    #[test]
    fn gpu_with_na_fields() {
        let f = parse("N 1 \nC 1 0 1 8\nM 10 5 0 0 1 2\nL 1 2 3 7/5729\nG 1, 5, 100, 1000, [N/A], [N/A]\nG 0, 7, 10, 1000, 40, 50\nEND 1").unwrap();
        assert_eq!(f.gpus[0].index, 0);
        assert_eq!(f.gpus[1].temp_c, None);
        assert_eq!(f.cached_kb, 2);
        assert_eq!(f.tasks, "7/5729");
    }
}
