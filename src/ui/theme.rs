use crate::model::Level;
use ratatui::style::{Color, Modifier, Style};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    True,
    Ansi256,
    Ansi16,
    Mono,
}

#[derive(Debug, Clone)]
pub struct Theme {
    pub depth: Depth,
    pub fg: Color,
    pub dim: Color,
    pub faint: Color,
    pub accent: Color,
    pub accent2: Color,
    pub off: Color,
    pub crit_bg: Color,
    lut: Vec<Color>,
    heat: Vec<Color>,
    trace: Vec<Color>,
}

const STOPS: [(f64, u32); 5] = [
    (0.0, 0x1D4E5C),
    (40.0, 0x2DBFA8),
    (75.0, 0xF2B84B),
    (90.0, 0xFF7A59),
    (100.0, 0xFF4F86),
];
// Stronger ink for narrow strokes, with the same hue progression as PULSE.
const TRACE: [(f64, u32); 5] = [
    (0.0, 0x158476),
    (45.0, 0x389253),
    (62.0, 0xB28212),
    (82.0, 0xCE623C),
    (100.0, 0xCE4162),
];
const TRACE_256: [(f64, u8); 5] = [(0.0, 30), (28.0, 35), (57.0, 136), (76.0, 166), (92.0, 161)];
const HEAT: [(f64, u32); 7] = [
    (0.0, 0x66B99F),
    (28.0, 0x87CFB0),
    (48.0, 0xADDDAE),
    (62.0, 0xF0DC94),
    (69.0, 0xFFDB9F),
    (84.0, 0xF7A6A1),
    (100.0, 0xE77E92),
];
const HEAT_256: [(f64, u8); 7] = [
    (0.0, 72),
    (25.0, 115),
    (42.0, 151),
    (57.0, 186),
    (65.0, 223),
    (76.0, 217),
    (92.0, 211),
];
const STOPS_256: [(f64, u8); 5] = [
    (0.0, 23),
    (40.0, 37),
    (75.0, 215),
    (90.0, 209),
    (100.0, 204),
];

fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f64) -> f64 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn to_oklab(hex: u32) -> [f64; 3] {
    let [r, g, b] =
        [(hex >> 16) & 255, (hex >> 8) & 255, hex & 255].map(|c| srgb_to_linear(c as f64 / 255.0));
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    [
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    ]
}

fn from_oklab([l, a, b]: [f64; 3]) -> Color {
    let l_ = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
    let m_ = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
    let s_ = (l - 0.0894841775 * a - 1.2914855480 * b).powi(3);
    let r = 4.0767416621 * l_ - 3.3077115913 * m_ + 0.2309699292 * s_;
    let g = -1.2684380046 * l_ + 2.6097574011 * m_ - 0.3413193965 * s_;
    let bb = -0.0041960863 * l_ - 0.7034186147 * m_ + 1.7076147010 * s_;
    let q = |c: f64| (linear_to_srgb(c) * 255.0).round() as u8;
    Color::Rgb(q(r), q(g), q(bb))
}

