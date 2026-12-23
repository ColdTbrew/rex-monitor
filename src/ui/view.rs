use super::glyph;
use super::theme::Theme;
use super::{App, Density, GLOW, Heat, Mode, TWEEN};
use crate::model::{CPU, GPU_TEMP, Host, LOAD_PER_CORE, Level, MEM, Ring, Status, Threshold};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Widget};
use std::time::{Duration, Instant};

const FULL: (u16, u16, u16) = (38, 14, 2);
const COMPACT: (u16, u16, u16) = (25, 8, 1);
const WINDOWS: [(usize, &str); 3] = [(60, "2m"), (160, "5m"), (450, "15m")];
const DISK: Threshold = Threshold {
    warn: 85.0,
    crit: 95.0,
    release: 2.0,
};
const NEUTRAL: Threshold = Threshold {
    warn: 101.0,
    crit: 102.0,
    release: 0.0,
};
const VRAM: Threshold = Threshold {
    warn: 90.0,
    crit: 95.0,
    release: 2.0,
};
const SHM: Threshold = Threshold {
    warn: 80.0,
    crit: 90.0,
    release: 2.0,
};
const DASHED: border::Set = border::Set {
    top_left: "╭",
    top_right: "╮",
    bottom_left: "╰",
    bottom_right: "╯",
    vertical_left: "╎",
    vertical_right: "╎",
    horizontal_top: "╌",
    horizontal_bottom: "╌",
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tier {
    Full,
    Compact,
    List,
}

fn w(s: &str) -> u16 {
    Span::raw(s).width() as u16
}

fn put(buf: &mut Buffer, x: u16, y: u16, s: &str, st: Style, max: u16) -> u16 {
    if max == 0 {
        return x;
    }
    buf.set_stringn(x, y, s, max as usize, st).0
}

fn put_r(buf: &mut Buffer, right: u16, y: u16, s: &str, st: Style) {
    buf.set_string(right.saturating_sub(w(s)), y, s, st);
}

struct Pen<'b> {
    buf: &'b mut Buffer,
    x: u16,
    y: u16,
    end: u16,
}

impl Pen<'_> {
    fn add(&mut self, s: &str, st: Style) -> &mut Self {
        if self.x < self.end {
            self.x = put(self.buf, self.x, self.y, s, st, self.end - self.x);
        }
        self
    }
}

fn ease_out(t: f64) -> f64 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

fn tween(app: &App, r: &Ring, h: &Host, now: Instant) -> Option<f64> {
    let cur = r.last()?;
    let Some(prev) = r.prev() else {
        return Some(cur);
    };
    if !app.motion || (cur - prev).abs() < 2.0 {
        return Some(cur);
    }
    let t = h
        .last_frame
        .map(|t| now.duration_since(t).as_secs_f64() / TWEEN.as_secs_f64())
        .unwrap_or(1.0);
    Some(prev + (cur - prev) * ease_out(t))
}

fn glow_k(app: &App, h: &Host, now: Instant) -> f64 {
    if !app.motion || h.last_frame.is_none() {
        return 0.0;
    }
    let t = now.duration_since(h.level_since).as_secs_f64() / GLOW.as_secs_f64();
    if t >= 1.0 { 0.0 } else { (1.0 - t).powi(2) }
}

fn spinner(app: &App, now: Instant) -> char {
    const F: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    F[(now.duration_since(app.started).as_millis() / 125) as usize % F.len()]
}

fn live(app: &App, h: &Host, now: Instant) -> bool {
    app.paused.is_none() && h.status(now, app.interval) == Status::Online
}

fn status_word(app: &App, h: &Host, now: Instant) -> (String, Style) {
    let t = &app.theme;
    if app.paused.is_some() {
        return ("‖ PAUSED".into(), t.dim());
    }
    match h.status(now, app.interval) {
        Status::Online => match h.level() {
            Level::Ok => ("● OK".into(), t.state(Level::Ok)),
            Level::Warn => ("▲ WARN".into(), t.level(Level::Warn)),
            Level::Crit => ("■ CRIT".into(), t.level(Level::Crit)),
        },
        Status::Stale => {
            let age = h
                .last_frame
                .map(|l| now.duration_since(l).as_secs())
                .unwrap_or(0);
            (format!("◐ STALE {}", glyph::ago(age)), t.level(Level::Warn))
        }
        Status::Offline => ("○ OFF".into(), t.off()),
        Status::Connecting => (format!("{} CONNECTING", spinner(app, now)), t.dim()),
    }
}

fn status_glyph(app: &App, h: &Host, now: Instant) -> (char, Style) {
    let t = &app.theme;
    match h.status(now, app.interval) {
        Status::Online => match h.level() {
            Level::Ok => ('●', t.state(Level::Ok)),
            Level::Warn => ('▲', t.level(Level::Warn)),
            Level::Crit => ('■', t.level(Level::Crit)),
        },
        Status::Stale => ('◐', t.level(Level::Warn)),
        Status::Offline => ('○', t.off()),
        Status::Connecting => (spinner(app, now), t.dim()),
    }
}

fn ramp_fg(t: &Theme, v: f64, dim: bool) -> Style {
    if dim {
        t.dim()
    } else if t.mono() {
        Style::new()
    } else {
        Style::new().fg(t.ramp(v))
    }
}

pub fn draw(f: &mut Frame, app: &App, now: Instant) {
    let area = f.area();
    if area.width < 30 || area.height < 8 {
        f.buffer_mut().set_stringn(
            area.x,
            area.y,
            "rex-monitor needs at least 30×8",
            area.width as usize,
            app.theme.dim(),
        );
        return;
    }
    if app.mode == Mode::Zoom {
        if let Some(h) = app.selected_host() {
            draw_zoom(f, app, h, area, now);
            return;
        }
    }
    let body = Rect {
        x: area.x + 1,
        y: area.y + 2,
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(3),
    };
    draw_header(f.buffer_mut(), app, Rect { height: 1, ..area }, now);
    draw_banner(
        f.buffer_mut(),
        app,
        Rect {
            y: area.y + 1,
            height: 1,
            ..area
        },
        now,
    );
    draw_overview(f, app, body, now);
    draw_footer(
        f.buffer_mut(),
        app,
        Rect {
            y: area.bottom() - 1,
            height: 1,
            ..area
        },
        now,
    );
    if app.mode == Mode::Help {
        draw_help(f, &app.theme, area);
    }
}

fn counts(app: &App, now: Instant) -> [usize; 4] {
    let mut c = [0; 4];
    for h in &app.hosts {
        match (h.status(now, app.interval), h.level()) {
            (Status::Online, Level::Ok) => c[0] += 1,
            (Status::Online, Level::Warn) => c[1] += 1,
            (Status::Online, Level::Crit) => c[2] += 1,
            (Status::Offline | Status::Stale, _) => c[3] += 1,
            _ => {}
        }
    }
    c
}

fn fleet(app: &App) -> (Option<f64>, Option<f64>) {
    let cpus: Vec<f64> = app.hosts.iter().filter_map(|h| h.cpu_pct).collect();
    let cpu = (!cpus.is_empty()).then(|| cpus.iter().sum::<f64>() / cpus.len() as f64);
    let (used, total) =
        app.hosts
            .iter()
            .filter_map(|h| h.frame.as_ref())
            .fold((0u64, 0u64), |(u, t), f| {
                (
                    u + f.mem_total_kb.saturating_sub(f.mem_avail_kb),
                    t + f.mem_total_kb,
                )
            });
    (cpu, (total > 0).then(|| 100.0 * used as f64 / total as f64))
}

fn draw_header(buf: &mut Buffer, app: &App, area: Rect, now: Instant) {
    let t = &app.theme;
    let [ok, warn, crit, off] = counts(app, now);
    let (cpu, mem) = fleet(app);
    let narrow = area.width < 100;
    let cnt = |n: usize| if n == 0 { t.faint() } else { t.value() };
    let word = |n: usize, s: &str| {
        if narrow {
            n.to_string()
        } else {
            format!("{n} {s}")
        }
    };
    let pct = |v: Option<f64>| v.map(|v| format!("{v:.0}%")).unwrap_or_else(|| "–".into());
    let mut p = Pen {
        buf,
        x: area.x + 1,
        y: area.y,
        end: area.right(),
    };
    p.add("◆ ", t.accent()).add("rex·monitor", t.value());
    if area.width >= 125 {
        p.add(concat!(" v", env!("CARGO_PKG_VERSION")), t.dim());
    }
    p.add("  │  ", t.faint());
    if !narrow {
        p.add(&format!("{} hosts  ", app.hosts.len()), t.dim());
    }
    p.add("● ", t.state(Level::Ok))
        .add(&word(ok, "ok"), cnt(ok))
        .add("  ", t.text());
    p.add(
        "▲ ",
        if warn > 0 {
            t.level(Level::Warn)
        } else {
            t.faint()
        },
    )
    .add(&word(warn, "warn"), cnt(warn))
    .add("  ", t.text());
    p.add(
        "■ ",
        if crit > 0 {
            t.level(Level::Crit)
        } else {
            t.faint()
        },
    )
    .add(&word(crit, "crit"), cnt(crit))
    .add("  ", t.text());
    p.add("○ ", t.off())
        .add(&word(off, "off"), cnt(off))
        .add("  │  ", t.faint());
    p.add(if narrow { "cpu " } else { "fleet cpu " }, t.dim())
        .add(&pct(cpu), t.value())
        .add("  mem ", t.dim())
        .add(&pct(mem), t.value());
    let left_end = p.x;

    let fresh = app.motion
        && app.hosts.iter().any(|h| {
            h.last_frame
                .is_some_and(|l| now.duration_since(l) < Duration::from_millis(160))
        });
    let clock = app
        .last_tick
        .map(|t| app.clock(t))
        .unwrap_or_else(|| "--:--:--".into());
    let (dot, dot_st, label) = match app.paused {
        Some(p) => (
            "‖",
            t.level(Level::Warn),
            format!(
                " PAUSED {} · remote idle",
                glyph::ago(now.duration_since(p).as_secs())
            ),
        ),
        None if narrow => (
            "●",
            if fresh { t.value() } else { t.state(Level::Ok) },
            format!(" {clock}"),
        ),
        None => (
            "●",
            if fresh { t.value() } else { t.state(Level::Ok) },
            format!(" live · {}s · {clock}", app.interval.as_secs()),
        ),
    };
    let right = area.right().saturating_sub(1);
    let lw = w(&label) + 1;
    if left_end + lw + 2 < right {
        put(buf, right - lw, area.y, dot, dot_st, 1);
        put(buf, right - lw + 1, area.y, &label, t.dim(), lw);
    }
}

fn draw_banner(buf: &mut Buffer, app: &App, area: Rect, now: Instant) {
    if app.acked || app.paused.is_some() {
        return;
    }
    let t = &app.theme;
    let mut parts: Vec<(String, Style)> = Vec::new();
    for h in &app.hosts {
        let st = h.status(now, app.interval);
        if st == Status::Online && h.level() == Level::Crit {
            let what = if h.gates.mem.level == Level::Crit {
                format!("mem {:.0}%", h.mem_pct().unwrap_or(0.0))
            } else if h.gates.cpu.level == Level::Crit {
                format!("cpu {:.0}%", h.cpu_pct.unwrap_or(0.0))
            } else {
                format!("load/c {:.2}", h.load_per_core().unwrap_or(0.0))
            };
            parts.push((
                format!(
                    "■ CRIT  {} {what} for {}",
                    h.name,
                    glyph::ago(now.duration_since(h.level_since).as_secs())
                ),
                t.level(Level::Crit),
            ));
        } else if st == Status::Offline {
            let since = h
                .last_frame
                .map(|l| {
                    format!(
                        " · last frame {} ago",
                        glyph::ago(now.duration_since(l).as_secs())
                    )
                })
                .unwrap_or_default();
            parts.push((format!("○ OFF  {}{since}", h.name), t.off()));
        }
    }
    if parts.is_empty() {
        return;
    }
    let bg = if t.mono() {
        Style::new().add_modifier(Modifier::REVERSED)
    } else {
        Style::new().bg(t.crit_bg)
    };
    buf.set_style(area, bg);
    let mut p = Pen {
        buf,
        x: area.x + 1,
        y: area.y,
        end: area.right().saturating_sub(8),
    };
    for (i, (text, st)) in parts.iter().enumerate() {
        if i > 0 {
            p.add("   ·   ", t.dim().patch(bg));
        }
        p.add(text, st.patch(bg));
    }
    put_r(
        buf,
        area.right().saturating_sub(1),
        area.y,
        "a ack",
        t.dim().patch(bg),
    );
}

