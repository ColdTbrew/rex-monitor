const LEFT: [u8; 4] = [0x40, 0x04, 0x02, 0x01];
const RIGHT: [u8; 4] = [0x80, 0x20, 0x10, 0x08];
pub const BLOCKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
const EIGHTHS: [char; 8] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'];

const DIGITS: [[&str; 3]; 10] = [
    ["█▀█", "█ █", "▀▀▀"],
    ["▀█ ", " █ ", "▀▀▀"],
    ["▀▀█", "█▀▀", "▀▀▀"],
    ["▀▀█", " ▀█", "▀▀▀"],
    ["█ █", "▀▀█", "  ▀"],
    ["█▀▀", "▀▀█", "▀▀▀"],
    ["█▀▀", "█▀█", "▀▀▀"],
    ["▀▀█", "  █", "  ▀"],
    ["█▀█", "█▀█", "▀▀▀"],
    ["█▀█", "▀▀█", "▀▀▀"],
];

pub struct Cell {
    pub ch: char,
    pub value: f64,
    pub top: f64,
}

fn dots_for(v: f64, max: f64, levels: usize) -> usize {
    if v <= 0.0 || max <= 0.0 {
        return 0;
    }
    ((v / max) * levels as f64)
        .round()
        .clamp(1.0, levels as f64) as usize
}

pub fn braille(samples: &[f64], cols: usize, rows: usize, max: f64) -> Vec<Vec<Cell>> {
    let need = cols * 2;
    let start = samples.len().saturating_sub(need);
    let tail = &samples[start..];
    let pad = need - tail.len();
    let at = |i: usize| -> Option<f64> { i.checked_sub(pad).map(|j| tail[j]) };
    let levels = rows * 4;
    (0..rows)
        .map(|r| {
            let base = (rows - 1 - r) * 4;
            let top = max * (rows - r) as f64 / rows as f64;
            (0..cols)
                .map(|c| {
                    let l = at(c * 2);
                    let rr = at(c * 2 + 1);
                    let mut bits = 0u8;
                    for (v, mask) in [(l, LEFT), (rr, RIGHT)] {
                        if let Some(v) = v {
                            let n = dots_for(v, max, levels).saturating_sub(base).min(4);
                            for m in mask.iter().take(n) {
                                bits |= m;
                            }
                        }
                    }
                    let ch = if bits == 0 {
                        ' '
                    } else {
                        char::from_u32(0x2800 + bits as u32).unwrap_or(' ')
                    };
                    Cell {
                        ch,
                        value: l.unwrap_or(0.0).max(rr.unwrap_or(0.0)),
                        top,
                    }
                })
                .collect()
        })
        .collect()
}

pub fn spark_cells(samples: &[f64], cols: usize, max: f64) -> Vec<(char, f64)> {
    let start = samples.len().saturating_sub(cols);
    let tail = &samples[start..];
    let mut out: Vec<(char, f64)> = std::iter::repeat_n((' ', 0.0), cols - tail.len()).collect();
    for &v in tail {
        out.push((block_for(v, max), v));
    }
    out
}

pub fn block_for(v: f64, max: f64) -> char {
    BLOCKS[if max <= 0.0 {
        0
    } else {
        ((v / max) * 7.0).round().clamp(0.0, 7.0) as usize
    }]
}

pub fn eighths(frac: f64, width: usize) -> Vec<(char, f64)> {
    let total = (frac.clamp(0.0, 1.0) * width as f64 * 8.0).round() as usize;
    (0..width)
        .map(|i| {
            let pos = (i as f64 + 0.5) / width as f64;
            let fill = total.saturating_sub(i * 8).min(8);
            let ch = if fill == 8 { '█' } else { EIGHTHS[fill] };
            (ch, pos)
        })
        .collect()
}