fn rgb(hex: u32) -> Color {
    Color::Rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

fn build_lut(depth: Depth, stops: &[(f64, u32)], indexed: &[(f64, u8)]) -> Vec<Color> {
    (0..=100)
        .map(|i| {
            let v = i as f64;
            match depth {
                Depth::True => {
                    let k = stops
                        .windows(2)
                        .position(|w| v <= w[1].0)
                        .unwrap_or(stops.len() - 2);
                    let (a, b) = (stops[k], stops[k + 1]);
                    let t = (v - a.0) / (b.0 - a.0);
                    let (x, y) = (to_oklab(a.1), to_oklab(b.1));
                    from_oklab([0, 1, 2].map(|j| x[j] + (y[j] - x[j]) * t))
                }
                Depth::Ansi256 => Color::Indexed(
                    indexed
                        .iter()
                        .rev()
                        .find(|s| v >= s.0)
                        .map(|s| s.1)
                        .unwrap_or(23),
                ),
                Depth::Ansi16 => {
                    if v >= 90.0 {
                        Color::Red
                    } else if v >= 75.0 {
                        Color::Yellow
                    } else if v >= 20.0 {
                        Color::Cyan
                    } else {
                        Color::Blue
                    }
                }
                Depth::Mono => Color::Reset,
            }
        })
        .collect()
}

impl Theme {
    pub fn detect() -> Self {
        let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
        let truecolor = matches!(
            std::env::var("COLORTERM").as_deref(),
            Ok("truecolor") | Ok("24bit")
        );
        let c256 = std::env::var("TERM").is_ok_and(|t| t.contains("256"));
        Self::with_depth(if no_color {
            Depth::Mono
        } else if truecolor {
            Depth::True
        } else if c256 {
            Depth::Ansi256
        } else {
            Depth::Ansi16
        })
    }

    pub fn with_depth(depth: Depth) -> Self {
        let pick = |t: u32, i: u8, n: Color| match depth {
            Depth::True => rgb(t),
            Depth::Ansi256 => Color::Indexed(i),
            Depth::Ansi16 => n,
            Depth::Mono => Color::Reset,
        };
        Self {
            depth,
            fg: pick(0xD7DCE8, 253, Color::White),
            dim: pick(0x8A93A8, 103, Color::Gray),
            faint: pick(0x3A4152, 238, Color::DarkGray),
            accent: pick(0xA48CFF, 141, Color::Magenta),
            accent2: pick(0x5FD4E8, 80, Color::Cyan),
            off: pick(0x6B7385, 243, Color::DarkGray),
            crit_bg: pick(0x3A1020, 52, Color::Reset),
            lut: build_lut(depth, &STOPS, &STOPS_256),
            trace: build_lut(depth, &TRACE, &TRACE_256),
            heat: build_lut(depth, &HEAT, &HEAT_256),
        }
    }

    pub fn toggled(&self) -> Self {
        match self.depth {
            Depth::Mono => Self::detect_color(),
            _ => Self::with_depth(Depth::Mono),
        }
    }

    fn detect_color() -> Self {
        let t = Self::detect();
        if t.depth == Depth::Mono {
            Self::with_depth(Depth::Ansi256)
        } else {
            t
        }
    }

    pub fn mono(&self) -> bool {
        self.depth == Depth::Mono
    }

    pub fn heat(&self, pct: f64) -> Color {
        if self.depth == Depth::Ansi16 {
            return match pct {
                v if v < 57.0 => Color::Green,
                v if v < 76.0 => Color::Yellow,
                _ => Color::Red,
            };
        }
        self.heat[pct.round().clamp(0.0, 100.0) as usize]
    }

    pub fn trace(&self, pct: f64) -> Color {
        if self.depth == Depth::Ansi16 {
            return self.heat(pct);
        }
        self.trace[pct.round().clamp(0.0, 100.0) as usize]
    }

    pub fn ramp(&self, v: f64) -> Color {
        self.lut[v.clamp(0.0, 100.0).round() as usize]
    }

    pub fn shade(v: f64) -> char {
        match v {
            v if v >= 90.0 => '█',
            v if v >= 75.0 => '▓',
            v if v >= 40.0 => '▒',
            v if v >= 8.0 => '░',
            _ => ' ',
        }
    }

    fn fgs(&self, c: Color) -> Style {
        if self.mono() {
            Style::new()
        } else {
            Style::new().fg(c)
        }
    }

    pub fn text(&self) -> Style {
        self.fgs(self.fg)
    }
    pub fn value(&self) -> Style {
        // Let the terminal choose a contrasting foreground on light and dark backgrounds.
        self.fgs(Color::Reset).add_modifier(Modifier::BOLD)
    }
    pub fn headline(&self, level: Level, memory: bool) -> Style {
        if level != Level::Ok || self.mono() {
            return self.level(level);
        }
        let color = match (self.depth, memory) {
            (Depth::True, false) => rgb(0x308A82),
            (Depth::True, true) => rgb(0x806ABA),
            (Depth::Ansi256, false) => Color::Indexed(30),
            (Depth::Ansi256, true) => Color::Indexed(98),
            (_, false) => Color::Cyan,
            (_, true) => Color::Magenta,
        };
        self.value().fg(color)
    }
    pub fn dim(&self) -> Style {
        self.fgs(self.dim)
    }
    pub fn faint(&self) -> Style {
        if self.mono() {
            Style::new().add_modifier(Modifier::DIM)
        } else {
            Style::new().fg(self.faint)
        }
    }
    pub fn accent(&self) -> Style {
        self.fgs(self.accent)
    }
    pub fn key(&self) -> Style {
        self.fgs(self.accent2).add_modifier(Modifier::BOLD)
    }
    pub fn off(&self) -> Style {
        if self.mono() {
            Style::new().add_modifier(Modifier::DIM)
        } else {
            Style::new().fg(self.off)
        }
    }

    pub fn level(&self, l: Level) -> Style {
        match (l, self.mono()) {
            (Level::Ok, _) => self.value(),
            (Level::Warn, true) => Style::new().add_modifier(Modifier::BOLD),
            (Level::Crit, true) => Style::new().add_modifier(Modifier::BOLD | Modifier::REVERSED),
            (Level::Warn, false) => Style::new()
                .fg(self.ramp(75.0))
                .add_modifier(Modifier::BOLD),
            (Level::Crit, false) => Style::new()
                .fg(self.ramp(100.0))
                .add_modifier(Modifier::BOLD),
        }
    }

    pub fn state(&self, l: Level) -> Style {
        match l {
            Level::Ok => self.fgs(self.ramp(40.0)),
            _ => self.level(l),
        }
    }

    pub fn border(&self, l: Level, selected: bool) -> Style {
        match (l, selected) {
            (Level::Ok, true) => self.accent(),
            (Level::Ok, false) => self.faint(),
            (l, _) => self.fgs(self.ramp(if l == Level::Crit { 100.0 } else { 75.0 })),
        }
    }

    pub fn glow(&self, l: Level, k: f64) -> Style {
        let base = match l {
            Level::Ok => 40.0,
            Level::Warn => 75.0,
            Level::Crit => 100.0,
        };
        if self.mono() || k <= 0.0 {
            return self.border(l, false);
        }
        match (self.ramp(base), self.fg) {
            (Color::Rgb(r, g, b), Color::Rgb(fr, fg, fb)) => {
                let mix = |a: u8, z: u8| (a as f64 + (z as f64 - a as f64) * k).round() as u8;
                Style::new()
                    .fg(Color::Rgb(mix(r, fr), mix(g, fg), mix(b, fb)))
                    .add_modifier(Modifier::BOLD)
            }
            (c, _) => Style::new().fg(c).add_modifier(Modifier::BOLD),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_values_follow_the_terminal_foreground() {
        for depth in [Depth::True, Depth::Ansi256, Depth::Ansi16] {
            let t = Theme::with_depth(depth);
            assert_ne!(
                t.headline(Level::Ok, false).fg,
                t.headline(Level::Ok, true).fg
            );
            assert_eq!(t.headline(Level::Warn, true), t.level(Level::Warn));
            assert_eq!(t.headline(Level::Crit, false), t.level(Level::Crit));
            assert_eq!(t.level(Level::Ok).fg, Some(Color::Reset));
            assert_ne!(t.level(Level::Warn).fg, t.value().fg);
            assert_ne!(t.level(Level::Crit).fg, t.value().fg);
        }
    }

    #[test]
    fn pastel_heat_colors_keep_green_gold_and_red_in_order() {
        let theme = Theme::with_depth(Depth::True);
        for (level, color) in HEAT {
            assert_eq!(theme.heat(level), rgb(color));
        }
        let ansi = Theme::with_depth(Depth::Ansi16);
        assert_eq!(ansi.heat(10.0), Color::Green);
        assert_eq!(ansi.heat(65.0), Color::Yellow);
        assert_eq!(ansi.heat(95.0), Color::Red);
    }

    #[test]
    fn lut_hits_stops() {
        let t = Theme::with_depth(Depth::True);
        assert_eq!(t.ramp(0.0), rgb(0x1D4E5C));
        assert_eq!(t.ramp(75.0), rgb(0xF2B84B));
        assert_eq!(t.ramp(100.0), rgb(0xFF4F86));
        assert_eq!(t.ramp(250.0), rgb(0xFF4F86));
    }

    #[test]
    fn ansi_lut_steps() {
        let t = Theme::with_depth(Depth::Ansi256);
        assert_eq!(t.ramp(80.0), Color::Indexed(215));
        assert_eq!(t.ramp(10.0), Color::Indexed(23));
    }

    #[test]
    fn mono_uses_attributes() {
        let t = Theme::with_depth(Depth::Mono);
        assert!(
            t.level(Level::Crit)
                .add_modifier
                .contains(Modifier::REVERSED)
        );
        assert_eq!(Theme::shade(95.0), '█');
        assert_eq!(Theme::shade(1.0), ' ');
    }
}