fn draw_footer(buf: &mut Buffer, app: &App, area: Rect, now: Instant) {
    let t = &app.theme;
    if app.mode == Mode::Filter {
        let mut p = Pen {
            buf,
            x: area.x + 1,
            y: area.y,
            end: area.right(),
        };
        p.add("/ ", t.key())
            .add(&app.filter, t.value())
            .add("▏", t.accent())
            .add("   enter keep · esc clear", t.faint());
        return;
    }
    let keys: Vec<(&str, String)> = match app.mode {
        Mode::Zoom => vec![
            ("←→", "host".into()),
            ("z", format!("window {}", WINDOWS[app.window].1)),
            ("o", "new shell".into()),
            ("p", "pause".into()),
            ("esc", "back".into()),
            ("?", "help".into()),
        ],
        _ => vec![
            ("←↑↓→", "move".into()),
            ("⏎", "zoom".into()),
            ("o", "new shell".into()),
            ("s", format!("sort:{}", app.sort.label())),
            ("/", "filter".into()),
            ("v", format!("density:{}", app.density.label())),
            ("p", "pause".into()),
            ("?", "help".into()),
            ("q", "quit".into()),
        ],
    };
    let notice = app
        .notice
        .as_ref()
        .filter(|(_, at)| now.duration_since(*at) < Duration::from_secs(4))
        .map(|(m, _)| m.as_str());
    let reserve = notice.map(|n| w(n) + 3).unwrap_or(0);
    let end = area.right().saturating_sub(reserve);
    let mut x = area.x + 1;
    for (k, d) in &keys {
        let need = w(k) + 1 + w(d) + 2;
        if x + need > end {
            break;
        }
        x = put(buf, x, area.y, k, t.key(), need);
        x = put(buf, x, area.y, &format!(" {d}  "), t.dim(), need);
    }
    if let Some(n) = notice {
        put_r(buf, area.right().saturating_sub(1), area.y, n, t.accent());
    }
}

fn pick_tier(app: &App, n: usize, avail: Rect) -> Tier {
    match app.density {
        Density::Full => return Tier::Full,
        Density::Compact => return Tier::Compact,
        Density::List => return Tier::List,
        Density::Auto => {}
    }
    if avail.width < 78 {
        return Tier::List;
    }
    for (tier, (cw, ch, gap)) in [(Tier::Full, FULL), (Tier::Compact, COMPACT)] {
        let cols = ((avail.width + gap) / (cw + gap)).max(1) as usize;
        let rows = n.div_ceil(cols) as u16;
        if rows * ch + rows.saturating_sub(1) <= avail.height {
            return tier;
        }
    }
    Tier::List
}

fn card_column(width: u16, gap: u16, count: u16, col: u16) -> (u16, u16) {
    let available = width - gap * (count - 1);
    let base = available / count;
    let extra = available % count;
    (
        col * (base + gap) + col.min(extra),
        base + u16::from(col < extra),
    )
}

fn draw_overview(f: &mut Frame, app: &App, area: Rect, now: Instant) {
    let vis = app.visible();
    if vis.is_empty() {
        let msg = if app.hosts.is_empty() {
            "connecting to your Rex hosts…"
        } else {
            "no host matches the filter"
        };
        put(
            f.buffer_mut(),
            area.x + 1,
            area.y + 1,
            msg,
            app.theme.dim(),
            area.width,
        );
        return;
    }
    let tier = pick_tier(app, vis.len(), area);
    if tier == Tier::List {
        app.cols.set(1);
        draw_list(f.buffer_mut(), app, &vis, area, now);
        let used = vis.len() as u16 + 2;
        if area.height > used + 3 {
            draw_pulse_events(
                f,
                app,
                &vis,
                Rect {
                    y: area.y + used,
                    height: area.height - used,
                    ..area
                },
            );
        }
        return;
    }
    let (cw, ch, gap) = if tier == Tier::Full { FULL } else { COMPACT };
    let cols = ((area.width + gap) / (cw + gap))
        .max(1)
        .min(vis.len() as u16);
    app.cols.set(cols as usize);
    let rows = (vis.len() as u16).div_ceil(cols);
    let n = vis.len() as u16;
    let mut grid_h = rows * ch + rows.saturating_sub(1);
    let mut ch = ch;
    let mut panel_gap = 1;
    if tier == Tier::Full && area.width >= 90 {
        // Compact PULSE puts labels beside the rows, keeping all metrics visible.
        let metrics = if vis.iter().any(|&i| !app.hosts[i].gpus().is_empty()) {
            4
        } else {
            3
        };
        let reserve = (metrics * (n + 1) + 2).max(3 * n + 8);
        let target = (area.height / 2).min(area.height.saturating_sub(1 + reserve));
        let extra = target.saturating_sub(grid_h) / rows;
        ch += extra;
        grid_h += rows * extra;
        // Two GPU rows need 12 lines for labels, large digits and two-line
        // charts. Borrow the blank separator before shrinking either chart.
        if rows == 1
            && ch == 19
            && vis
                .iter()
                .any(|&i| matches!(app.hosts[i].gpus().len(), 3 | 4))
        {
            panel_gap = 0;
            ch += 1;
            grid_h += 1;
        }
    }
    for (index, &i) in vis.iter().enumerate() {
        let (r, c) = (index as u16 / cols, index as u16 % cols);
        let row_cols = cols.min(n - r * cols);
        let (offset, cw) = card_column(area.width, gap, row_cols, c);
        let rect = Rect {
            x: area.x + offset,
            y: area.y + r * (ch + 1),
            width: cw,
            height: ch,
        };
        if rect.bottom() > area.bottom() {
            break;
        }
        draw_card(
            f,
            app,
            &app.hosts[i],
            index == app.selected,
            tier,
            rect,
            now,
        );
    }
    let rest = Rect {
        y: area.y + grid_h + panel_gap,
        height: area.bottom().saturating_sub(area.y + grid_h + panel_gap),
        ..area
    };
    if tier == Tier::Full && rest.height >= 3 * n + 8 && rest.width >= 90 {
        let ew = (rest.width / 3).clamp(36, 64);
        let pulse = Rect {
            width: rest.width - ew - 1,
            ..rest
        };
        draw_pulse(f, app, &vis, pulse);
        draw_events(
            f,
            app,
            Rect {
                x: pulse.right() + 1,
                width: ew,
                ..rest
            },
        );
    } else if rest.height >= n + 5 {
        draw_pulse_events(f, app, &vis, rest);
    } else if rest.height >= 1 {
        if let Some(l) = app.log.front() {
            log_line(
                f.buffer_mut(),
                app,
                l,
                rest.x + 1,
                rest.y,
                rest.right().saturating_sub(1),
                false,
            );
        }
    }
}

fn card_block<'a>(app: &App, h: &Host, selected: bool, now: Instant) -> Block<'a> {
    let t = &app.theme;
    let level = if live(app, h, now) {
        h.level()
    } else {
        Level::Ok
    };
    let k = glow_k(app, h, now);
    let border_st = if k > 0.0 {
        t.glow(level, k)
    } else {
        t.border(level, selected)
    };
    let (word, word_st) = status_word(app, h, now);
    let mut title = vec![Span::styled("─ ", border_st)];
    if selected {
        title.push(Span::styled("▸ ", t.accent()));
    }
    title.push(Span::styled(
        format!("{} ", h.name),
        if selected { t.value() } else { t.text() },
    ));
    if h.training() {
        title.push(Span::styled("train ", t.accent()));
    }
    let b = Block::bordered()
        .border_style(border_st)
        .title(Line::from(title))
        .title_top(
            Line::from(vec![
                Span::raw(" "),
                Span::styled(word, word_st),
                Span::styled(" ─", border_st),
            ])
            .right_aligned(),
        );
    if h.status(now, app.interval) == Status::Offline {
        b.border_set(DASHED)
    } else if selected && t.mono() {
        b.border_type(BorderType::Thick)
    } else {
        b.border_type(BorderType::Rounded)
    }
}

fn draw_card(
    f: &mut Frame,
    app: &App,
    h: &Host,
    selected: bool,
    tier: Tier,
    area: Rect,
    now: Instant,
) {
    let block = card_block(app, h, selected, now);
    let inner = block.inner(area);
    block.render(area, f.buffer_mut());
    let content = Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(2),
        ..inner
    };
    let buf = f.buffer_mut();
    if h.frame.is_none() {
        return draw_waiting(buf, app, h, content, now);
    }
    match tier {
        Tier::Full => draw_full(buf, app, h, content, now),
        _ => draw_compact(buf, app, h, content, now),
    }
}

fn draw_waiting(buf: &mut Buffer, app: &App, h: &Host, r: Rect, now: Instant) {
    let t = &app.theme;
    let offline = h.status(now, app.interval) == Status::Offline;
    let a = if offline {
        "unreachable".to_string()
    } else {
        format!("{} opening rex session", spinner(app, now))
    };
    let b: String = if offline {
        h.error.clone().unwrap_or_default()
    } else {
        "lease probe · no ssh".into()
    }
    .chars()
    .take(r.width as usize)
    .collect();
    let mid = r.y + r.height.saturating_sub(2) / 2;
    let c = |s: &str| r.x + r.width.saturating_sub(w(s)) / 2;
    put(buf, c(&a), mid, &a, t.dim(), r.width);
    put(buf, c(&b), mid + 1, &b, t.faint(), r.width);
}

fn value_style(app: &App, h: &Host, level: Level, now: Instant) -> Style {
    if live(app, h, now) {
        app.theme.level(level)
    } else {
        app.theme.dim()
    }
}

fn big(buf: &mut Buffer, x: u16, y: u16, v: Option<f64>, st: Style, pct_st: Style, max: u16) {
    let Some(v) = v else {
        put(buf, x, y + 1, "–", st, max);
        return;
    };
    // Reserve the same units column through 9 → 10 and 99 → 100.
    // In compact cards the leading 1 needs only a single stroke.
    let n = v.round().clamp(0.0, 100.0) as u32;
    let pct = max.min(13).saturating_sub(1);
    let rows = if n == 100 && max < 13 {
        ["█ █▀█ █▀█", "█ █ █ █ █", "▀ ▀▀▀ ▀▀▀"].map(String::from)
    } else {
        glyph::digits(n)
    };
    let offset = pct.saturating_sub(1 + w(&rows[0]));
    for (i, row) in rows.iter().enumerate() {
        put(
            buf,
            x + offset,
            y + i as u16,
            row,
            st,
            pct.saturating_sub(offset),
        );
    }
    put(buf, x + pct, y + 2, "%", pct_st, max.min(1));
}

fn compact_gpu_chart(
    buf: &mut Buffer,
    t: &Theme,
    history: &Ring,
    vram: &Ring,
    area: Rect,
    dim: bool,
) {
    let (x, width, height, bottom) = (area.x, area.width, area.height, area.bottom());
    // Eighth-blocks preserve 16 levels in a two-line chart.
    let half = width / 2;
    for (series, x, width, memory) in [
        (history, x, half, false),
        (vram, x + half + 1, width - half - 1, true),
    ] {
        let samples = series.tail(width as usize);
        let start = x + width - samples.len() as u16;
        for (j, value) in samples.into_iter().enumerate() {
            let levels = height * 8;
            let filled = (value.clamp(0.0, 100.0) * levels as f64 / 100.0).round() as u16;
            for row in 0..height {
                let units = filled.saturating_sub(row * 8).min(8);
                if units == 0 && row > 0 {
                    break;
                }
                let ch = if units == 0 {
                    '▁'
                } else {
                    glyph::BLOCKS[units as usize - 1]
                };
                let pct = 100.0 * (row * 8 + units) as f64 / levels as f64;
                let ink = if dim {
                    t.dim()
                } else if memory {
                    t.headline(Level::Ok, true)
                } else if t.mono() {
                    Style::new()
                } else {
                    Style::new().fg(t.heat(pct))
                };
                buf[(start + j as u16, bottom - 1 - row)]
                    .set_char(ch)
                    .set_style(ink);
            }
        }
    }
}

