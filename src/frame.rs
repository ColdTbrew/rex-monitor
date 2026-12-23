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
        let v: Vec<u64> = fields
            .split_whitespace()
            .take(8)
            .filter_map(|x| x.parse().ok())
            .collect();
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
    pub age_s: Option<u32>,
    pub mem_util: Option<f32>,
    pub power_limit_w: Option<f32>,
    pub sm_mhz: Option<u32>,
    pub sm_max_mhz: Option<u32>,
    pub throttle: Option<u64>,
    pub fan: Option<f32>,
}

impl Gpu {
    pub fn vram_pct(&self) -> Option<f64> {
        (self.mem_total_mib > 0.0).then(|| 100.0 * self.mem_used_mib / self.mem_total_mib)
    }
}

pub const THROTTLE_POWER: u64 = 0x4;
pub const THROTTLE_THERMAL: u64 = 0x20 | 0x40;
pub const THROTTLE_HW: u64 = 0x8 | 0x80;

impl Gpu {
    pub fn throttle_tags(&self) -> Vec<&'static str> {
        let m = self.throttle.unwrap_or(0);
        let mut v = Vec::new();
        if m & THROTTLE_THERMAL != 0 {
            v.push("thermal");
        }
        if m & THROTTLE_HW != 0 {
            v.push("hw");
        }
        if m & THROTTLE_POWER != 0 {
            v.push("pwr");
        }
        v
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GpuProc {
    pub gpu: Option<u32>,
    pub pid: u32,
    pub vram_mib: Option<f64>,
    pub user: String,
    pub cmd: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GpuInfo {
    pub index: u32,
    pub name: String,
    pub mem_total_mib: f64,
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
    pub user: String,
    pub cpu: f32,
    pub mem: f32,
    pub rss_kb: u64,
    pub comm: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Iface {
    pub name: String,
    pub rx: u64,
    pub tx: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Info {
    pub hostname: String,
    pub kernel: String,
    pub ncpu: u32,
    pub bash: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Frame {
    pub seq: u64,
    pub req: String,
    pub detail: bool,
    pub info: Option<Info>,
    pub hostname: String,
    pub kernel: String,
    pub ncpu: u32,
    pub cpu: CpuTimes,
    pub cores: Vec<(u32, CpuTimes)>,
    pub mem_total_kb: u64,
    pub mem_avail_kb: u64,
    pub swap_total_kb: u64,
    pub swap_free_kb: u64,
    pub buffers_kb: u64,
    pub cached_kb: u64,
    pub load: [f32; 3],
    pub tasks: String,
    pub uptime_s: f64,
    pub net: Vec<Iface>,
    pub mounts: Option<Vec<Mount>>,
    pub gpu_info: Vec<GpuInfo>,
    pub gpus: Vec<Gpu>,
    pub gpu_dead: bool,
    pub procs: Vec<Proc>,
    pub gpu_procs: Option<Vec<GpuProc>>,
    pub shm_kb: Option<(u64, u64)>,
    pub oom_kills: Option<u64>,
}

fn hex(s: Option<&str>) -> Option<u64> {
    let s = s?.trim();
    let h = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))?;
    u64::from_str_radix(h, 16).ok()
}

fn num<T: std::str::FromStr>(s: Option<&str>) -> Option<T> {
    s.and_then(|x| x.trim().parse().ok())
}

fn clean(line: &str) -> String {
    line.chars()
        .map(|c| if c.is_control() { '\u{FFFD}' } else { c })
        .collect()
}

fn unescape_mount(s: &str) -> String {
    s.replace("\\040", " ")
}

const TAGS: &[&str] = &[
    "N", "C", "I", "K", "M", "L", "U", "NET", "D", "GI", "G", "G!", "P", "GP", "SHM", "OOM", "END",
];

pub fn parse(body: &str) -> Option<Frame> {
    let lines: Vec<String> = body
        .lines()
        .map(|l| clean(l.trim_end_matches(['\r', ' '])))
        .filter(|l| !l.is_empty())
        .filter(|l| TAGS.contains(&l.split(' ').next().unwrap_or("")))
        .collect();
    let first = lines.first()?;
    let last = lines.last()?;
    let mut head = first.splitn(3, ' ');
    if head.next() != Some("N") {
        return None;
    }
    let seq: u64 = num(head.next())?;
    let req = head.next().unwrap_or("").trim().to_string();
    let (end_tag, end_seq) = last.split_once(' ')?;
    if end_tag != "END" || num::<u64>(Some(end_seq))? != seq {
        return None;
    }
    let mut f = Frame {
        seq,
        detail: req.split_whitespace().any(|t| t == "d"),
        req,
        ..Default::default()
    };
    let mut mounts = Vec::new();
    for line in &lines[1..lines.len() - 1] {
        let (key, rest) = line.split_once(' ').unwrap_or((line.as_str(), ""));
        let mut it = rest.split_whitespace();
        match key {
            "N" | "END" => return None,
            "C" => f.cpu = CpuTimes::parse(rest)?,
            "K" => {
                let v: Vec<u64> = rest
                    .split_whitespace()
                    .filter_map(|x| x.parse().ok())
                    .collect();
                for c in v.chunks_exact(3) {
                    f.cores.push((
                        c[0] as u32,
                        CpuTimes {
                            total: c[1],
                            idle: c[2],
                            ..Default::default()
                        },
                    ));
                }
            }
            "I" => {
                let info = Info {
                    hostname: it.next().unwrap_or_default().to_string(),
                    kernel: it.next().unwrap_or_default().to_string(),
                    ncpu: num(it.next()).unwrap_or(0),
                    bash: it.next().unwrap_or_default().to_string(),
                };
                f.hostname = info.hostname.clone();
                f.kernel = info.kernel.clone();
                f.ncpu = info.ncpu;
                f.info = Some(info);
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
                if let (Some(name), Some(rx), Some(tx)) =
                    (it.next(), num(it.next()), num(it.next()))
                {
                    f.net.push(Iface {
                        name: name.to_string(),
                        rx,
                        tx,
                    });
                }
            }
            "D" => {
                let path = unescape_mount(it.next().unwrap_or_default());
                if let (Some(size_kb), Some(used_kb)) = (num(it.next()), num(it.next())) {
                    mounts.push(Mount {
                        path,
                        size_kb,
                        used_kb,
                    });
                }
            }
            "GI" => {
                if let (Some(index), Some(name), Some(mem)) =
                    (num(it.next()), it.next(), num(it.next()))
                {
                    f.gpu_info.push(GpuInfo {
                        index,
                        name: name.replace('_', " "),
                        mem_total_mib: mem,
                    });
                }
            }
            "G" => {
                let (csv, age) = rest.split_once(' ').unwrap_or((rest, ""));
                let c: Vec<&str> = csv.split(',').map(str::trim).collect();
                // Older probes may cache a truncated CSV suffix as another GPU.
                if matches!(c.len(), 4 | 6 | 12) {
                    if let Some(index) = num(c.first().copied()) {
                        let util = num::<f32>(Some(c[1])).unwrap_or(0.0);
                        let age_s = num(Some(age));
                        if !(0.0..=100.0).contains(&util) || age_s.is_some_and(|age| age > 10) {
                            continue;
                        }
                        f.gpus.push(Gpu {
                            index,
                            util,
                            mem_used_mib: num(c.get(2).copied()).unwrap_or(0.0),
                            mem_total_mib: num(c.get(3).copied()).unwrap_or(0.0),
                            temp_c: num(c.get(4).copied()),
                            power_w: num(c.get(5).copied()),
                            age_s,
                            mem_util: num(c.get(6).copied()),
                            power_limit_w: num(c.get(7).copied()),
                            sm_mhz: num(c.get(8).copied()),
                            sm_max_mhz: num(c.get(9).copied()),
                            throttle: hex(c.get(10).copied()),
                            fan: num(c.get(11).copied()),
                        });
                    }
                }
            }
            "G!" => f.gpu_dead = true,
            "GP" => {
                let list = f.gpu_procs.get_or_insert_with(Vec::new);
                let gpu = it.next();
                if gpu == Some("-") {
                    continue;
                }
                if let (Some(pid), Some(vram), Some(user)) = (num(it.next()), it.next(), it.next())
                {
                    list.push(GpuProc {
                        gpu: num(gpu),
                        pid,
                        vram_mib: num(Some(vram)),
                        user: user.to_string(),
                        cmd: it.collect::<Vec<_>>().join(" "),
                    });
                }
            }
            "SHM" => {
                if let (Some(size), Some(used)) = (num(it.next()), num(it.next())) {
                    f.shm_kb = Some((size, used));
                }
            }
            "OOM" => f.oom_kills = num(it.next()),
            "P" => {
                if let (Some(pid), Some(user), Some(cpu), Some(mem), Some(rss_kb)) = (
                    num(it.next()),
                    it.next(),
                    num(it.next()),
                    num(it.next()),
                    num(it.next()),
                ) {
                    let comm = it.collect::<Vec<_>>().join(" ");
                    f.procs.push(Proc {
                        pid,
                        user: user.to_string(),
                        cpu,
                        mem,
                        rss_kb,
                        comm,
                    });
                }
            }
            _ => {}
        }
    }
    if !mounts.is_empty() {
        f.mounts = Some(mounts);
    }
    f.gpus.sort_by_key(|g| g.index);
    f.gpu_info.sort_by_key(|g| g.index);
    f.cores.sort_by_key(|c| c.0);
    Some(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    const S2: &str = "N 1 \nC 2285136586 34037251 483415202 18345081987 340358705 0 26028862 0\nI dev02 5.15.0-198-generic 48 5.1.16\nGI 0 NVIDIA_A100_80GB_PCIe 81920\nM 131432296 67200948 67108860 54697172 1024 2048\nL 16.31 16.21 15.69 17/2301\nU 4514616.02\nNET eno1 5377697866748 4382150479727\nNET ib0 10 20\nD / 853155300 695033052\nD /data 2305645836 1927744240\nG 0,100,64011,81920,64,275.70 1\nEND 1";

    #[test]
    fn parses_s2_frame() {
        let f = parse(S2).unwrap();
        assert_eq!(f.seq, 1);
        assert!(!f.detail);
        assert_eq!(f.hostname, "dev02");
        assert_eq!(f.ncpu, 48);
        assert_eq!(f.info.as_ref().unwrap().bash, "5.1.16");
        assert_eq!(f.cpu.idle, 18345081987 + 340358705);
        assert_eq!(f.mem_total_kb, 131432296);
        assert_eq!(f.load, [16.31, 16.21, 15.69]);
        assert_eq!(f.cpu.user, 2285136586 + 34037251);
        assert_eq!(f.net.len(), 2);
        assert_eq!(f.net[0].rx, 5377697866748);
        assert_eq!(f.mounts.as_ref().unwrap().len(), 2);
        assert_eq!(f.gpus[0].mem_total_mib, 81920.0);
        assert_eq!(f.gpus[0].power_w, Some(275.70));
        assert_eq!(f.gpus[0].age_s, Some(1));
        assert_eq!(f.gpu_info[0].name, "NVIDIA A100 80GB PCIe");
    }

    #[test]
    fn incomplete_frame_is_rejected() {
        assert!(parse("N 3 \nC 1 2 3 4\n").is_none());
    }

    #[test]
    fn mismatched_end_is_rejected() {
        assert!(parse("N 3 \nC 1 2 3 4\nEND 4").is_none());
        assert!(parse("C 1 2 3 4\nEND 4").is_none());
    }

    #[test]
    fn half_drawn_screen_with_two_headers_is_rejected() {
        assert!(parse("N 3 \nC 1 2 3 4\nN 4 \nC 1 2 3 4\nEND 4").is_none());
    }

    #[test]
    fn unknown_tags_and_noise_are_ignored() {
        let f = parse("\n\nbash: warning\nN 2 \nX what\nC 1 0 1 8\nZZ 1 2\nEND 2\n\n").unwrap();
        assert_eq!(f.seq, 2);
        assert_eq!(f.cpu.total, 10);
    }

    #[test]
    fn control_chars_in_args_are_replaced() {
        let f = parse("N 5 d\nC 1 0 1 8\nP 42 bob 1.0 0.5 1000 evil\u{1b}[2Jcmd\nEND 5").unwrap();
        assert_eq!(f.procs[0].comm, "evil\u{FFFD}[2Jcmd");
        assert_eq!(f.procs[0].user, "bob");
    }

    #[test]
    fn detail_frame_has_core_triples_and_procs() {
        let f = parse("N 5 d\nC 10 0 10 70 10 0 0 0\nK 0 100 70 1 200 150 2 300 290\nK 3 50 10\nP 42 alice 99.5 1.2 2048 python train.py\nEND 5").unwrap();
        assert!(f.detail);
        assert_eq!(f.cores.len(), 4);
        assert_eq!(
            f.cores[1],
            (
                1,
                CpuTimes {
                    total: 200,
                    idle: 150,
                    ..Default::default()
                }
            )
        );
        assert_eq!(f.procs[0].comm, "python train.py");
        assert_eq!(f.procs[0].rss_kb, 2048);
        assert!(f.mounts.is_none());
    }

    #[test]
    fn ignore_truncated_impossible_and_stale_gpu_rows() {
        let f = parse("N 1 \nC 1 0 1 8\nG 0,99,13709,40960,48,134.49 0\nG 1,100,30028,40960,64,268.32 0\nG 3709,40960,44,62.43,0,250.00,1410,1410,0x0000,[N/A] 2496\nG 2,40960,1,2,3,4 0\nG 3,40,1,2,3,4 90\nG 4,1,2,3,4 0\nEND 1").unwrap();
        assert_eq!(f.gpus.len(), 2);
        assert_eq!(f.gpus[0].util + f.gpus[1].util, 199.0);
    }

    #[test]
    fn gpu_with_na_fields_and_dead_sampler() {
        let f = parse("N 1 \nC 1 0 1 8\nM 10 5 0 0 1 2\nL 1 2 3 7/5729\nG 1,5,100,1000,[N/A],[N/A] 0\nG 0,7,10,1000,40,50 3\nG! dead\nEND 1").unwrap();
        assert_eq!(f.gpus[0].index, 0);
        assert_eq!(f.gpus[1].temp_c, None);
        assert!(f.gpu_dead);
        assert_eq!(f.cached_kb, 2);
        assert_eq!(f.tasks, "7/5729");
    }

    #[test]
    fn gpu_detail_fields_procs_shm_and_oom() {
        let f = parse("N 0 \nC 1 0 1 8\nSHM 1000 250\nGP -\nGP 0 4242 40000 alice train.py --lr 3e-4\nGP 1 1 [N/A] root init\nGP ? 7 10 bob x\nOOM 3\nG 0,97,64011,81920,71,275.70,88,300.00,1410,1980,0x0024,[N/A] 0\nG 1,3,1,81920,40,60.10,0,300.00,210,1410,0x0000000000000001,[N/A] 0\nEND 0").unwrap();
        let g = &f.gpus[0];
        assert_eq!(g.mem_util, Some(88.0));
        assert_eq!(g.power_limit_w, Some(300.0));
        assert_eq!((g.sm_mhz, g.sm_max_mhz), (Some(1410), Some(1980)));
        assert_eq!(g.throttle, Some(0x24));
        assert_eq!(g.fan, None);
        assert_eq!(g.throttle_tags(), vec!["thermal", "pwr"]);
        assert!(f.gpus[1].throttle_tags().is_empty());
        let p = f.gpu_procs.as_ref().unwrap();
        assert_eq!(p.len(), 3);
        assert_eq!(p[0].gpu, Some(0));
        assert_eq!(p[0].cmd, "train.py --lr 3e-4");
        assert_eq!(p[1].vram_mib, None);
        assert_eq!(p[2].gpu, None);
        assert_eq!(f.shm_kb, Some((1000, 250)));
        assert_eq!(f.oom_kills, Some(3));
    }

    #[test]
    fn empty_gpu_proc_list_is_distinct_from_absent() {
        let f = parse("N 0 \nC 1 0 1 8\nGP -\nEND 0").unwrap();
        assert_eq!(f.gpu_procs, Some(vec![]));
        let f = parse("N 1 \nC 1 0 1 8\nG 0,1,2,3 0\nEND 1").unwrap();
        assert_eq!(f.gpu_procs, None);
        assert_eq!(f.gpus[0].throttle, None);
    }

    #[test]
    fn mount_paths_with_spaces_are_unescaped() {
        let f = parse("N 0 \nC 1 0 1 8\nD /mnt/my\\040disk 100 50\nEND 0").unwrap();
        assert_eq!(f.mounts.unwrap()[0].path, "/mnt/my disk");
    }

    #[cfg(target_os = "linux")]
    fn run_probe(path: Option<&str>, envs: &[(&str, String)]) -> (Vec<Frame>, String) {
        use std::io::{Read, Write};
        use std::process::{Command, Stdio};
        let probe = include_str!("../probe/linux.sh");
        let mut cmd = Command::new("bash");
        cmd.args(["-c", probe, "rexmon", "3", "1", env!("CARGO_PKG_VERSION")])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if let Some(dir) = path {
            let old = std::env::var("PATH").unwrap_or_default();
            cmd.env("PATH", format!("{dir}:{old}"));
        }
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().expect("bash");
        let mut stdin = child.stdin.take().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        stdin.write_all(b"d\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        drop(stdin);
        let mut out = String::new();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut out)
            .unwrap();
        child.wait().unwrap();
        let frames: Vec<Frame> = out
            .split("\u{1b}[H\u{1b}[2J\u{1b}[3J")
            .filter(|s| !s.is_empty())
            .map(|s| parse(s).expect(s))
            .collect();
        for line in out.lines() {
            assert!(line.chars().count() < 80, "line too long: {line}");
        }
        (frames, out)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn real_probe_output_parses() {
        let (frames, out) = run_probe(None, &[]);
        assert!(frames.len() >= 2, "{out}");
        assert_eq!(frames[0].seq, 0);
        assert!(frames[0].info.as_ref().is_some_and(|i| i.ncpu > 0));
        assert!(frames[0].oom_kills.is_some());
        assert!(frames[1].info.is_none());
        assert!(frames[1].detail);
        assert_eq!(frames[1].cores.len() as u32, frames[0].ncpu);
        assert!(!frames[1].procs.is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn quad_gpu_sensors_are_joined_by_index_and_missing_data_keeps_utilization() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-nv");
        let (frames, out) = run_probe(Some(dir), &[("FAKE_NV_QUAD", "1".into())]);
        let f = frames.last().unwrap();
        assert_eq!(f.gpus.len(), 4, "{out}");
        for g in &f.gpus {
            assert_eq!(g.util, 90.0 + g.index as f32);
            assert_eq!(g.temp_c, Some(70.0 + g.index as f32));
            assert_eq!(g.mem_used_mib, 64011.0);
            if g.index == 2 {
                assert_eq!(g.power_w, None);
            } else {
                assert_eq!(g.power_w, Some(270.0 + g.index as f32));
                assert_eq!(g.throttle, Some(4));
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn real_probe_with_fake_nvidia_smi() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-nv");
        let mut train = std::process::Command::new("python3")
            .args(["-u", &format!("{dir}/train.py"), "--lr", "3e-4"])
            .spawn()
            .expect("python3");
        std::thread::sleep(std::time::Duration::from_millis(200));
        let (frames, out) = run_probe(Some(dir), &[("FAKE_NV_PIDS", train.id().to_string())]);
        train.kill().ok();
        train.wait().ok();
        let f = &frames[0];
        assert_eq!(f.gpu_info.len(), 2, "{out}");
        let procs = f.gpu_procs.as_ref().expect("GP lines on frame 0");
        let job = procs.iter().find(|p| p.pid == train.id()).expect(&out);
        assert_eq!(job.gpu, Some(0));
        assert_eq!(job.cmd, "train.py --lr 3e-4");
        assert_eq!(job.vram_mib, Some(40000.0));
        let g = frames
            .iter()
            .flat_map(|f| f.gpus.iter())
            .find(|g| g.index == 0)
            .expect(&out);
        assert_eq!(g.throttle, Some(0x4));
        assert_eq!(g.sm_max_mhz, Some(1410));
    }
}