pub fn digits(n: u32) -> [String; 3] {
    let s = n.min(999).to_string();
    let mut rows = [String::new(), String::new(), String::new()];
    for (i, ch) in s.chars().enumerate() {
        let d = ch.to_digit(10).unwrap_or(0) as usize;
        for (r, row) in rows.iter_mut().enumerate() {
            if i > 0 {
                row.push(' ');
            }
            row.push_str(DIGITS[d][r]);
        }
    }
    rows
}

pub fn rate_short(bps: Option<f64>) -> String {
    let Some(b) = bps else { return "–".into() };
    let units = ["", "K", "M", "G"];
    let mut v = b;
    let mut i = 0;
    while v >= 1000.0 && i < units.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if v >= 100.0 || i == 0 {
        format!("{v:.0}{}", units[i])
    } else {
        format!("{v:.1}{}", units[i])
    }
}

pub fn gib(kb: u64) -> String {
    let g = kb as f64 / 1_048_576.0;
    if g >= 100.0 {
        format!("{g:.0}")
    } else {
        format!("{g:.1}")
    }
}

pub fn size(kb: u64) -> String {
    let g = kb as f64 / 1_048_576.0;
    if g >= 1024.0 {
        format!("{:.1}T", g / 1024.0)
    } else {
        format!("{g:.0}G")
    }
}

pub fn uptime(secs: f64) -> String {
    let s = secs as u64;
    match s {
        s if s >= 86_400 => format!("up {}d", s / 86_400),
        s if s >= 3_600 => format!("up {}h", s / 3_600),
        s => format!("up {}m", s / 60),
    }
}

pub fn ago(secs: u64) -> String {
    match secs {
        s if s >= 3_600 => format!("{}h{}m", s / 3_600, (s % 3_600) / 60),
        s if s >= 60 => format!("{}m{:02}s", s / 60, s % 60),
        s => format!("{s}s"),
    }
}

pub fn short_version(v: &str) -> String {
    v.replace("-preview.", "-p").replace("-snapshot.", "-s")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn braille_full_and_empty() {
        let g = braille(&[100.0, 100.0, 0.0, 0.0], 2, 1, 100.0);
        assert_eq!(g[0][0].ch, '⣿');
        assert_eq!(g[0][1].ch, ' ');
        assert_eq!(g[0][0].top, 100.0);
    }

    #[test]
    fn braille_pads_left_when_short() {
        let g = braille(&[100.0], 3, 2, 100.0);
        assert_eq!(g[0][0].ch, ' ');
        assert_eq!(g[1][2].ch, '⢸');
        assert_eq!(g[1][2].top, 50.0);
    }

    #[test]
    fn small_values_stay_visible() {
        let g = braille(&[1.0, 1.0], 1, 2, 100.0);
        assert_eq!(g[1][0].ch, '⣀');
    }

    #[test]
    fn eighth_gauge() {
        let g: String = eighths(0.5, 4).into_iter().map(|c| c.0).collect();
        assert_eq!(g, "██  ");
        let g: String = eighths(0.53, 4).into_iter().map(|c| c.0).collect();
        assert_eq!(g, "██▏ ");
        assert_eq!(eighths(1.0, 3).len(), 3);
    }

    #[test]
    fn big_digits() {
        let d = digits(87);
        assert_eq!(d[0], "█▀█ ▀▀█");
        assert_eq!(d[2], "▀▀▀   ▀");
        assert_eq!(digits(5)[0].chars().count(), 3);
    }

    #[test]
    fn formats() {
        assert_eq!(rate_short(Some(2_100_000.0)), "2.1M");
        assert_eq!(rate_short(Some(512.0)), "512");
        assert_eq!(gib(263_994_772), "252");
        assert_eq!(size(3_845_508_128), "3.6T");
        assert_eq!(uptime(271_757.0), "up 3d");
        assert_eq!(short_version("0.1.0-preview.23"), "0.1.0-p23");
        assert_eq!(spark_cells(&[1.0], 3, 1.0).len(), 3);
    }
}