fn card_chart(
    buf: &mut Buffer,
    app: &App,
    history: &Ring,
    vram: Option<&Ring>,
    mut area: Rect,
    dim: bool,
) {
    if area.width < 2 || area.height == 0 {
        return;
    }
    let t = &app.theme;
    if area.height <= 2
        && area.width >= 3
        && let Some(vram) = vram
    {
        compact_gpu_chart(buf, t, history, vram, area, dim);
        return;
    }
    let footer = area.height >= 6 && area.width >= 22;
    if footer {
        area.height -= 1;
    }
    let full = area;
    let labels = area.height >= 5 && area.width >= 32;
    if labels {
        for (row, label) in [
            (0, "100"),
            ((area.height - 1) / 2, " 50"),
            (area.height - 1, "  0"),
        ] {
            put(buf, area.x, area.y + row, label, t.dim(), 3);
        }
        area.x += 4;
        area.width -= 4;
    }
    // Leave a horizontal lead-in and a two-cell tail at the current value.
    let width = area.width as usize;
    let (left, right) = if width >= 8 { (1, 2) } else { (0, 0) };
    let cols = width - left - right;
    let data = history.tail(cols + 1);
    if data.is_empty() {
        return;
    }
    let rows = area.height as usize;
    let trace = glyph::trace(&data, cols, rows);
    let memory = vram.filter(|v| v.len() > 0).map(|v| {
        let samples = v.tail(data.len());
        // A missing capacity resets VRAM only. Align its remaining samples to UTIL.
        let offset = ((data.len() - samples.len()) * cols)
            .div_ceil((data.len() - 1).max(1))
            .min(cols - 1);
        (offset, glyph::trace(&samples, cols - offset, rows))
    });
    let violet = if dim {
        t.dim()
    } else {
        t.headline(Level::Ok, true)
    };
    for (row, line) in trace.chunks_exact(cols).enumerate() {
        let level = 100.0 * (rows - 1 - row) as f64 / (rows - 1).max(1) as f64;
        let ink = if dim {
            t.dim()
        } else if t.mono() {
            Style::new()
        } else {
            Style::new().fg(t.trace(level))
        }
        .add_modifier(Modifier::BOLD);
        for col in 0..width {
            let source = col.saturating_sub(left).min(cols - 1);
            let cap = |symbol| match (col, symbol) {
                (c, '─' | '╯' | '╮') if c < left => '─',
                (c, '─' | '╭' | '╰') if c >= left + cols => '─',
                (c, _) if c < left || c >= left + cols => ' ',
                (_, ch) => ch,
            };
            let ch = cap(line[source]);
            let cell = &mut buf[(area.x + col as u16, area.y + row as u16)];
            if let Some((offset, line)) = &memory
                && source >= *offset
            {
                let mem = cap(line[row * (cols - offset) + source - offset]);
                // Alternate coincident runs, keeping the solid UTIL corners intact.
                if mem != ' ' && (ch == ' ' || (ch == '─' && mem == '─' && col % 2 == 1)) {
                    cell.set_char(match mem {
                        '─' => '╌',
                        '│' => '╎',
                        other => other,
                    })
                    .set_style(violet);
                    continue;
                }
            }
            if ch != ' ' {
                cell.set_char(ch).set_style(ink);
            }
        }
    }
    if footer && data.len() >= 2 {
        let avg = data.iter().sum::<f64>() / data.len() as f64;
        let peak = data.iter().copied().fold(0.0, f64::max);
        let elapsed = glyph::ago((data.len() - 1) as u64 * app.interval.as_secs());
        let stats = format!("avg {avg:3.0}%  max {peak:3.0}%");
        let y = full.bottom();
        if w(&elapsed) + w(&stats) < full.width {
            put(buf, full.x, y, &elapsed, t.dim(), full.width);
        }
        put_r(buf, full.right(), y, &stats, t.dim());
    }
}

fn aurora(
    buf: &mut Buffer,
    app: &App,
    data: &[f64],
    r: Rect,
    max: f64,
    th: &Threshold,
    dim: bool,
    guides: &[f64],
) {
    let t = &app.theme;
    let rows = r.height as usize;
    for (row, line) in glyph::braille(data, r.width as usize, rows, max)
        .iter()
        .enumerate()
    {
        let y = r.y + row as u16;
        let top = max * (rows - row) as f64 / rows as f64;
        let bot = max * (rows - row - 1) as f64 / rows as f64;
        let guide = guides.iter().any(|g| *g > bot && *g <= top);
        for (col, c) in line.iter().enumerate() {
            let x = r.x + col as u16;
            if c.ch == ' ' {
                if guide {
                    buf.set_string(x, y, "┄", t.faint());
                }
                continue;
            }
            buf.set_string(
                x,
                y,
                c.ch.to_string(),
                ramp_fg(t, th.ramp(c.value.min(c.top)), dim),
            );
        }
    }
}

fn gauge8(
    buf: &mut Buffer,
    app: &App,
    x: u16,
    y: u16,
    width: u16,
    pct: f64,
    th: &Threshold,
    dim: bool,
) {
    let t = &app.theme;
    buf.set_string(x, y, "▕", t.faint());
    for (i, (ch, pos)) in glyph::eighths(pct / 100.0, width as usize)
        .into_iter()
        .enumerate()
    {
        buf.set_string(
            x + 1 + i as u16,
            y,
            ch.to_string(),
            ramp_fg(t, th.ramp(pos * 100.0), dim),
        );
    }
    buf.set_string(x + 1 + width, y, "▏", t.faint());
}

fn spark(
    buf: &mut Buffer,
    app: &App,
    x: u16,
    y: u16,
    data: &[f64],
    width: u16,
    th: &Threshold,
    dim: bool,
) {
    let t = &app.theme;
    for (i, (ch, v)) in glyph::spark_cells(data, width as usize, 100.0)
        .into_iter()
        .enumerate()
    {
        buf.set_string(x + i as u16, y, ch.to_string(), ramp_fg(t, th.ramp(v), dim));
    }
}

fn throttle_word(h: &Host, short: bool) -> Option<(String, Level)> {
    let th = h.throttled();
    let has = |tag: &str| th.iter().any(|(_, t)| t.contains(&tag));
    let (tag, level) = if has("thermal") {
        (if short { "hot" } else { "thermal" }, Level::Crit)
    } else if has("hw") {
        (if short { "hw" } else { "hw slow" }, Level::Crit)
    } else if has("pwr") {
        (if short { "pwr" } else { "pwr cap" }, Level::Ok)
    } else {
        return None;
    };
    let n = th.len();
    Some((
        if n > 1 {
            format!("▲ {tag} ×{n}")
        } else {
            format!("▲ {tag} g{}", th[0].0)
        },
        level,
    ))
}

fn job_line(buf: &mut Buffer, app: &App, h: &Host, x: u16, y: u16, tw: u16) {
    let t = &app.theme;
    let Some(j) = h.jobs.first() else { return };
    let more = if h.jobs.len() > 1 {
        format!("+{}", h.jobs.len() - 1)
    } else {
        String::new()
    };
    let gl = j.gpu_label();
    let mut p = Pen {
        buf,
        x,
        y,
        end: (x + tw).saturating_sub(w(&more) + w(&gl) + 3),
    };
    p.add("▸ ", t.accent())
        .add(j.name(), t.value())
        .add(" ", t.text())
        .add(&j.user, t.dim());
    let mut q = Pen {
        buf,
        x: (x + tw).saturating_sub(w(&more) + w(&gl) + 1),
        y,
        end: x + tw,
    };
    q.add(&gl, t.text());
    if !more.is_empty() {
        q.add(" ", t.text()).add(&more, t.dim());
    }
}

fn gpu_grid(buf: &mut Buffer, app: &App, h: &Host, area: Rect, dim: bool) -> bool {
    let gpus = h.gpus();
    let rows = gpus.len().div_ceil(2);
    if gpus.len() < 2 || rows * 2 > area.height as usize || area.width < 33 {
        return false;
    }
    let rows = rows as u16;
    let t = &app.theme;
    // Each reading needs 11 columns for a fixed-position 100% including
    // the unit. Use the smaller tile for both sides to avoid mixed sizes.
    let large = (area.width - 3) / 2 >= 22 && area.height / rows >= 5;
    let mid = area.x + area.width / 2;
    for y in area.y..area.bottom() {
        put(buf, mid, y, "│", t.dim(), 1);
    }
    for (i, g) in gpus.iter().enumerate() {
        let row = i as u16 / 2;
        let y = area.y + row * area.height / rows;
        let bottom = area.y + (row + 1) * area.height / rows;
        let (x, width) = if i % 2 == 0 {
            (area.x, mid - area.x - 1)
        } else {
            (mid + 2, area.right() - mid - 2)
        };
        let util = g.util as f64;
        let mem = g.vram_pct();
        let gpu_st = if dim {
            t.dim()
        } else {
            t.headline(Level::Ok, false)
        };
        let mem_st = if dim {
            t.dim()
        } else {
            t.headline(VRAM.level(mem.unwrap_or_default()), true)
        };
        let header = if large {
            let half = width / 2;
            put(buf, x, y, &format!("GPU {}", g.index), t.dim(), half);
            put(
                buf,
                x + half,
                y,
                if bottom - y >= 7 {
                    "VRAM ╌╌"
                } else {
                    "VRAM"
                },
                t.dim(),
                width - half,
            );
            big(buf, x, y + 1, Some(util), gpu_st, t.dim(), half);
            big(buf, x + half, y + 1, mem, mem_st, t.dim(), width - half);
            4
        } else {
            let mut p = Pen {
                buf,
                x,
                y,
                end: x + width,
            };
            let label = if width >= 20 { "GPU " } else { "G" };
            p.add(&format!("{label}{} ", g.index), t.dim())
                .add(&format!("{util:3.0}%"), gpu_st)
                .add(if width >= 20 { " VRAM " } else { " V " }, t.dim())
                .add(
                    &mem.map_or_else(|| "   –".into(), |v| format!("{v:3.0}%")),
                    mem_st,
                );
            1
        };
        if let Some(history) = h.hist.by_gpu.get(&g.index) {
            card_chart(
                buf,
                app,
                &history.util,
                Some(&history.vram),
                Rect::new(x, y + header, width, bottom - y - header),
                dim,
            );
        }
    }
    true
}

fn draw_full_training(buf: &mut Buffer, app: &App, h: &Host, r: Rect, now: Instant) {
    let t = &app.theme;
    let Some(fr) = h.frame.as_ref() else { return };
    let dim = !live(app, h, now);
    let (x, tw) = (r.x, r.width);
    let mx = x + tw / 2;
    let mut y = r.y;
    let gpus = h.gpus();
    let top = Rect::new(x, y, tw, r.height.saturating_sub(6));
    if gpu_grid(buf, app, h, top, dim) {
        y = top.bottom();
    } else {
        put(buf, x, y, "GPU", t.dim(), tw);
        put(buf, mx, y, "VRAM ╌╌", t.dim(), tw / 2);
        y += 1;
        let util = tween(app, &h.hist.gpu, h, now).or(h.gpu_avg());
        let vram = h.vram_pct();
        let vst = if dim {
            t.dim()
        } else {
            t.headline(VRAM.level(vram.unwrap_or(0.0)), true)
        };
        big(
            buf,
            x,
            y,
            util,
            if dim {
                t.dim()
            } else {
                t.headline(Level::Ok, false)
            },
            t.dim(),
            tw / 2,
        );
        big(buf, mx, y, vram, vst, t.dim(), tw / 2);
        y += 3;
        let chart_height = 2 + r.height.saturating_sub(FULL.1 - 2);
        card_chart(
            buf,
            app,
            &h.hist.gpu,
            Some(&h.hist.vram),
            Rect::new(x, y, tw, chart_height),
            dim,
        );
        y += chart_height;
    }
    let thr = throttle_word(h, false);
    let mut p = Pen {
        buf,
        x,
        y,
        end: (x + tw).saturating_sub(thr.as_ref().map_or(0, |(s, _)| w(s) + 1)),
    };
    p.add(&format!("{}× ", gpus.len()), t.dim());
    for g in gpus.iter().take(8) {
        let hot = g
            .throttle_tags()
            .iter()
            .any(|tag| *tag == "thermal" || *tag == "hw");
        let st = if !hot || dim {
            ramp_fg(t, NEUTRAL.ramp(g.util as f64), dim)
        } else {
            t.level(Level::Warn)
        };
        p.add(&glyph::block_for(g.util as f64, 100.0).to_string(), st);
    }
    let hot = gpus
        .iter()
        .filter_map(|g| g.temp_c)
        .fold(f32::NAN, f32::max);
    if !hot.is_nan() {
        let tl = GPU_TEMP.level(hot as f64);
        p.add(
            &format!(" {hot:.0}°"),
            if tl > Level::Ok && !dim {
                t.level(tl)
            } else {
                t.text()
            },
        );
    }
    let (pw, pl) = gpus.iter().fold((0.0f32, 0.0f32), |a, g| {
        (
            a.0 + g.power_w.unwrap_or(0.0),
            a.1 + g.power_limit_w.unwrap_or(0.0),
        )
    });
    if pw > 0.0 {
        let txt = if pl > 0.0 {
            format!(" {:.0}/{:.0}W", pw, pl)
        } else {
            format!(" {pw:.0}W")
        };
        p.add(&txt, t.dim());
    }
    if let Some((s, l)) = &thr {
        put_r(buf, x + tw, y, s, if dim { t.dim() } else { t.level(*l) });
    }
    y += 1;
    job_line(buf, app, h, x, y, tw);
    y += 1;
    let mut p = Pen {
        buf,
        x,
        y,
        end: x + tw,
    };
    let cpu = h.cpu_pct;
    p.add("CPU ", t.dim()).add(
        &cpu.map(|c| format!("{c:.0}%"))
            .unwrap_or_else(|| "–".into()),
        value_style(app, h, h.gates.cpu.level, now),
    );
    p.add(" MEM ", t.dim()).add(
        &h.mem_pct()
            .map(|m| format!("{m:.0}%"))
            .unwrap_or_else(|| "–".into()),
        value_style(app, h, h.gates.mem.level, now),
    );
    if h.split.iowait >= 1.0 {
        p.add(" iow ", t.dim()).add(
            &format!("{:.0}", h.split.iowait),
            if h.split.iowait >= 10.0 {
                t.level(Level::Warn)
            } else {
                t.text()
            },
        );
    }
    if let Some(lpc) = h.load_per_core() {
        put_r(
            buf,
            x + tw,
            y,
            &format!("{lpc:.2}/c"),
            ramp_fg(t, LOAD_PER_CORE.ramp(lpc), dim),
        );
    }
    y += 1;
    net_disk_line(buf, app, h, x, y, tw, dim);
    y += 1;
    let last = r.bottom().saturating_sub(1).max(y + 1);
    if y < last {
        let mut p = Pen {
            buf,
            x,
            y,
            end: x + tw,
        };
        if let (Some(pc), Some((size, used))) = (h.shm_pct(), h.shm_kb) {
            p.add("SHM ", t.dim())
                .add(
                    &format!("{pc:.0}%"),
                    if dim { t.dim() } else { t.level(SHM.level(pc)) },
                )
                .add(
                    &format!(" {}/{}G", glyph::gib(used), glyph::gib(size)),
                    t.faint(),
                );
        }
        if let Some(n) = h.oom_kills {
            let new = h.oom_new();
            let (txt, st) = if new > 0 {
                (
                    format!("OOM +{new}"),
                    if dim { t.dim() } else { t.level(Level::Crit) },
                )
            } else {
                (format!("oom {n}"), t.faint())
            };
            put_r(buf, x + tw, y, &txt, st);
        }
    }
    meta_line(buf, app, h, fr, x, last, tw);
}

fn draw_full(buf: &mut Buffer, app: &App, h: &Host, r: Rect, now: Instant) {
    if h.training() || h.gpus().len() > 1 {
        return draw_full_training(buf, app, h, r, now);
    }
    let t = &app.theme;
    let Some(fr) = h.frame.as_ref() else { return };
    let dim = !live(app, h, now);
    let (x, tw) = (r.x, r.width);
    let mx = x + tw / 2;
    let mut y = r.y;
    put(buf, x, y, "CPU", t.dim(), tw);
    put(buf, mx, y, "MEM", t.dim(), tw / 2);
    y += 1;
    let cpu = tween(app, &h.hist.cpu, h, now).or(h.cpu_pct);
    let mem = tween(app, &h.hist.mem, h, now).or(h.mem_pct());
    big(
        buf,
        x,
        y,
        cpu,
        if live(app, h, now) {
            t.headline(h.gates.cpu.level, false)
        } else {
            t.dim()
        },
        t.dim(),
        tw / 2,
    );
    big(
        buf,
        mx,
        y,
        mem,
        if live(app, h, now) {
            t.headline(h.gates.mem.level, true)
        } else {
            t.dim()
        },
        t.dim(),
        tw / 2,
    );
    y += 3;
    let chart_height = 2 + r.height.saturating_sub(FULL.1 - 2);
    card_chart(
        buf,
        app,
        &h.hist.cpu,
        None,
        Rect::new(x, y, tw, chart_height),
        dim,
    );
    y += chart_height;
    let s = h.split;
    let mut p = Pen {
        buf,
        x,
        y,
        end: x + tw,
    };
    p.add("usr ", t.dim())
        .add(&format!("{:.0}", s.user), t.text())
        .add(" sys ", t.dim())
        .add(&format!("{:.0}", s.system), t.text());
    p.add(" iow ", t.dim()).add(
        &format!("{:.0}", s.iowait),
        if s.iowait >= 10.0 {
            t.level(Level::Warn)
        } else {
            t.text()
        },
    );
    if chart_height < 6 {
        let plot = tw - 3 - if chart_height >= 5 && tw >= 32 { 4 } else { 0 };
        let count = h.hist.cpu.len().saturating_sub(1).min(plot as usize);
        let elapsed = glyph::ago(count as u64 * app.interval.as_secs());
        let range = format!("{elapsed} ── now");
        if p.x + w(&range) < x + tw {
            put_r(buf, x + tw, y, &range, t.dim());
        }
    }
    y += 1;
    let used = fr.mem_total_kb.saturating_sub(fr.mem_avail_kb);
    let right = format!("{}/{}G", glyph::gib(used), glyph::gib(fr.mem_total_kb));
    put(buf, x, y, "MEM", t.dim(), 3);
    gauge8(
        buf,
        app,
        x + 4,
        y,
        tw.saturating_sub(4 + 2 + w(&right) + 1),
        h.mem_pct().unwrap_or(0.0),
        &MEM,
        dim,
    );
    put_r(buf, x + tw, y, &right, t.text());
    y += 1;
    let mut p = Pen {
        buf,
        x,
        y,
        end: x + tw,
    };
    p.add("LOAD ", t.dim()).add(
        &format!("{:.2} {:.2} {:.2}", fr.load[0], fr.load[1], fr.load[2]),
        t.text(),
    );
    if let Some(lpc) = h.load_per_core() {
        put_r(
            buf,
            x + tw,
            y,
            &format!("{lpc:.2}/c"),
            ramp_fg(t, LOAD_PER_CORE.ramp(lpc), dim),
        );
    }
    y += 1;
    let gpus = h.gpus();
    if !gpus.is_empty() {
        let mut p = Pen {
            buf,
            x,
            y,
            end: x + tw,
        };
        p.add("GPU ", t.dim())
            .add(&format!("{}× ", gpus.len()), t.text());
        for g in gpus.iter().take(8) {
            p.add(
                &glyph::block_for(g.util as f64, 100.0).to_string(),
                ramp_fg(t, g.util as f64 * 0.74, dim),
            );
        }
        p.add(&format!(" {:.0}%", h.gpu_avg().unwrap_or(0.0)), t.value());
        let (u, tot) = gpus.iter().fold((0.0, 0.0), |a, g| {
            (a.0 + g.mem_used_mib, a.1 + g.mem_total_mib)
        });
        let vst = if tot > 0.0 && u / tot >= 0.9 {
            t.level(Level::Warn)
        } else {
            t.dim()
        };
        put_r(
            buf,
            x + tw,
            y,
            &format!("vram {:.0}/{:.0}G", u / 1024.0, tot / 1024.0),
            vst,
        );
        y += 1;
    }
    net_disk_line(buf, app, h, x, y, tw, dim);
    let last = r.bottom().saturating_sub(1).max(y + 1);
    meta_line(buf, app, h, fr, x, last, tw);
}

fn net_disk_line(buf: &mut Buffer, app: &App, h: &Host, x: u16, y: u16, tw: u16, dim: bool) {
    let t = &app.theme;
    let mut p = Pen {
        buf,
        x,
        y,
        end: x + tw,
    };
    p.add("NET ", t.dim())
        .add("↓", t.faint())
        .add(&glyph::rate_short(h.rx_bps), t.text())
        .add(" ↑", t.faint())
        .add(&glyph::rate_short(h.tx_bps), t.text());
    if let Some(m) = h.disk_max() {
        let pc = 100.0 * m.used_kb as f64 / m.size_kb as f64;
        let txt = format!("{pc:.0}%");
        put_r(
            buf,
            x + tw,
            y,
            &txt,
            if dim {
                t.dim()
            } else {
                t.level(DISK.level(pc))
            },
        );
        let path: String = m.path.chars().take(10).collect();
        put_r(
            buf,
            x + tw - w(&txt) - 1,
            y,
            &format!("DISK {path}"),
            t.dim(),
        );
    }
}

fn meta_line(
    buf: &mut Buffer,
    app: &App,
    h: &Host,
    fr: &crate::frame::Frame,
    x: u16,
    last: u16,
    tw: u16,
) {
    let t = &app.theme;
    let meta = match (&h.version, h.rev) {
        (Some(v), Some(rv)) => format!("rex {} · rev {rv}", glyph::short_version(v)),
        _ => "rex …".into(),
    };
    let right = format!("{}c · {}", fr.ncpu, glyph::uptime(fr.uptime_s));
    let room = tw.saturating_sub(w(&right) + 2);
    let meta = if w(&meta) <= room {
        meta
    } else {
        meta.replacen("rex ", "", 1).replacen(" · rev ", " · r", 1)
    };
    put(buf, x, last, &meta, t.faint(), room);
    put_r(buf, x + tw, last, &right, t.faint());
}

fn draw_compact_training(buf: &mut Buffer, app: &App, h: &Host, r: Rect, now: Instant) {
    let t = &app.theme;
    let dim = !live(app, h, now);
    let (x, tw) = (r.x, r.width);
    let util = tween(app, &h.hist.gpu, h, now).or(h.gpu_avg());
    big(
        buf,
        x,
        r.y,
        util,
        if dim {
            t.dim()
        } else {
            t.headline(Level::Ok, false)
        },
        t.dim(),
        11,
    );
    let rx = x + 11;
    let rw = tw.saturating_sub(11);
    let vram = h.vram_pct();
    let vl = VRAM.level(vram.unwrap_or(0.0));
    put(buf, rx, r.y, "VRAM", t.dim(), 4);
    put_r(
        buf,
        x + tw,
        r.y,
        &vram
            .map(|m| format!("{m:.0}%"))
            .unwrap_or_else(|| "–".into()),
        if dim { t.dim() } else { t.level(vl) },
    );
    gauge8(
        buf,
        app,
        rx.saturating_sub(1),
        r.y + 1,
        rw.saturating_sub(1),
        vram.unwrap_or(0.0),
        &VRAM,
        dim,
    );
    if let Some((s, l)) = throttle_word(h, true) {
        put_r(
            buf,
            x + tw,
            r.y + 2,
            &s,
            if dim || l == Level::Ok {
                t.dim()
            } else {
                t.level(l)
            },
        );
    } else {
        let mut p = Pen {
            buf,
            x: rx,
            y: r.y + 2,
            end: x + tw,
        };
        for g in h.gpus().iter().take(rw as usize) {
            p.add(
                &glyph::block_for(g.util as f64, 100.0).to_string(),
                ramp_fg(t, NEUTRAL.ramp(g.util as f64), dim),
            );
        }
    }
    card_chart(
        buf,
        app,
        &h.hist.gpu,
        Some(&h.hist.vram),
        Rect::new(x, r.y + 3, tw, 1),
        dim,
    );
    job_line(buf, app, h, x, r.y + 4, tw);
    let right = if h.oom_new() > 0 {
        format!("OOM +{}", h.oom_new())
    } else {
        String::new()
    };
    let mut p = Pen {
        buf,
        x,
        y: r.y + 5,
        end: (x + tw).saturating_sub(w(&right) + 1),
    };
    p.add("cpu ", t.faint()).add(
        &h.cpu_pct
            .map(|c| format!("{c:.0}%"))
            .unwrap_or_else(|| "–".into()),
        value_style(app, h, h.gates.cpu.level, now),
    );
    p.add(" mem ", t.faint()).add(
        &h.mem_pct()
            .map(|m| format!("{m:.0}%"))
            .unwrap_or_else(|| "–".into()),
        value_style(app, h, h.gates.mem.level, now),
    );
    let st = if h.oom_new() == 0 {
        t.faint()
    } else if dim {
        t.dim()
    } else {
        t.level(Level::Crit)
    };
    put_r(buf, x + tw, r.y + 5, &right, st);
}

fn draw_compact(buf: &mut Buffer, app: &App, h: &Host, r: Rect, now: Instant) {
    if h.training() {
        return draw_compact_training(buf, app, h, r, now);
    }
    let t = &app.theme;
    let Some(fr) = h.frame.as_ref() else { return };
    let dim = !live(app, h, now);
    let (x, tw) = (r.x, r.width);
    let cpu = tween(app, &h.hist.cpu, h, now).or(h.cpu_pct);
    big(
        buf,
        x,
        r.y,
        cpu,
        if live(app, h, now) {
            t.headline(h.gates.cpu.level, false)
        } else {
            t.dim()
        },
        t.dim(),
        11,
    );
    let rx = x + 11;
    let rw = tw.saturating_sub(11);
    let mem = h.mem_pct();
    put(buf, rx, r.y, "MEM", t.dim(), 3);
    put_r(
        buf,
        x + tw,
        r.y,
        &mem.map(|m| format!("{m:.0}%"))
            .unwrap_or_else(|| "–".into()),
        value_style(app, h, h.gates.mem.level, now),
    );
    gauge8(
        buf,
        app,
        rx.saturating_sub(1),
        r.y + 1,
        rw.saturating_sub(1),
        mem.unwrap_or(0.0),
        &MEM,
        dim,
    );
    let used = fr.mem_total_kb.saturating_sub(fr.mem_avail_kb);
    put_r(
        buf,
        x + tw,
        r.y + 2,
        &format!(
            "{:.0}/{:.0}G",
            used as f64 / 1_048_576.0,
            fr.mem_total_kb as f64 / 1_048_576.0
        ),
        t.text(),
    );
    spark(
        buf,
        app,
        x,
        r.y + 3,
        &h.hist.cpu.tail(tw as usize),
        tw,
        &CPU,
        dim,
    );
    let lpc = h
        .load_per_core()
        .map(|v| format!("{v:.2}/c"))
        .unwrap_or_default();
    let mut p = Pen {
        buf,
        x,
        y: r.y + 4,
        end: (x + tw).saturating_sub(w(&lpc) + 1),
    };
    p.add("ld ", t.dim())
        .add(&format!("{:.2}", fr.load[0]), t.text());
    if let Some(g) = h.gpu_avg() {
        let s = format!(" gpu {g:.0}%");
        if p.x + w(&s) <= p.end {
            p.add(" gpu ", t.dim()).add(&format!("{g:.0}%"), t.text());
        }
    }
    if let Some(v) = h.load_per_core() {
        put_r(
            buf,
            x + tw,
            r.y + 4,
            &lpc,
            ramp_fg(t, LOAD_PER_CORE.ramp(v), dim),
        );
    }
    put(
        buf,
        x,
        r.y + 5,
        &h.rev.map(|r| format!("rev {r}")).unwrap_or_default(),
        t.faint(),
        tw,
    );
    put_r(buf, x + tw, r.y + 5, &glyph::uptime(fr.uptime_s), t.faint());
}

fn draw_list(buf: &mut Buffer, app: &App, vis: &[usize], area: Rect, now: Instant) {
    let t = &app.theme;
    let name_w = vis
        .iter()
        .map(|&i| w(&app.hosts[i].name))
        .max()
        .unwrap_or(4)
        .max(4)
        + 1;
    let x0 = area.x + 1;
    let (spark_w, gauge_w) = (8u16, 8u16);
    let mut p = Pen {
        buf,
        x: x0 + 2,
        y: area.y,
        end: area.right(),
    };
    p.add(&format!("{:<nw$}", "host", nw = name_w as usize), t.dim())
        .add(
            &format!("{:<cw$}", "cpu", cw = (spark_w + 5) as usize),
            t.dim(),
        );
    p.add(
        &format!("{:<mw$}", "mem", mw = (gauge_w + 8) as usize),
        t.dim(),
    )
    .add("ld/c   gpu", t.dim());
    for (n, &i) in vis.iter().enumerate() {
        let y = area.y + 1 + n as u16;
        if y >= area.bottom() {
            break;
        }
        let h = &app.hosts[i];
        let sel = n == app.selected;
        let (g, gst) = status_glyph(app, h, now);
        let dim = !live(app, h, now);
        let mut p = Pen {
            buf,
            x: x0,
            y,
            end: area.right(),
        };
        p.add(&g.to_string(), gst).add(" ", t.text());
        p.add(
            &format!("{:<nw$}", h.name, nw = name_w as usize),
            if sel {
                t.value().add_modifier(Modifier::UNDERLINED)
            } else {
                t.text()
            },
        );
        match h.status(now, app.interval) {
            Status::Offline => {
                let ago = h
                    .last_frame
                    .map(|l| glyph::ago(now.duration_since(l).as_secs()))
                    .unwrap_or_default();
                p.add(&format!("offline {ago}"), t.off());
                if let (Some(c), Some(m)) = (h.cpu_pct, h.mem_pct()) {
                    p.add(&format!(" · was cpu {c:.0}% mem {m:.0}%"), t.faint());
                }
            }
            Status::Connecting => {
                p.add(&format!("{} connecting…", spinner(app, now)), t.dim());
            }
            _ => {
                p.add(
                    &format!(
                        "{:>4} ",
                        h.cpu_pct.map(|v| format!("{v:.0}%")).unwrap_or_default()
                    ),
                    value_style(app, h, h.gates.cpu.level, now),
                );
                let sx = p.x;
                spark(
                    p.buf,
                    app,
                    sx,
                    y,
                    &h.hist.cpu.tail(spark_w as usize),
                    spark_w,
                    &CPU,
                    dim,
                );
                p.x += spark_w + 1;
                p.add(
                    &format!(
                        "{:>4} ",
                        h.mem_pct().map(|v| format!("{v:.0}%")).unwrap_or_default()
                    ),
                    value_style(app, h, h.gates.mem.level, now),
                );
                let gx = p.x;
                gauge8(
                    p.buf,
                    app,
                    gx,
                    y,
                    gauge_w,
                    h.mem_pct().unwrap_or(0.0),
                    &MEM,
                    dim,
                );
                p.x += gauge_w + 3;
                p.add(
                    &format!(
                        "{:<7}",
                        h.load_per_core()
                            .map(|v| format!("{v:.2}"))
                            .unwrap_or_else(|| "–".into())
                    ),
                    t.text(),
                );
                p.add(
                    &h.gpu_avg()
                        .map(|g| format!("{g:.0}%"))
                        .unwrap_or_else(|| "–".into()),
                    t.text(),
                );
            }
        }
    }
}

fn heat_series(h: &Host, which: Heat, n: usize) -> (Vec<f64>, Option<String>) {
    match which {
        Heat::Cpu => (h.hist.cpu.tail(n), h.cpu_pct.map(|v| format!("{v:.0}%"))),
        Heat::Mem => (
            h.hist
                .mem
                .tail(n)
                .into_iter()
                .map(|v| MEM.ramp(v))
                .collect(),
            h.mem_pct().map(|v| format!("{v:.0}%")),
        ),
        Heat::Load => (
            h.hist
                .load_pc
                .tail(n)
                .into_iter()
                .map(|v| LOAD_PER_CORE.ramp(v))
                .collect(),
            h.load_per_core().map(|v| format!("{v:.2}")),
        ),
        Heat::Gpu => (h.hist.gpu.tail(n), h.gpu_avg().map(|v| format!("{v:.0}%"))),
    }
}

fn heat_label(which: Heat) -> &'static str {
    match which {
        Heat::Cpu => "cpu",
        Heat::Mem => "mem",
        Heat::Load => "load/core",
        Heat::Gpu => "gpu",
    }
}

fn heat_row(
    buf: &mut Buffer,
    app: &App,
    h: &Host,
    which: Heat,
    x: u16,
    y: u16,
    width: u16,
) -> Option<String> {
    let t = &app.theme;
    let (vals, label) = heat_series(h, which, width as usize);
    let pad = width as usize - vals.len();
    for i in 0..pad {
        buf.set_string(x + i as u16, y, "·", t.faint());
    }
    for (i, v) in vals.iter().enumerate() {
        let (s, st) = if t.mono() {
            (Theme::shade(*v).to_string(), Style::new())
        } else {
            (" ".to_string(), Style::new().bg(t.heat(*v)))
        };
        buf.set_string(x + (pad + i) as u16, y, s, st);
    }
    label
}

fn panel<'a>(t: &Theme, title: &str, right: &str) -> Block<'a> {
    let mut b = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(t.faint())
        .title(Line::from(vec![
            Span::styled("─ ", t.faint()),
            Span::styled(format!("{title} "), t.value()),
        ]));
    if !right.is_empty() {
        b = b.title_top(
            Line::from(vec![
                Span::styled(format!(" {right} "), t.dim()),
                Span::styled("─", t.faint()),
            ])
            .right_aligned(),
        );
    }
    b
}

fn draw_pulse(f: &mut Frame, app: &App, vis: &[usize], area: Rect) {
    let t = &app.theme;
    let name_w = vis
        .iter()
        .map(|&i| w(&app.hosts[i].name))
        .max()
        .unwrap_or(3)
        + 2;
    let any_gpu = vis.iter().any(|&i| !app.hosts[i].gpus().is_empty());
    let metrics = if any_gpu { 4 } else { 3 };
    let inline = area.height < metrics * (vis.len() as u16 + 1) + 3;
    let gutter = if inline { 10 } else { 0 };
    let strip = area.width.saturating_sub(name_w + 4 + 7 + gutter);
    let mins = (strip as u64 * app.interval.as_secs()).div_ceil(60);
    let metric = heat_label(app.heat);
    let block = panel(
        t,
        "PULSE",
        &format!("H {metric} first · last {mins}m · {strip} samples"),
    );
    let inner = block.inner(area);
    block.render(area, f.buffer_mut());
    let buf = f.buffer_mut();
    let x = inner.x + 1 + gutter;
    let order: Vec<Heat> = std::iter::once(app.heat)
        .chain([Heat::Cpu, Heat::Gpu, Heat::Mem, Heat::Load])
        .filter(|&m| m != Heat::Gpu || any_gpu)
        .fold(Vec::new(), |mut v, m| {
            if !v.contains(&m) {
                v.push(m);
            }
            v
        });
    let group_h = vis.len() as u16 + u16::from(!inline);
    let available = inner.height.saturating_sub(1);
    let groups = (available / group_h).min(order.len() as u16);
    for (idx, which) in order.into_iter().take(groups as usize).enumerate() {
        let mut y = inner.y + idx as u16 * (available - group_h) / groups.saturating_sub(1).max(1);
        let label = heat_label(which);
        put(buf, x - gutter, y, label, t.dim(), inner.width);
        y += u16::from(!inline);
        for (n, &i) in vis.iter().enumerate() {
            if y + 1 >= inner.bottom() {
                break;
            }
            let h = &app.hosts[i];
            put(
                buf,
                x,
                y,
                &h.name,
                if n == app.selected {
                    t.value()
                } else {
                    t.text()
                },
                name_w,
            );
            let v = heat_row(buf, app, h, which, x + name_w, y, strip);
            put_r(
                buf,
                inner.right().saturating_sub(1),
                y,
                &v.unwrap_or_else(|| "–".into()),
                t.text(),
            );
            y += 1;
        }
    }
    let ay = inner.bottom().saturating_sub(1);
    put(buf, x + name_w, ay, &format!("-{mins}m"), t.faint(), 6);
    put_r(buf, x + name_w + strip, ay, "now", t.faint());
}

fn log_line(
    buf: &mut Buffer,
    app: &App,
    l: &super::LogLine,
    x: u16,
    y: u16,
    end: u16,
    short: bool,
) {
    let t = &app.theme;
    let st = match l.level {
        Some(lv) if lv > Level::Ok => t.level(lv),
        _ => t.state(Level::Ok),
    };
    let clock = app.clock(l.at);
    let mut p = Pen { buf, x, y, end };
    p.add(if short { &clock[..5] } else { &clock }, t.faint())
        .add(" ", t.text())
        .add(&l.glyph.to_string(), st);
    let hw = app
        .hosts
        .iter()
        .map(|h| w(&h.name))
        .max()
        .unwrap_or(4)
        .max(4) as usize;
    p.add(&format!(" {:<hw$} ", l.host), t.text())
        .add(&l.text, t.dim());
}

fn draw_events(f: &mut Frame, app: &App, area: Rect) {
    let t = &app.theme;
    let block = panel(t, "EVENTS", if app.acked { "" } else { "a ack" });
    let inner = block.inner(area);
    block.render(area, f.buffer_mut());
    let buf = f.buffer_mut();
    let x = inner.x + 1;
    let end = inner.right().saturating_sub(1);
    let cost_rows = 4u16;
    let room = inner.height.saturating_sub(cost_rows);
    for (n, l) in app.log.iter().take(room as usize).enumerate() {
        log_line(buf, app, l, x, inner.y + n as u16, end, inner.width < 40);
    }
    if inner.height > cost_rows {
        let y = inner.bottom() - cost_rows;
        put(
            buf,
            x,
            y,
            &"┄".repeat(inner.width.saturating_sub(2) as usize),
            t.faint(),
            inner.width,
        );
        let rss = app
            .collector_rss_kb
            .map(|k| format!("1 proc · {} MB", k / 1024))
            .unwrap_or_else(|| "1 proc".into());
        let rows = [
            ("collector", rss),
            ("transport", "rex lease · 0 ssh".to_string()),
            (
                "tui",
                format!(
                    "frames {:.1}/s · {}",
                    app.fps,
                    if app.fps <= 1.0 { "idle" } else { "easing" }
                ),
            ),
        ];
        for (i, (k, v)) in rows.iter().enumerate() {
            let yy = y + 1 + i as u16;
            put(buf, x, yy, k, t.dim(), 12);
            put_r(buf, end, yy, v, t.text());
        }
    }
}

fn draw_pulse_events(f: &mut Frame, app: &App, vis: &[usize], area: Rect) {
    let t = &app.theme;
    let name_w = vis
        .iter()
        .map(|&i| w(&app.hosts[i].name))
        .max()
        .unwrap_or(3)
        + 1;
    let strip = (area.width.saturating_sub(name_w + 4 + 26) / 2).max(6);
    let block = panel(
        t,
        "PULSE · EVENTS",
        &format!("last {}s", strip as u64 * app.interval.as_secs()),
    );
    let inner = block.inner(area);
    block.render(area, f.buffer_mut());
    let buf = f.buffer_mut();
    let x = inner.x + 1;
    let mut y = inner.y;
    for (n, &i) in vis.iter().enumerate() {
        if y >= inner.bottom() {
            break;
        }
        let h = &app.hosts[i];
        put(
            buf,
            x,
            y,
            &h.name,
            if n == app.selected {
                t.value()
            } else {
                t.text()
            },
            name_w,
        );
        let mut cx = x + name_w;
        let second = if h.gpus().is_empty() {
            (Heat::Mem, "mem ")
        } else {
            (Heat::Gpu, "gpu ")
        };
        for (which, label) in [(Heat::Cpu, "cpu "), second] {
            cx = put(buf, cx, y, label, t.dim(), 4);
            let v = heat_row(buf, app, h, which, cx, y, strip).unwrap_or_else(|| "–".into());
            cx += strip;
            cx = put(buf, cx, y, &format!(" {v:>4}   "), t.text(), 8);
        }
        y += 1;
    }
    y += 1;
    let end = inner.right().saturating_sub(1);
    for l in &app.log {
        if y >= inner.bottom() {
            break;
        }
        log_line(buf, app, l, x, y, end, false);
        y += 1;
    }
}

fn downsample(data: Vec<f64>, cols: usize) -> Vec<f64> {
    if data.len() <= cols || cols == 0 {
        return data;
    }
    let k = data.len().div_ceil(cols);
    data.chunks(k)
        .map(|c| c.iter().copied().fold(0.0, f64::max))
        .collect()
}

fn draw_zoom(f: &mut Frame, app: &App, h: &Host, area: Rect, now: Instant) {
    let t = &app.theme;
    let vis = app.visible();
    {
        let buf = f.buffer_mut();
        let (word, wst) = status_word(app, h, now);
        let mut p = Pen {
            buf,
            x: area.x + 1,
            y: area.y,
            end: area.right().saturating_sub(24),
        };
        p.add("◆ ", t.accent())
            .add("rex·monitor", t.value())
            .add("  ›  ", t.faint())
            .add(&h.name, t.value())
            .add("  ", t.text())
            .add(&word, wst);
        if let Some(fr) = &h.frame {
            p.add(
                &format!(
                    "   {} · linux {}",
                    fr.hostname,
                    fr.kernel.split('-').next().unwrap_or("")
                ),
                t.dim(),
            );
        }
        if let (Some(v), Some(r)) = (&h.version, h.rev) {
            p.add(&format!(" · rex {v} · api rev {r}"), t.dim());
        }
        if vis.len() > 1 {
            let prev = &app.hosts[vis[(app.selected + vis.len() - 1) % vis.len()]].name;
            let next = &app.hosts[vis[(app.selected + 1) % vis.len()]].name;
            put_r(
                buf,
                area.right().saturating_sub(1),
                area.y,
                &format!("‹ {prev} │ {next} ›"),
                t.dim(),
            );
        }
    }
    let body = Rect {
        x: area.x + 1,
        y: area.y + 2,
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(3),
    };
    let now_w = if body.width >= 100 { 30 } else { 0 };
    let top_h = (body.height * 45 / 100).clamp(8, 16);
    let mid_h = 7u16.min(body.height.saturating_sub(top_h));
    let bot_h = body.height.saturating_sub(top_h + mid_h);
    let cpu_r = Rect {
        width: body
            .width
            .saturating_sub(if now_w > 0 { now_w + 1 } else { 0 }),
        height: top_h,
        ..body
    };
    draw_cpu_panel(f, app, h, cpu_r);
    if now_w > 0 {
        draw_now_panel(
            f,
            app,
            h,
            Rect {
                x: cpu_r.right() + 1,
                width: now_w,
                ..cpu_r
            },
            now,
        );
    }
    let half = body.width / 2;
    let mid = Rect {
        y: body.y + top_h,
        height: mid_h,
        ..body
    };
    if mid_h >= 4 {
        draw_cores(f, app, h, Rect { width: half, ..mid });
        draw_memory(
            f,
            app,
            h,
            Rect {
                x: mid.x + half + 1,
                width: body.width - half - 1,
                ..mid
            },
        );
    }
    let bot = Rect {
        y: mid.bottom(),
        height: bot_h,
        ..body
    };
    if bot_h >= 4 {
        let dev_w = if h.gpus().is_empty() && h.mounts.is_empty() {
            0
        } else if body.width < 48 + 1 + 24 {
            body.width
        } else {
            (body.width * 2 / 5).max(48)
        };
        if dev_w < body.width {
            draw_procs(
                f,
                app,
                h,
                Rect {
                    width: body.width - if dev_w > 0 { dev_w + 1 } else { 0 },
                    ..bot
                },
            );
        }
        if dev_w > 0 {
            draw_devices(
                f,
                app,
                h,
                Rect {
                    x: bot.right() - dev_w,
                    width: dev_w,
                    ..bot
                },
            );
        }
    }
    draw_footer(
        f.buffer_mut(),
        app,
        Rect {
            y: area.bottom() - 1,
            height: 1,
            ..area
        },
        now,
    );
    if app.mode == Mode::Help {
        draw_help(f, t, area);
    }
}

fn draw_cpu_panel(f: &mut Frame, app: &App, h: &Host, r: Rect) {
    let t = &app.theme;
    let (samples, label) = WINDOWS[app.window];
    let secs = app.interval.as_secs();
    let block = panel(
        t,
        &format!("CPU · {label}"),
        &format!("{secs} s/sample · {samples} pts"),
    );
    let inner = block.inner(r);
    block.render(r, f.buffer_mut());
    let buf = f.buffer_mut();
    let x = inner.x + 1;
    let tw = inner.width.saturating_sub(2);
    let s = h.split;
    let mut p = Pen {
        buf,
        x,
        y: inner.y,
        end: x + tw,
    };
    p.add(
        &h.cpu_pct
            .map(|v| format!("{v:.1}%"))
            .unwrap_or_else(|| "–".into()),
        t.level(h.gates.cpu.level),
    );
    p.add(
        &format!(
            "   usr {:.1}  sys {:.1}  iow {:.1}",
            s.user, s.system, s.iowait
        ),
        t.dim(),
    );
    put_r(buf, x + tw, inner.y, "┄ 75 warn  ┄ 90 crit", t.faint());
    let chart_h = inner.height.saturating_sub(3);
    let axis_w = 4u16;
    let cols = tw.saturating_sub(axis_w);
    let data = downsample(h.hist.cpu.tail(samples), cols as usize * 2);
    let cr = Rect {
        x: x + axis_w,
        y: inner.y + 1,
        width: cols,
        height: chart_h,
    };
    for (v, lab) in [
        (100.0, "100"),
        (75.0, " 75"),
        (50.0, " 50"),
        (25.0, " 25"),
        (0.0, "  0"),
    ] {
        let row = ((100.0 - v) / 100.0 * chart_h.saturating_sub(1) as f64).round() as u16;
        put(buf, x, cr.y + row, &format!("{lab}┤"), t.faint(), axis_w);
    }
    aurora(buf, app, &data, cr, 100.0, &CPU, false, &[75.0, 90.0]);
    put(
        buf,
        cr.x,
        cr.bottom(),
        &format!("-{}", glyph::ago(samples as u64 * secs)),
        t.faint(),
        8,
    );
    put_r(buf, cr.right(), cr.bottom(), "now", t.faint());
    let peak = h.hist.cpu.max_tail(samples);
    let avg = h.hist.cpu.avg_tail(samples).unwrap_or(0.0);
    let mut p = Pen {
        buf,
        x: cr.x,
        y: cr.bottom() + 1,
        end: x + tw,
    };
    p.add(&format!("peak {label} "), t.dim())
        .add(&format!("{peak:.0}%"), t.text())
        .add(&format!("   avg {label} "), t.dim())
        .add(&format!("{avg:.0}%"), t.text());
    let wins: Vec<String> = WINDOWS
        .iter()
        .enumerate()
        .map(|(i, w)| {
            if i == app.window {
                format!("[{}]", w.1)
            } else {
                w.1.to_string()
            }
        })
        .collect();
    put_r(
        buf,
        x + tw,
        cr.bottom() + 1,
        &format!("z  {}", wins.join(" · ")),
        t.faint(),
    );
}

fn draw_now_panel(f: &mut Frame, app: &App, h: &Host, r: Rect, now: Instant) {
    let t = &app.theme;
    let block = panel(t, "NOW", &format!("{}s", app.interval.as_secs()));
    let inner = block.inner(r);
    block.render(r, f.buffer_mut());
    let buf = f.buffer_mut();
    let x = inner.x + 1;
    let tw = inner.width.saturating_sub(2);
    let cpu = tween(app, &h.hist.cpu, h, now).or(h.cpu_pct);
    big(
        buf,
        x + 1,
        inner.y + 1,
        cpu,
        if live(app, h, now) {
            t.headline(h.gates.cpu.level, false)
        } else {
            t.dim()
        },
        t.dim(),
        tw,
    );
    let s = h.split;
    let mut y = inner.y + 5;
    for (k, v) in [("usr", s.user), ("sys", s.system), ("iowait", s.iowait)] {
        if y >= inner.bottom() {
            return;
        }
        put(buf, x, y, k, t.dim(), tw);
        put_r(buf, x + tw, y, &format!("{v:.1} %"), t.text());
        y += 1;
    }
    y += 1;
    if let Some(fr) = &h.frame {
        if y < inner.bottom() {
            put(buf, x, y, "load", t.dim(), tw);
            put_r(
                buf,
                x + tw,
                y,
                &format!("{:.2} {:.2} {:.2}", fr.load[0], fr.load[1], fr.load[2]),
                t.text(),
            );
        }
        if y + 1 < inner.bottom() {
            put(buf, x, y + 1, "tasks", t.dim(), tw);
            put_r(
                buf,
                x + tw,
                y + 1,
                &fr.tasks.replace('/', " run / "),
                t.text(),
            );
        }
    }
}

fn draw_cores(f: &mut Frame, app: &App, h: &Host, r: Rect) {
    let t = &app.theme;
    let n = h.core_pct.len();
    let hot = h.core_pct.iter().filter(|&&p| p > 90.0).count();
    let title = if n > 0 {
        format!("CORES · {n}")
    } else {
        "CORES".into()
    };
    let block = panel(
        t,
        &title,
        &if hot > 0 {
            format!("hot: {hot} > 90%")
        } else {
            String::new()
        },
    );
    let inner = block.inner(r);
    block.render(r, f.buffer_mut());
    let buf = f.buffer_mut();
    let x = inner.x + 2;
    if n == 0 {
        put(
            buf,
            x,
            inner.y + 1,
            "per-core view arrives with the next frame…",
            t.faint(),
            inner.width.saturating_sub(3),
        );
        return;
    }
    let groups = ((inner.width.saturating_sub(12)) / 9).max(1) as usize;
    let per_row = groups * 8;
    for (row, chunk) in h.core_pct.chunks(per_row).enumerate() {
        let y = inner.y + 1 + row as u16;
        if y >= inner.bottom() {
            break;
        }
        let mut cx = x;
        for (i, &p) in chunk.iter().enumerate() {
            if i > 0 && i % 8 == 0 {
                cx += 1;
            }
            buf.set_string(
                cx,
                y,
                glyph::block_for(p, 100.0).to_string(),
                ramp_fg(t, CPU.ramp(p), false),
            );
            cx += 1;
        }
        let lo = row * per_row;
        put(
            buf,
            cx + 3,
            y,
            &format!("{:02}-{:02}", lo, lo + chunk.len() - 1),
            t.faint(),
            7,
        );
    }
}

fn draw_memory(f: &mut Frame, app: &App, h: &Host, r: Rect) {
    let t = &app.theme;
    let block = panel(t, "MEMORY", "/proc/meminfo");
    let inner = block.inner(r);
    block.render(r, f.buffer_mut());
    let buf = f.buffer_mut();
    let Some(fr) = &h.frame else { return };
    let x = inner.x + 1;
    let tw = inner.width.saturating_sub(2);
    let total = fr.mem_total_kb.max(1);
    let used = total.saturating_sub(fr.mem_avail_kb);
    let cache = (fr.cached_kb + fr.buffers_kb).min(total - used);
    let free = total - used - cache;
    let pct = 100.0 * used as f64 / total as f64;
    let mut p = Pen {
        buf,
        x,
        y: inner.y,
        end: x + tw,
    };
    p.add("used ", t.dim())
        .add(
            &format!("{} / {} GiB", glyph::gib(used), glyph::gib(total)),
            t.text(),
        )
        .add(&format!("  ·  {pct:.0}%"), t.level(h.gates.mem.level));
    put_r(
        buf,
        x + tw,
        inner.y,
        &format!("avail {} GiB", glyph::gib(fr.mem_avail_kb)),
        t.dim(),
    );
    let bw = tw.saturating_sub(2);
    let cu = (used * bw as u64 / total) as u16;
    let cc = (cache * bw as u64 / total) as u16;
    let used_st = ramp_fg(t, MEM.ramp(pct), false);
    buf.set_string(x, inner.y + 1, "▕", t.faint());
    put(
        buf,
        x + 1,
        inner.y + 1,
        &"█".repeat(cu as usize),
        used_st,
        bw,
    );
    put(
        buf,
        x + 1 + cu,
        inner.y + 1,
        &"▓".repeat(cc as usize),
        t.dim(),
        bw,
    );
    put(
        buf,
        x + 1 + cu + cc,
        inner.y + 1,
        &"░".repeat(bw.saturating_sub(cu + cc) as usize),
        t.faint(),
        bw,
    );
    buf.set_string(x + 1 + bw, inner.y + 1, "▏", t.faint());
    let swap_used = fr.swap_total_kb.saturating_sub(fr.swap_free_kb);
    let mut p = Pen {
        buf,
        x,
        y: inner.y + 2,
        end: x + tw,
    };
    p.add("█", used_st)
        .add(&format!(" used {}  ", glyph::gib(used)), t.dim());
    p.add("▓", t.dim())
        .add(&format!(" cache {}  ", glyph::gib(cache)), t.dim());
    p.add("░", t.faint())
        .add(&format!(" free {}  ", glyph::gib(free)), t.dim());
    if fr.swap_total_kb > 0 {
        p.add(
            &format!(
                "swap {}/{}G",
                glyph::gib(swap_used),
                glyph::gib(fr.swap_total_kb)
            ),
            t.dim(),
        );
    } else {
        p.add("no swap", t.faint());
    }
    if inner.height > 4 {
        put(
            buf,
            x,
            inner.y + 4,
            &format!(
                "MemTotal {} kB · MemAvailable {} kB",
                fr.mem_total_kb, fr.mem_avail_kb
            ),
            t.faint(),
            tw,
        );
    }
}

fn draw_procs(f: &mut Frame, app: &App, h: &Host, r: Rect) {
    let t = &app.theme;
    let block = panel(t, "TOP PROCESSES · by cpu", "read-only");
    let inner = block.inner(r);
    block.render(r, f.buffer_mut());
    let buf = f.buffer_mut();
    let x = inner.x + 1;
    let tw = inner.width.saturating_sub(2);
    if h.procs.is_empty() {
        put(
            buf,
            x,
            inner.y,
            "loading — ps runs only while this view is open…",
            t.faint(),
            tw,
        );
        return;
    }
    put(
        buf,
        x,
        inner.y,
        &format!(
            "{:>8}  {:>6}  {:<8}  {:>5}  command",
            "pid", "cpu%", "share", "mem%"
        ),
        t.dim(),
        tw,
    );
    let ncpu = h.frame.as_ref().map(|f| f.ncpu.max(1)).unwrap_or(1) as f64;
    let rows = inner.height.saturating_sub(2) as usize;
    for (i, pr) in h.procs.iter().take(rows).enumerate() {
        let y = inner.y + 1 + i as u16;
        let share = (pr.cpu as f64 / (ncpu * 100.0)).clamp(0.0, 1.0);
        let mut p = Pen {
            buf,
            x,
            y,
            end: x + tw,
        };
        p.add(&format!("{:>8}  ", pr.pid), t.faint())
            .add(&format!("{:>6.1}  ", pr.cpu), t.value());
        let gx = p.x;
        p.buf.set_string(gx, y, "▕", t.faint());
        for (k, (ch, _)) in glyph::eighths((share * 8.0).min(1.0), 6)
            .into_iter()
            .enumerate()
        {
            p.buf
                .set_string(gx + 1 + k as u16, y, ch.to_string(), t.accent());
        }
        p.buf.set_string(gx + 7, y, "▏", t.faint());
        p.x = gx + 10;
        p.add(&format!("{:>5.1}  ", pr.mem), t.dim())
            .add(&pr.comm, t.text());
    }
    put(
        buf,
        x,
        inner.bottom().saturating_sub(1),
        "cpu% = ps lifetime average · no kill · no signals",
        t.faint(),
        tw,
    );
}

fn draw_devices(f: &mut Frame, app: &App, h: &Host, r: Rect) {
    let t = &app.theme;
    let gpus = h.gpus();
    let title = if gpus.is_empty() {
        "DISKS".to_string()
    } else {
        format!("GPU · {}×", gpus.len())
    };
    let block = panel(t, &title, "");
    let inner = block.inner(r);
    block.render(r, f.buffer_mut());
    let buf = f.buffer_mut();
    let x = inner.x + 1;
    let tw = inner.width.saturating_sub(2);
    let mut y = inner.y;
    if !gpus.is_empty() {
        let gw: u16 = if tw >= 70 { 10 } else { 4 };
        put(
            buf,
            x,
            y,
            &format!(
                "#  util{}vram      temp pwr/limit",
                " ".repeat(gw as usize + 6)
            ),
            t.dim(),
            tw,
        );
        y += 1;
        for g in gpus {
            if y + 1 >= inner.bottom() {
                break;
            }
            let mut p = Pen {
                buf,
                x,
                y,
                end: x + tw,
            };
            p.add(&format!("{:<2} ", g.index), t.dim());
            let gx = p.x;
            gauge8(p.buf, app, gx, y, gw, g.util as f64, &NEUTRAL, false);
            p.x = gx + gw + 2;
            p.add(&format!("{:>4.0}%", g.util), t.value());
            let vr = if g.mem_total_mib > 0.0 {
                g.mem_used_mib / g.mem_total_mib
            } else {
                0.0
            };
            p.add(
                &format!(
                    "  {:>5.1}/{:<3.0}G",
                    g.mem_used_mib / 1024.0,
                    g.mem_total_mib / 1024.0
                ),
                if vr >= 0.9 {
                    t.level(Level::Warn)
                } else {
                    t.text()
                },
            );
            let tl = GPU_TEMP.level(g.temp_c.unwrap_or(0.0) as f64);
            p.add(
                &g.temp_c
                    .map(|c| format!("  {c:>3.0}°"))
                    .unwrap_or_else(|| "     –".into()),
                if tl > Level::Ok { t.level(tl) } else { t.dim() },
            );
            let pwr = match (g.power_w, g.power_limit_w) {
                (Some(w), Some(l)) => format!(" {w:>3.0}/{l:.0}W"),
                (Some(w), None) => format!("  {w:>3.0}W"),
                _ => String::new(),
            };
            p.add(&pwr, t.faint());
            for tag in g.throttle_tags() {
                p.add(
                    &format!(" ▲{tag}"),
                    if tag == "pwr" {
                        t.dim()
                    } else {
                        t.level(Level::Crit)
                    },
                );
            }
            if let (Some(c), Some(m)) = (g.sm_mhz, g.sm_max_mhz) {
                p.add(&format!("  {c:>4}/{m}MHz"), t.faint());
            }
            if let Some(mu) = g.mem_util {
                p.add(&format!("  bw {mu:>3.0}%"), t.faint());
            }
            y += 1;
        }
        if !h.jobs.is_empty() && y + 1 < inner.bottom() {
            put(buf, x, y, "jobs", t.dim(), tw);
            y += 1;
            for j in &h.jobs {
                if y + 1 >= inner.bottom() {
                    break;
                }
                let right = format!("{:.1}G", j.vram_mib / 1024.0);
                let mut p = Pen {
                    buf,
                    x,
                    y,
                    end: (x + tw).saturating_sub(w(&right) + 1),
                };
                p.add(&format!("{:<6} ", j.gpu_label()), t.text())
                    .add(&format!("{:<8} ", j.user), t.dim())
                    .add(&j.cmd, t.value());
                put_r(buf, x + tw, y, &right, t.text());
                y += 1;
            }
        }
        if let (Some(pc), Some((size, _))) = (h.shm_pct(), h.shm_kb)
            && y + 1 < inner.bottom()
        {
            let mut p = Pen {
                buf,
                x,
                y,
                end: x + tw,
            };
            p.add("/dev/shm ", t.dim())
                .add(&format!("{pc:.0}%"), t.level(SHM.level(pc)))
                .add(&format!(" of {}", glyph::size(size)), t.faint());
            if let Some(n) = h.oom_kills {
                p.add("   oom kills ", t.dim()).add(
                    &if h.oom_new() > 0 {
                        format!("{n} (+{})", h.oom_new())
                    } else {
                        n.to_string()
                    },
                    if h.oom_new() > 0 {
                        t.level(Level::Crit)
                    } else {
                        t.text()
                    },
                );
            }
            y += 1;
        }
        y += 1;
    }
    if !h.mounts.is_empty() && y + 1 < inner.bottom() {
        if !gpus.is_empty() {
            put(buf, x, y, "disks", t.dim(), tw);
            y += 1;
        }
        let pw = h
            .mounts
            .iter()
            .map(|m| w(&m.path))
            .max()
            .unwrap_or(1)
            .min(14);
        for m in &h.mounts {
            if y + 1 >= inner.bottom() {
                break;
            }
            let pc = if m.size_kb > 0 {
                100.0 * m.used_kb as f64 / m.size_kb as f64
            } else {
                0.0
            };
            let path: String = m.path.chars().take(pw as usize).collect();
            put(buf, x, y, &path, t.dim(), pw);
            gauge8(
                buf,
                app,
                x + pw + 1,
                y,
                tw.saturating_sub(pw + 15).min(18),
                pc,
                &DISK,
                false,
            );
            put_r(
                buf,
                x + tw,
                y,
                &format!("{pc:>3.0}%  {:>5}", glyph::size(m.size_kb)),
                t.text(),
            );
            y += 1;
        }
    }
    if !gpus.is_empty() && inner.height > 2 {
        put(
            buf,
            x,
            inner.bottom() - 1,
            "nvidia-smi -lms 2000 coproc · apps every 30s",
            t.faint(),
            tw,
        );
    }
}

fn draw_help(f: &mut Frame, t: &Theme, area: Rect) {
    let rows = [
        ("←↑↓→  hjkl", "move between hosts"),
        (
            "⏎  space",
            "zoom: cpu history, cores, memory, gpu, processes",
        ),
        ("tab  ←→", "next / previous host while zoomed"),
        ("z", "chart window 2m · 5m · 15m (zoom)"),
        ("esc  q", "leave zoom · q on the overview quits"),
        ("o", "open a new shell session on the host"),
        ("s", "sort: alerts · name · cpu · mem · load/c"),
        ("v", "density: auto · full · compact · list"),
        ("H", "pulse: cpu · mem · load/core first"),
        ("/", "filter hosts by name"),
        ("p", "pause — remote probes exit, hosts go idle"),
        ("a", "acknowledge alerts (hide banner)"),
        ("t  m", "theme color/mono · motion on/off"),
    ];
    let w = 68u16.min(area.width.saturating_sub(4));
    let h = (rows.len() as u16 + 4).min(area.height.saturating_sub(2));
    let rect = Rect {
        x: area.x + (area.width.saturating_sub(w)) / 2,
        y: area.y + (area.height.saturating_sub(h)) / 2,
        width: w,
        height: h,
    };
    f.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(t.accent())
        .title(Line::from(vec![
            Span::styled("─ ", t.accent()),
            Span::styled("keys ", t.value()),
        ]))
        .title_bottom(Line::from(Span::styled(" any key closes ", t.faint())).right_aligned());
    let inner = block.inner(rect);
    block.render(rect, f.buffer_mut());
    let buf = f.buffer_mut();
    for (i, (k, d)) in rows.iter().enumerate() {
        let y = inner.y + 1 + i as u16;
        if y >= inner.bottom() {
            break;
        }
        put(buf, inner.x + 2, y, k, t.key(), 14);
        put(
            buf,
            inner.x + 16,
            y,
            d,
            t.dim(),
            inner.width.saturating_sub(17),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chart_uses_bold_rounded_strokes_without_fill() {
        let mut app = App::new(2);
        app.theme = Theme::with_depth(super::super::theme::Depth::True);
        let mut history = Ring::default();
        history.push(100.0);
        history.push(50.0);
        let area = Rect::new(0, 0, 12, 10);
        let mut buf = Buffer::empty(area);
        card_chart(&mut buf, &app, &history, None, area, false);
        assert_eq!(buf[(0, 0)].symbol(), "─");
        assert_eq!(buf[(0, 0)].fg, app.theme.trace(100.0));
        assert_eq!(buf[(11, 5)].symbol(), "─");
        for cell in buf.content() {
            assert_eq!(cell.bg, ratatui::style::Color::Reset);
            assert!(" ─│╭╮╰╯".contains(cell.symbol()));
            if cell.symbol() != " " {
                assert!(cell.modifier.contains(Modifier::BOLD));
            }
        }
    }

    #[test]
    fn chart_caps_and_summary_use_the_visible_readings() {
        let mut app = App::new(2);
        app.theme = Theme::with_depth(super::super::theme::Depth::True);
        let mut history = Ring::default();
        for value in [0.0, 50.0, 100.0] {
            history.push(value);
        }
        let area = Rect::new(1, 2, 24, 7);
        let mut buf = Buffer::empty(area);
        card_chart(&mut buf, &app, &history, None, area, false);
        assert_eq!(buf[(1, 7)].symbol(), "─");
        assert_eq!(buf[(24, 2)].symbol(), "─");
        assert_ne!(buf[(1, 7)].fg, buf[(24, 2)].fg);
        let footer: String = (1..25).map(|x| buf[(x, 8)].symbol()).collect();
        assert!(footer.starts_with("4s") && footer.ends_with("avg  50%  max 100%"));
    }

    #[test]
    fn percent_and_units_stay_put_across_digit_changes() {
        for width in [11, 12, 13, 16, 28] {
            let pct = width.min(13) - 1;
            for n in [0, 9, 10, 32, 99, 100] {
                let mut buf = Buffer::empty(Rect::new(0, 0, width + 1, 3));
                big(
                    &mut buf,
                    0,
                    0,
                    Some(n as f64),
                    Style::default(),
                    Style::default(),
                    width,
                );
                assert_eq!(buf[(pct, 2)].symbol(), "%");
                for (y, row) in glyph::digits(n % 10).iter().enumerate() {
                    let units: String = (pct - 4..pct - 1)
                        .map(|x| buf[(x, y as u16)].symbol())
                        .collect();
                    assert_eq!(&units, row);
                    assert_eq!(buf[(width, y as u16)].symbol(), " ");
                }
            }
        }
    }

    #[test]
    fn gpu_chart_shows_both_series_even_when_they_coincide() {
        let app = App::new(2);
        let mut util = Ring::default();
        let mut mem = Ring::default();
        for _ in 0..2 {
            util.push(0.0);
            mem.push(50.0);
        }
        let area = Rect::new(0, 0, 20, 5);
        let mut buf = Buffer::empty(area);
        card_chart(&mut buf, &app, &util, Some(&mem), area, false);
        assert_eq!(buf[(10, 2)].symbol(), "╌");
        assert_eq!(buf[(10, 4)].symbol(), "─");
        let mut buf = Buffer::empty(area);
        card_chart(&mut buf, &app, &mem, Some(&mem), area, true);
        assert_eq!(buf[(10, 2)].symbol(), "─");
        assert_eq!(buf[(11, 2)].symbol(), "╌");
        let tiny = Rect::new(0, 0, 20, 1);
        let mut buf = Buffer::empty(tiny);
        card_chart(&mut buf, &app, &util, Some(&mem), tiny, false);
        assert_eq!(buf[(9, 0)].symbol(), "▁");
        assert_eq!(buf[(19, 0)].symbol(), "▄");
    }

    #[test]
    fn gpu_history_tracks_capacity_and_resets_missing_readings() {
        let mut h = Host::new("gpu");
        for (n, readings) in [
            (1, "G 0,10,50,100 0\nG 1,30,30,300 0"),
            (2, "G 0,30,10,0 0"),
        ] {
            h.apply(
                crate::frame::parse(&format!("N {n} \nC 1 0 1 8\n{readings}\nEND {n}")).unwrap(),
                Instant::now(),
            );
            if n == 1 {
                assert_eq!(h.hist.vram.last(), Some(20.0));
                assert_eq!(h.hist.by_gpu[&0].vram.last(), Some(50.0));
                assert_eq!(h.hist.by_gpu[&1].vram.last(), Some(10.0));
            }
        }
        assert_eq!(h.hist.vram.last(), None);
        assert_eq!(h.hist.by_gpu[&0].vram.last(), None);
        assert_eq!(h.hist.by_gpu[&0].util.len(), 2);
        assert!(!h.hist.by_gpu.contains_key(&1));
    }

    #[test]
    fn multi_gpu_cards_keep_device_histories_and_fit_two_columns() {
        let app = App::new(2);
        let mut h = Host::new("s15");
        for n in [2, 4] {
            let mut body = format!("N {n} \nC 1 0 1 8\n");
            for id in 0..n {
                body.push_str(&format!("G {id},{},100,100 0\n", 100 - id));
            }
            h.apply(
                crate::frame::parse(&format!("{body}END {n}")).unwrap(),
                Instant::now(),
            );
            assert_eq!(h.hist.by_gpu[&1].util.last(), Some(99.0));
            for width in [34, 45, 46, 47, 48, 49, 55, 56, 57, 80] {
                for height in [6, 10, 11, 12, 15] {
                    let area = Rect::new(1, 2, width, height);
                    let mut buf = Buffer::empty(area);
                    assert!(gpu_grid(&mut buf, &app, &h, area, false));
                    let text: String = buf.content.iter().map(|c| c.symbol()).collect();
                    for id in 0..n {
                        let prefix = if width < 44 { "G" } else { "GPU " };
                        assert!(text.contains(&format!("{prefix}{id}")), "{text}");
                        if width >= 47 && height >= 5 * (n / 2) {
                            let y = area.y + (id / 2) * height / (n / 2);
                            let mid = area.x + width / 2;
                            let (x, end) = if id % 2 == 0 {
                                (area.x, mid - 1)
                            } else {
                                (mid + 2, area.right())
                            };
                            let digits: String =
                                (x..end).map(|col| buf[(col, y + 3)].symbol()).collect();
                            assert_eq!(digits.matches('%').count(), 2);
                            assert!(digits.contains('▀'));
                            assert_eq!(buf[(mid, y + 3)].symbol(), "│");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn overview_gives_graphs_room_and_keeps_all_four_pulse_groups() {
        let mut app = App::new(2);
        for name in ["s2", "s3", "s6", "s15"] {
            let mut h = Host::new(name);
            h.apply(
                crate::frame::parse("N 1 \nC 1 0 1 8\nG 0,45,80,100 0\nEND 1").unwrap(),
                Instant::now(),
            );
            app.hosts.push(h);
        }
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(218, 45)).unwrap();
        let frame = terminal.draw(|f| draw(f, &app, Instant::now())).unwrap();
        let lines: Vec<String> = frame
            .buffer
            .content
            .chunks(218)
            .map(|row| row.iter().map(|c| c.symbol()).collect())
            .collect();
        let start = lines.iter().position(|s| s.contains("PULSE")).unwrap();
        assert!(start >= 21);
        for (i, name) in ["cpu", "gpu", "mem", "load/core"].iter().enumerate() {
            let line = start + 1 + 5 * i;
            assert!(lines[line].contains(name), "{}", lines[line]);
            assert!(lines[line + 3].contains("s15"));
        }
    }

    #[test]
    fn overview_uses_the_right_edge_at_different_sizes() {
        let mut app = App::new(2);
        app.hosts = ["s15", "s2", "s6"].map(Host::new).into();
        for (width, height) in [(80, 24), (120, 35), (175, 48), (240, 60)] {
            let backend = ratatui::backend::TestBackend::new(width, height);
            let mut terminal = ratatui::Terminal::new(backend).unwrap();
            let frame = terminal.draw(|f| draw(f, &app, Instant::now())).unwrap();
            assert_eq!(frame.buffer[(width - 2, 2)].symbol(), "╮");
        }
    }

    #[test]
    fn cards_fill_each_row_with_even_widths() {
        for width in [80, 120, 175, 240] {
            for count in 1..=5 {
                let mut end = 0;
                for col in 0..count {
                    let (x, w) = card_column(width, 2, count, col);
                    assert_eq!(x, if col == 0 { 0 } else { end + 2 });
                    assert!(w.abs_diff(card_column(width, 2, count, 0).1) <= 1);
                    end = x + w;
                }
                assert_eq!(end, width);
            }
        }
    }
}
