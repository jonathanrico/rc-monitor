//! Individual panels, shared by the wide and compact layouts.

use chrono::{DateTime, Utc};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Clear;
use ratatui::Frame;

use super::theme::*;
use super::widgets::*;
use super::{framed, now, panel, Hits};
use crate::app::{App, Hit};
use crate::fmt;
use crate::model::*;

// ──────────────────────────── system ────────────────────────────

pub fn cpu(f: &mut Frame, area: Rect, app: &App) {
    let s = &app.sys;
    let inner = framed(f, area, panel(cpu_title(app), cpu_right(app)));
    let buf = f.buffer_mut();
    if inner.width < 10 || inner.height < 2 {
        return;
    }
    let n = s.cpu_cores.len() as u16;
    let entry_w = 15u16;
    let cols = if n == 0 { 0 } else { n.div_ceil(inner.height) };
    let cores_w = if inner.width >= 40 + cols * entry_w { cols * entry_w } else { 0 };
    let g = Rect::new(inner.x, inner.y, inner.width - cores_w, inner.height);
    graph(buf, g, &app.cpu_hist.last(g.width as usize * 2), app.braille, heat);
    put(buf, g.x, g.y, 8, &format!("{:>5.1}%", s.cpu_total), bold(percent_color(s.cpu_total as f64)));
    if cores_w > 0 {
        cores(buf, Rect::new(inner.x + g.width, inner.y, cores_w, inner.height), &s.cpu_cores, entry_w);
    }
}

/// CPU for the compact System page: graph above, cores in two columns.
pub fn cpu_stacked(f: &mut Frame, area: Rect, app: &App) {
    let s = &app.sys;
    let inner = framed(f, area, panel(cpu_title(app), cpu_right(app)));
    let buf = f.buffer_mut();
    if inner.height < 2 {
        return;
    }
    let gh = 4.min(inner.height);
    let g = Rect::new(inner.x, inner.y, inner.width, gh);
    graph(buf, g, &app.cpu_hist.last(g.width as usize * 2), app.braille, heat);
    put(buf, g.x, g.y, 8, &format!("{:>5.1}%", s.cpu_total), bold(percent_color(s.cpu_total as f64)));
    let rest = Rect::new(inner.x, inner.y + gh, inner.width, inner.height - gh);
    if rest.height > 0 {
        let w = rest.width / 2;
        cores(buf, rest, &s.cpu_cores, w.max(12));
    }
}

fn cpu_title(app: &App) -> Vec<Span<'static>> {
    vec![
        Span::styled("cpu", bold(ACCENT)),
        Span::styled(format!(" {}", fmt::truncate(&app.sys.cpu_brand, 32)), dim()),
    ]
}

fn cpu_right(app: &App) -> Option<Line<'static>> {
    let s = &app.sys;
    let mut v = Vec::new();
    if s.cpu_freq_mhz > 0 {
        v.push(Span::styled(format!("{:.1}GHz", s.cpu_freq_mhz as f64 / 1000.0), muted()));
    }
    if let Some(t) = s.cpu_temp {
        let c = if t >= 85.0 { BAD } else if t >= 70.0 { WARN } else { MUTED };
        v.push(Span::styled(format!(" {t:.0}°C"), Style::new().fg(c)));
    }
    (!v.is_empty()).then(|| Line::from(v))
}

fn cores(buf: &mut Buffer, r: Rect, cores: &[f32], entry_w: u16) {
    if r.height == 0 {
        return;
    }
    for (i, &c) in cores.iter().enumerate() {
        let col = i as u16 / r.height;
        let row = i as u16 % r.height;
        let x = r.x + col * entry_w;
        if x + entry_w > r.right() + 1 {
            break;
        }
        let y = r.y + row;
        put(buf, x, y, 3, &format!("{i:>2}"), dim());
        let mw = entry_w.saturating_sub(9);
        meter(buf, x + 3, y, mw, c as f64 / 100.0, None);
        put(buf, x + 3 + mw, y, 5, &format!("{:>4.0}%", c), Style::new().fg(percent_color(c as f64)));
    }
}

pub fn memory(f: &mut Frame, area: Rect, app: &App) {
    let s = &app.sys;
    let inner = framed(f, area, panel(vec![Span::styled("mem · net · disk", bold(ACCENT))], None));
    let buf = f.buffer_mut();
    if inner.width < 16 || inner.height == 0 {
        return;
    }
    let (x, w) = (inner.x, inner.width);
    let mut y = inner.y;
    let lw = 5u16;
    let vw = 13u16;
    let mw = w.saturating_sub(lw + vw + 1);
    let row = |buf: &mut Buffer, y: u16, label: &str, used: u64, total: u64| {
        put(buf, x, y, lw, label, muted());
        let r = if total > 0 { used as f64 / total as f64 } else { 0.0 };
        meter(buf, x + lw, y, mw, r, None);
        put_right(buf, x + lw + mw, y, vw + 1, &format!("{}/{}", fmt::bytes(used), fmt::bytes(total)), text());
    };
    row(buf, y, "mem", s.mem_used, s.mem_total);
    y += 1;
    if y < inner.bottom() && s.swap_total > 0 {
        row(buf, y, "swap", s.swap_used, s.swap_total);
        y += 1;
    }
    if y < inner.bottom() {
        let l = Line::from(vec![
            Span::styled("net  ", muted()),
            Span::styled("↓ ", bold(NET_RX)),
            Span::styled(format!("{:<10}", fmt::rate(s.net_rx_bps)), text()),
            Span::styled("↑ ", bold(NET_TX)),
            Span::styled(fmt::rate(s.net_tx_bps), text()),
        ]);
        put_line(buf, x, y, w, &l);
        y += 1;
    }
    // Net graph: rx growing up, scaled to the recent peak.
    let disks_needed = 1 + s.disks.len().min(2) as u16;
    let room = inner.bottom().saturating_sub(y).saturating_sub(disks_needed);
    if room >= 2 {
        let gh = room.min(3);
        let gw = w;
        let rx = app.rx_hist.last(gw as usize * 2);
        let tx = app.tx_hist.last(gw as usize * 2);
        let peak = rx.iter().chain(tx.iter()).cloned().fold(16.0 * 1024.0, f64::max);
        let half = Rect::new(x, y, gw / 2, gh);
        let half2 = Rect::new(x + gw / 2, y, gw - gw / 2, gh);
        let rxn: Vec<f64> = rx.iter().map(|v| v / peak).collect();
        let txn: Vec<f64> = tx.iter().map(|v| v / peak).collect();
        graph(buf, half, &rxn, app.braille, |f| fade(NET_RX, f));
        graph(buf, half2, &txn, app.braille, |f| fade(NET_TX, f));
        y += gh;
    }
    if y < inner.bottom() {
        let l = Line::from(vec![
            Span::styled("disk ", muted()),
            Span::styled("r ", dim()),
            Span::styled(format!("{:<10}", fmt::rate(s.disk_read_bps)), text()),
            Span::styled("w ", dim()),
            Span::styled(fmt::rate(s.disk_write_bps), text()),
        ]);
        put_line(buf, x, y, w, &l);
        y += 1;
    }
    for d in &s.disks {
        if y >= inner.bottom() {
            break;
        }
        let label = fmt::truncate_left(&d.mount, lw as usize - 1);
        row(buf, y, &label, d.used, d.total);
        y += 1;
    }
}

/// Per-process CPU is shown top/htop style (100% = one core, so a busy tree
/// can read 400%+), but colored by its share of the whole machine.
fn proc_cpu_color(cpu: f32, app: &App) -> Color {
    let cores = app.sys.cpu_cores.len().max(1) as f64;
    percent_color(cpu as f64 / cores)
}

pub fn procs(f: &mut Frame, area: Rect, app: &App) {
    let inner = framed(f, area, panel(vec![Span::styled("top", bold(ACCENT))], Some(Line::styled("cpu  mem", dim()))));
    let buf = f.buffer_mut();
    for (i, p) in app.sys.top.iter().enumerate() {
        let y = inner.y + i as u16;
        if y >= inner.bottom() {
            break;
        }
        let nw = inner.width.saturating_sub(13);
        put(buf, inner.x, y, nw, &fmt::truncate(&p.name, nw as usize), text());
        put_right(buf, inner.x + nw, y, 6, &format!("{:.0}%", p.cpu), Style::new().fg(proc_cpu_color(p.cpu, app)));
        put_right(buf, inner.x + nw + 6, y, 7, &fmt::bytes(p.mem), muted());
    }
}

// ──────────────────────────── limits ────────────────────────────

fn limit_row(buf: &mut Buffer, x: u16, y: u16, w: u16, l: &LimitBar, label_w: u16, t: DateTime<Utc>) {
    let reset = fmt::until(l.resets_at, t);
    let reset_w = if w >= 34 && !reset.is_empty() { 8 } else { 0 };
    let pct_w = 5;
    let mw = w.saturating_sub(label_w + pct_w + reset_w + 2);
    // The server flags limits that are close to or at their cap.
    let label_style = match l.severity.as_str() {
        "" | "normal" => muted(),
        "critical" | "exceeded" | "blocked" => bold(BAD),
        _ => bold(WARN),
    };
    put(buf, x, y, label_w, &fmt::truncate(&l.label, label_w as usize), label_style);
    meter(buf, x + label_w + 1, y, mw, l.percent / 100.0, l.elapsed_ratio(t));
    put_right(buf, x + label_w + 1 + mw, y, pct_w, &format!("{:.0}%", l.percent), bold(percent_color(l.percent)));
    if reset_w > 0 {
        put_right(buf, x + w - reset_w, y, reset_w, &format!("↻{reset}"), dim());
    }
}

fn label_width(limits: &[LimitBar]) -> u16 {
    limits.iter().map(|l| l.label.chars().count()).max().unwrap_or(6).clamp(6, 13) as u16
}

/// Lines describing limit resets (`/limit-reset`), if the server reports them.
fn reset_lines(info: &ResetInfo, t: DateTime<Utc>, compact: bool) -> Vec<Line<'static>> {
    match info {
        ResetInfo::Unknown => vec![],
        ResetInfo::NotReported(why) => vec![Line::from(vec![
            Span::styled("↺ resets ", muted()),
            Span::styled(
                if compact {
                    format!("not reported here ({why})")
                } else {
                    format!("not reported here ({why}) · /limit-reset in Claude Code")
                },
                dim(),
            ),
        ])],
        ResetInfo::Available { grants, cooldown_until, weekly_resets_at, at_limit, exhausted } => {
            let mut v = Vec::new();
            let mut l1 = vec![Span::styled("↺ resets ", muted())];
            if grants.is_empty() {
                l1.push(Span::styled("none available", text()));
                if let Some(w) = weekly_resets_at {
                    l1.push(Span::styled(format!(" · next in {}", fmt::until(Some(*w), t)), dim()));
                }
            } else {
                let n = grants.len();
                l1.push(Span::styled(format!("{n} available"), bold(OK)));
                let first = grants.iter().filter_map(|g| g.expires_at).min();
                if let Some(e) = first {
                    l1.push(Span::styled(format!(" · use within {}", fmt::until(Some(e), t)), muted()));
                }
                if !compact {
                    l1.push(Span::styled(" · /limit-reset", dim()));
                }
            }
            v.push(Line::from(l1));
            let mut l2 = Vec::new();
            if !grants.is_empty() {
                let mut kinds: Vec<(String, usize)> = Vec::new();
                for g in grants {
                    match kinds.iter_mut().find(|(k, _)| *k == g.kind) {
                        Some(e) => e.1 += 1,
                        None => kinds.push((g.kind.clone(), 1)),
                    }
                }
                // Server names ("five_hour") → the labels used on the meters.
                for (k, _) in kinds.iter_mut() {
                    *k = match k.as_str() {
                        "five_hour" | "session" => "5-hour reset".into(),
                        "seven_day" | "weekly" | "weekly_all" => "weekly reset".into(),
                        other => other.replace('_', " "),
                    }
                }
                let s = kinds.iter().map(|(k, n)| if *n > 1 { format!("{k} ×{n}") } else { k.clone() }).collect::<Vec<_>>().join(", ");
                l2.push(Span::styled(format!("  {s}"), dim()));
            }
            if let Some(c) = cooldown_until.filter(|c| *c > t) {
                l2.push(Span::styled(format!("  cooldown {}", fmt::until(Some(c), t)), Style::new().fg(WARN)));
            }
            if *at_limit {
                l2.push(Span::styled("  at limit", bold(BAD)));
            }
            if !exhausted.is_empty() {
                l2.push(Span::styled(format!("  used: {}", exhausted.join(", ").replace('_', " ")), dim()));
            }
            if !l2.is_empty() {
                v.push(Line::from(l2));
            }
            v
        }
    }
}

fn claude_body_lines(app: &App, compact: bool) -> usize {
    let u = &app.claude;
    let bars = u.limits.len().max(1);
    bars + reset_lines(&u.resets, now(), compact).len() + usize::from(u.extra.is_some())
}

pub fn claude_limits_height(app: &App, compact: bool) -> u16 {
    claude_body_lines(app, compact) as u16 + 2
}

fn codex_body_lines(app: &App) -> usize {
    if app.codex.found { app.codex.limits.len() + 1 } else { 2 }
}

pub fn limits_height(app: &App) -> u16 {
    claude_limits_height(app, false).max(codex_body_lines(app) as u16 + 2)
}

pub fn claude_limits(f: &mut Frame, area: Rect, app: &App, compact: bool) {
    let u = &app.claude;
    let t = now();
    let mut title = vec![Span::styled("✳ claude", bold(CLAUDE))];
    if let Some(p) = &u.plan {
        title.push(Span::styled(format!(" · {p}"), text()));
    }
    let right = match &u.status {
        FetchStatus::Ok => u.fetched_at.map(|t0| Line::styled(format!("updated {}", fmt::ago_phrase(Some(t0), t)), dim())),
        FetchStatus::Loading => Some(Line::styled("loading…", dim())),
        FetchStatus::Disabled => Some(Line::styled("disabled", dim())),
        FetchStatus::NoCredentials => Some(Line::styled("not signed in", Style::new().fg(WARN))),
        FetchStatus::Expired => Some(Line::styled("token expired · open claude", Style::new().fg(WARN))),
        FetchStatus::Error(e) => Some(Line::styled(fmt::truncate(e, 40), Style::new().fg(BAD))),
    };
    let inner = framed(f, area, panel(title, right));
    let buf = f.buffer_mut();
    let mut y = inner.y;
    if u.limits.is_empty() {
        let msg = match &u.status {
            FetchStatus::NoCredentials => "Sign in to Claude Code to see plan limits",
            FetchStatus::Disabled => "Plan usage fetching is off (--no-usage)",
            _ => "Waiting for plan usage…",
        };
        put(buf, inner.x, y, inner.width, msg, dim());
        y += 1;
    }
    let lw = label_width(&u.limits);
    for l in &u.limits {
        if y >= inner.bottom() {
            return;
        }
        limit_row(buf, inner.x, y, inner.width, l, lw, t);
        y += 1;
    }
    for line in reset_lines(&u.resets, t, compact) {
        if y >= inner.bottom() {
            return;
        }
        put_line(buf, inner.x, y, inner.width, &line);
        y += 1;
    }
    if let Some(e) = &u.extra {
        if y < inner.bottom() {
            put(buf, inner.x, y, inner.width, &format!("$ {e}"), muted());
        }
    }
}

pub fn codex_limits(f: &mut Frame, area: Rect, app: &App, compact: bool) {
    let c = &app.codex;
    let t = now();
    let mut title = vec![Span::styled("◎ codex", bold(CODEX))];
    if let Some(p) = &c.plan {
        title.push(Span::styled(format!(" · {p}"), text()));
    }
    let right = c.as_of.map(|a| Line::styled(format!("as of {}", fmt::ago_phrase(Some(a), t)), dim()));
    let inner = framed(f, area, panel(title, right));
    let buf = f.buffer_mut();
    let mut y = inner.y;
    if !c.found {
        put(buf, inner.x, y, inner.width, "No Codex rate-limit data yet.", dim());
        if y + 1 < inner.bottom() {
            let hint = if compact { "Appears after your next Codex turn." } else { "It appears after your next Codex turn (read from ~/.codex/sessions)." };
            put(buf, inner.x, y + 1, inner.width, hint, dim());
        }
        return;
    }
    let lw = label_width(&c.limits);
    for l in &c.limits {
        if y >= inner.bottom() {
            return;
        }
        limit_row(buf, inner.x, y, inner.width, l, lw, t);
        y += 1;
    }
    if y < inner.bottom() {
        let mut v = vec![Span::styled("credits ", muted())];
        v.push(match &c.credits {
            Some(cr) => Span::styled(cr.clone(), bold(if cr == "none" { MUTED } else { OK })),
            None => Span::styled("–", dim()),
        });
        if let Some(r) = &c.reached {
            v.push(Span::styled(format!("  limit reached: {r}"), bold(BAD)));
        }
        put_line(buf, inner.x, y, inner.width, &Line::from(v));
    }
}

// ─────────────────────────── compact ────────────────────────────

pub fn compact_system(f: &mut Frame, area: Rect, app: &App, hits: &mut Hits) {
    let s = &app.sys;
    let right = Line::styled(format!("load {:.2}", s.load[0]), dim());
    let inner = framed(f, area, panel(vec![Span::styled("system", bold(ACCENT))], Some(right)));
    hits.push((area, Hit::Tab(crate::app::Page::System)));
    let buf = f.buffer_mut();
    if inner.height == 0 || inner.width < 16 {
        return;
    }
    let (x, w) = (inner.x, inner.width);
    let vw = 7;
    put(buf, x, inner.y, 4, "cpu", muted());
    let g = Rect::new(x + 4, inner.y, w.saturating_sub(4 + vw), 1);
    graph(buf, g, &app.cpu_hist.last(g.width as usize * 2), app.braille, |_| heat(s.cpu_total as f64 / 100.0));
    put_right(buf, x + w - vw, inner.y, vw, &format!("{:.0}%", s.cpu_total), bold(percent_color(s.cpu_total as f64)));
    if inner.height >= 2 {
        let y = inner.y + 1;
        put(buf, x, y, 4, "mem", muted());
        let r = if s.mem_total > 0 { s.mem_used as f64 / s.mem_total as f64 } else { 0.0 };
        let mw = w.saturating_sub(4 + 12);
        meter(buf, x + 4, y, mw, r, None);
        put_right(buf, x + 4 + mw, y, 12, &format!("{}/{}", fmt::bytes(s.mem_used), fmt::bytes(s.mem_total)), text());
    }
    if inner.height >= 3 {
        let l = Line::from(vec![
            Span::styled("net ", muted()),
            Span::styled("↓", bold(NET_RX)),
            Span::styled(format!("{:<9}", fmt::rate(s.net_rx_bps)), text()),
            Span::styled(" ↑", bold(NET_TX)),
            Span::styled(fmt::rate(s.net_tx_bps), text()),
        ]);
        put_line(buf, x, inner.y + 2, w, &l);
    }
}

pub fn compact_limits_height(app: &App) -> u16 {
    let claude = 1 + app.claude.limits.len().max(1) + reset_lines(&app.claude.resets, now(), true).len().min(1);
    let codex = 1 + if app.codex.found { app.codex.limits.len() } else { 1 };
    (claude + codex) as u16 + 2
}

pub fn compact_limits(f: &mut Frame, area: Rect, app: &App, hits: &mut Hits) {
    let t = now();
    let inner = framed(f, area, panel(vec![Span::styled("plan limits", bold(ACCENT))], None));
    hits.push((area, Hit::Tab(crate::app::Page::Limits)));
    let buf = f.buffer_mut();
    let mut y = inner.y;
    let lw = label_width(&app.claude.limits)
        .max(label_width(&app.codex.limits))
        .min(inner.width.saturating_sub(30).max(6));
    let head = |buf: &mut Buffer, y: u16, icon: &str, name: &str, c, plan: &Option<String>, right: String| {
        let mut v = vec![Span::styled(format!("{icon} {name}"), bold(c))];
        if let Some(p) = plan {
            v.push(Span::styled(format!(" {p}"), text()));
        }
        put_line(buf, inner.x, y, inner.width, &Line::from(v));
        put_right(buf, inner.x, y, inner.width, &right, dim());
    };
    let cr = match &app.claude.status {
        FetchStatus::Ok => app.claude.fetched_at.map(|a| fmt::ago_phrase(Some(a), t)).unwrap_or_default(),
        FetchStatus::Expired => "token expired".into(),
        FetchStatus::NoCredentials => "signed out".into(),
        FetchStatus::Error(_) => "error".into(),
        FetchStatus::Disabled => "off".into(),
        FetchStatus::Loading => "…".into(),
    };
    head(buf, y, "✳", "Claude", CLAUDE, &app.claude.plan, cr);
    y += 1;
    if app.claude.limits.is_empty() && y < inner.bottom() {
        put(buf, inner.x + 2, y, inner.width, "waiting for data…", dim());
        y += 1;
    }
    for l in &app.claude.limits {
        if y >= inner.bottom() {
            return;
        }
        limit_row(buf, inner.x, y, inner.width, l, lw, t);
        y += 1;
    }
    if let Some(line) = reset_lines(&app.claude.resets, t, true).into_iter().next() {
        if y < inner.bottom() {
            put_line(buf, inner.x, y, inner.width, &line);
            y += 1;
        }
    }
    if y >= inner.bottom() {
        return;
    }
    head(buf, y, "◎", "Codex", CODEX, &app.codex.plan, app.codex.as_of.map(|a| fmt::ago_phrase(Some(a), t)).unwrap_or_default());
    y += 1;
    if !app.codex.found {
        put(buf, inner.x + 2, y, inner.width.saturating_sub(2), "no data yet", dim());
        return;
    }
    for l in &app.codex.limits {
        if y >= inner.bottom() {
            return;
        }
        limit_row(buf, inner.x, y, inner.width, l, lw, t);
        y += 1;
    }
}

// ──────────────────────────── agents ────────────────────────────

fn status_glyph(a: &AgentSession, app: &App) -> Span<'static> {
    if a.is_busy() {
        Span::styled(spinner(app.frame, app.braille).to_string(), bold(OK))
    } else if a.status.contains("wait") || a.status.contains("permission") {
        Span::styled("◆".to_string(), bold(WARN))
    } else {
        Span::styled("○".to_string(), dim())
    }
}

fn kind_color(k: AgentKind) -> ratatui::style::Color {
    match k {
        AgentKind::Claude => CLAUDE,
        AgentKind::Codex => CODEX,
    }
}

fn rex_label(app: &App, a: &AgentSession) -> String {
    a.rex_block
        .as_ref()
        .and_then(|b| app.rex.locate(b))
        .and_then(|(s, _)| app.rex.session_label(s))
        .map(str::to_string)
        .unwrap_or_default()
}

fn agents_title(app: &App) -> (Vec<Span<'static>>, Option<Line<'static>>) {
    let busy = app.agents.iter().filter(|a| a.is_busy()).count();
    let cl = app.agents.iter().filter(|a| a.kind == AgentKind::Claude).count();
    let cx = app.agents.len() - cl;
    let title = vec![
        Span::styled("agents", bold(ACCENT)),
        Span::styled(format!(" {} running", app.agents.len()), text()),
        Span::styled(format!(" · {busy} busy"), Style::new().fg(if busy > 0 { OK } else { DIM })),
    ];
    let right = Line::from(vec![
        Span::styled(format!("✳ {cl}"), Style::new().fg(CLAUDE)),
        Span::styled("  ", dim()),
        Span::styled(format!("◎ {cx}"), Style::new().fg(CODEX)),
    ]);
    (title, Some(right))
}

fn empty_agents(buf: &mut Buffer, inner: Rect, app: &App) {
    let msg = if app.agents_loaded { "No agent sessions running." } else { "Scanning for agent sessions…" };
    let y = inner.y + inner.height / 2;
    let w = msg.chars().count() as u16;
    put(buf, inner.x + inner.width.saturating_sub(w) / 2, y.saturating_sub(1), inner.width, msg, muted());
    if app.agents_loaded {
        let hint = "Start claude or codex and it shows up here.";
        let hw = hint.chars().count() as u16;
        put(buf, inner.x + inner.width.saturating_sub(hw) / 2, y, inner.width, hint, dim());
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Col {
    St,
    Name,
    Agent,
    Model,
    Ctx,
    Tokens,
    Turns,
    Cpu,
    Mem,
    Rex,
    Active,
    Dir,
}

pub fn agents_table(f: &mut Frame, area: Rect, app: &App, hits: &mut Hits) {
    let (title, right) = agents_title(app);
    let inner = framed(f, area, panel(title, right));
    let buf = f.buffer_mut();
    if app.agents.is_empty() {
        empty_agents(buf, inner, app);
        return;
    }
    // Columns in priority order with widths; keep what fits.
    let want: [(Col, u16); 12] = [
        (Col::St, 2),
        (Col::Name, 16),
        (Col::Ctx, 17),
        (Col::Model, 11),
        (Col::Agent, 7),
        (Col::Tokens, 14),
        (Col::Active, 7),
        (Col::Cpu, 6),
        (Col::Mem, 7),
        (Col::Rex, 14),
        (Col::Turns, 6),
        (Col::Dir, 14),
    ];
    let mut used = 0;
    let mut cols: Vec<(Col, u16)> = Vec::new();
    for (c, w) in want {
        if used + w + 1 <= inner.width {
            used += w + 1;
            cols.push((c, w));
        }
    }
    // Spare width: grow name (to 28) then dir.
    let mut spare = inner.width.saturating_sub(used);
    for (c, w) in cols.iter_mut() {
        if *c == Col::Name {
            let g = spare.min(12);
            *w += g;
            spare -= g;
        }
    }
    for (c, w) in cols.iter_mut() {
        if *c == Col::Dir {
            *w += spare;
        }
    }
    let order = [Col::St, Col::Name, Col::Agent, Col::Model, Col::Ctx, Col::Tokens, Col::Turns, Col::Cpu, Col::Mem, Col::Rex, Col::Active, Col::Dir];
    cols.sort_by_key(|(c, _)| order.iter().position(|o| o == c));

    let hdr = |c: Col| match c {
        Col::St => "",
        Col::Name => "SESSION",
        Col::Agent => "AGENT",
        Col::Model => "MODEL",
        Col::Ctx => "CONTEXT",
        Col::Tokens => "IN / OUT",
        Col::Turns => "TURNS",
        Col::Cpu => "CPU",
        Col::Mem => "MEM",
        Col::Rex => "REX",
        Col::Active => "ACTIVE",
        Col::Dir => "DIRECTORY",
    };
    let right_aligned = |c: Col| matches!(c, Col::Turns | Col::Cpu | Col::Mem | Col::Active | Col::Tokens);
    let mut x = inner.x;
    for &(c, w) in &cols {
        let st = Style::new().fg(DIM).add_modifier(Modifier::BOLD);
        if right_aligned(c) { put_right(buf, x, inner.y, w, hdr(c), st) } else { put(buf, x, inner.y, w, hdr(c), st); }
        x += w + 1;
    }

    let rows = inner.height.saturating_sub(1) as usize;
    let sel = app.selected_index().unwrap_or(0);
    let start = if sel >= rows { sel + 1 - rows } else { 0 };
    let t = now();
    for (vi, (i, a)) in app.agents.iter().enumerate().skip(start).take(rows).enumerate() {
        let y = inner.y + 1 + vi as u16;
        let row = Rect::new(inner.x, y, inner.width, 1);
        let selected = i == sel;
        if selected {
            buf.set_style(row, Style::new().bg(SEL_BG));
        }
        hits.push((row, Hit::Agent(i)));
        let mut x = inner.x;
        for &(c, w) in &cols {
            match c {
                Col::St => {
                    put_line(buf, x, y, w, &Line::from(status_glyph(a, app)));
                }
                Col::Name => {
                    let st = if selected { bold(TEXT) } else { text() };
                    put(buf, x, y, w, &fmt::truncate(&a.name, w as usize), st);
                }
                Col::Agent => {
                    put(buf, x, y, w, a.kind.label(), Style::new().fg(kind_color(a.kind)));
                }
                Col::Model => {
                    let m = a.model.as_deref().map(fmt::model).unwrap_or_else(|| "–".into());
                    put(buf, x, y, w, &fmt::truncate(&m, w as usize), text());
                }
                Col::Ctx => {
                    let mw = w.saturating_sub(5);
                    meter(buf, x, y, mw, a.ctx_ratio(), None);
                    let pct = if a.ctx_window > 0 && a.ctx_tokens > 0 { format!("{:.0}%", a.ctx_ratio() * 100.0) } else { "–".into() };
                    put_right(buf, x + mw, y, 5, &pct, Style::new().fg(percent_color(a.ctx_ratio() * 100.0)));
                }
                Col::Tokens => {
                    let l = Line::from(vec![
                        Span::styled(fmt::tokens(a.usage.read_total()), text()),
                        Span::styled(" / ", dim()),
                        Span::styled(fmt::tokens(a.usage.output), text()),
                    ]);
                    let lw = l.width() as u16;
                    put_line(buf, x + w.saturating_sub(lw), y, w.min(lw), &l);
                }
                Col::Turns => put_right(buf, x, y, w, &a.turns.to_string(), muted()),
                Col::Cpu => put_right(buf, x, y, w, &format!("{:.0}%", a.cpu), Style::new().fg(proc_cpu_color(a.cpu, app))),
                Col::Mem => put_right(buf, x, y, w, &fmt::bytes(a.mem), muted()),
                Col::Rex => {
                    put(buf, x, y, w, &fmt::truncate(&rex_label(app, a), w as usize), muted());
                }
                Col::Active => put_right(buf, x, y, w, &fmt::ago(a.last_active, t), muted()),
                Col::Dir => {
                    put(buf, x, y, w, &fmt::path(&a.cwd, w as usize), dim());
                }
            }
            x += w + 1;
        }
    }
}

/// Agent list for the compact layout: 2 or 3 lines per agent, tap to select,
/// tap again for details.
pub fn agent_cards(f: &mut Frame, area: Rect, app: &App, hits: &mut Hits, lines: u16) {
    let (title, right) = agents_title(app);
    let inner = framed(f, area, panel(title, right));
    let buf = f.buffer_mut();
    if app.agents.is_empty() {
        empty_agents(buf, inner, app);
        return;
    }
    let per = lines;
    let fit = (inner.height / per).max(1) as usize;
    let sel = app.selected_index().unwrap_or(0);
    let start = if sel >= fit { sel + 1 - fit } else { 0 };
    let t = now();
    let w = inner.width;
    for (vi, (i, a)) in app.agents.iter().enumerate().skip(start).take(fit).enumerate() {
        let y = inner.y + vi as u16 * per;
        if y + per > inner.bottom() + 1 {
            break;
        }
        let h = per.min(inner.bottom() - y);
        let card = Rect::new(inner.x, y, w, h);
        let selected = i == sel;
        if selected {
            buf.set_style(card, Style::new().bg(SEL_BG));
            if let Some(c) = buf.cell_mut((inner.x, y)) {
                c.set_symbol("▌").set_fg(kind_color(a.kind));
            }
        }
        hits.push((card, Hit::Agent(i)));

        // line 1: status, name … model · age
        let model = a.model.as_deref().map(fmt::model).unwrap_or_default();
        let right = format!("{model}  {}", fmt::ago(a.last_active, t));
        let rw = right.chars().count() as u16;
        put_line(buf, inner.x + 1, y, 2, &Line::from(status_glyph(a, app)));
        let nw = w.saturating_sub(rw + 5);
        put(buf, inner.x + 3, y, nw, &fmt::truncate(&a.name, nw as usize), bold(TEXT));
        put_right(buf, inner.x, y, w.saturating_sub(1), &right, muted());

        // line 2: context meter, tokens, agent
        if h >= 2 {
            let y2 = y + 1;
            // Fixed columns so meters line up from card to card:
            // "ctx " meter " 100%" … tokens (right) tag (right)
            let tag = a.kind.label();
            let tok = format!("{}/{}", fmt::tokens(a.usage.read_total()), fmt::tokens(a.usage.output));
            const TAIL: u16 = 21; // "18.6M/121k" + gap + "claude"
            let mw = w.saturating_sub(3 + 4 + 5 + TAIL + 1).min(20);
            put(buf, inner.x + 3, y2, 4, "ctx", dim());
            meter(buf, inner.x + 7, y2, mw, a.ctx_ratio(), None);
            let pct = if a.ctx_tokens > 0 { format!("{:.0}%", a.ctx_ratio() * 100.0) } else { "–".into() };
            put_right(buf, inner.x + 7 + mw, y2, 5, &pct, Style::new().fg(percent_color(a.ctx_ratio() * 100.0)));
            let tl = Line::from(vec![
                Span::styled(format!("{tok:>12}"), text()),
                Span::styled(format!("{tag:>8}"), Style::new().fg(kind_color(a.kind))),
            ]);
            put_line(buf, inner.right().saturating_sub(TAIL), y2, TAIL, &tl);
        }
        // line 3: where it runs
        if h >= 3 {
            let rex = rex_label(app, a);
            let mut v = vec![Span::styled(format!("cpu {:.0}% {}", a.cpu, fmt::bytes(a.mem)), dim())];
            if !rex.is_empty() {
                v.push(Span::styled("  rex ", dim()));
                v.push(Span::styled(rex.clone(), muted()));
            }
            let l = Line::from(v);
            let lw = l.width() as u16;
            let dw = w.saturating_sub(lw + 6);
            put(buf, inner.x + 3, y + 2, dw, &fmt::path(&a.cwd, dw as usize), dim());
            put_line(buf, inner.right().saturating_sub(lw + 1), y + 2, lw, &l);
        }
    }
    if app.agents.len() > fit {
        let more = format!(" {}/{} ", sel + 1, app.agents.len());
        put_right(buf, inner.x, inner.bottom().saturating_sub(0).min(area.bottom() - 1), w, &more, dim());
    }
}

// ──────────────────────────── detail ────────────────────────────

pub fn detail(f: &mut Frame, area: Rect, app: &App, compact: bool, hits: &mut Hits) {
    let Some(a) = app.selected_agent() else { return };
    let t = now();
    let w = if compact { area.width.saturating_sub(2) } else { 76.min(area.width.saturating_sub(4)) };
    let h = (14 + u16::from(a.version.is_some())).min(area.height.saturating_sub(2));
    let r = Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h);
    f.render_widget(Clear, r);
    let title = vec![
        Span::styled(fmt::truncate(&a.name, w as usize / 2), bold(TEXT)),
        Span::styled(format!("  {}", a.kind.label()), bold(kind_color(a.kind))),
    ];
    let inner = framed(f, r, panel(title, Some(Line::from(status_glyph(a, app)))));
    hits.push((r, Hit::Absorb));
    let buf = f.buffer_mut();
    let kw = 9u16;
    let vw = inner.width.saturating_sub(kw + 1);
    let mut y = inner.y;
    let bottom = inner.bottom();
    let row = |buf: &mut Buffer, y: &mut u16, k: &str, v: Line| {
        if *y + 1 < bottom {
            put(buf, inner.x + 1, *y, kw, k, muted());
            put_line(buf, inner.x + 1 + kw, *y, vw, &v);
            *y += 1;
        }
    };
    let status = if a.status.is_empty() { "–".to_string() } else { a.status.clone() };
    row(buf, &mut y, "status", Line::from(vec![
        Span::styled(status, bold(if a.is_busy() { OK } else { TEXT })),
        Span::styled(format!(" · last turn {}", fmt::ago_phrase(a.last_active, t)), muted()),
    ]));
    let model = a.model.clone().unwrap_or_else(|| "–".into());
    let pretty = fmt::model(&model);
    let mut ml = vec![Span::styled(pretty.clone(), bold(TEXT))];
    if pretty != model && !compact {
        ml.push(Span::styled(format!("  {model}"), dim()));
    }
    row(buf, &mut y, "model", Line::from(ml));
    // context meter row drawn by hand
    if y + 1 < inner.bottom() {
        put(buf, inner.x + 1, y, kw, "context", muted());
        let mw = vw.saturating_sub(24).min(30);
        meter(buf, inner.x + 1 + kw, y, mw, a.ctx_ratio(), None);
        put(
            buf,
            inner.x + 2 + kw + mw,
            y,
            vw.saturating_sub(mw + 1),
            &format!("{:.0}%  {} / {}", a.ctx_ratio() * 100.0, fmt::tokens(a.ctx_tokens), fmt::tokens(a.ctx_window)),
            text(),
        );
        y += 1;
    }
    let u = &a.usage;
    let hit_rate = if u.read_total() > 0 { u.cache_read as f64 / u.read_total() as f64 * 100.0 } else { 0.0 };
    let input_detail = if compact {
        format!("  {hit_rate:.0}% cached")
    } else {
        format!(
            "  cache read {} · write {} · fresh {} · {hit_rate:.0}% cached",
            fmt::tokens(u.cache_read),
            fmt::tokens(u.cache_write),
            fmt::tokens(u.input)
        )
    };
    row(buf, &mut y, "input", Line::from(vec![Span::styled(fmt::tokens(u.read_total()), bold(TEXT)), Span::styled(input_detail, muted())]));
    row(buf, &mut y, "output", Line::from(vec![
        Span::styled(fmt::tokens(u.output), bold(TEXT)),
        Span::styled(format!("  over {} turns", a.turns), muted()),
    ]));
    row(buf, &mut y, "started", Line::styled(
        a.started.map(|s| format!("{} ago", fmt::ago(Some(s), t))).unwrap_or_else(|| "–".into()),
        text(),
    ));
    let procs = if compact { String::new() } else { format!(" · {} procs", a.procs) };
    row(buf, &mut y, "process", Line::from(vec![
        Span::styled(format!("pid {}", a.pid), text()),
        Span::styled(format!("{procs} · cpu {:.0}% · {}", a.cpu, fmt::bytes(a.mem)), muted()),
    ]));
    row(buf, &mut y, "dir", Line::styled(fmt::path(&a.cwd, vw as usize), text()));
    let rex = rex_label(app, a);
    row(buf, &mut y, "rex", Line::styled(if rex.is_empty() { "not in a Rex pane".into() } else { rex.clone() }, text()));
    row(buf, &mut y, "session", Line::styled(fmt::truncate(&a.id, vw as usize), dim()));
    if let Some(v) = &a.version {
        row(buf, &mut y, "version", Line::styled(v.clone(), dim()));
    }

    // Buttons
    let by = inner.bottom().saturating_sub(1);
    let can_jump = a.rex_block.as_ref().is_some_and(|b| app.rex.locate(b).is_some());
    let jump = if compact { "  Open in Rex  " } else { "  ⏎ Open in Rex  " };
    let close = if compact { "  Close  " } else { "  esc Close  " };
    let jw = jump.chars().count() as u16;
    let cw = close.chars().count() as u16;
    let total = jw + 2 + cw;
    let bx = inner.x + inner.width.saturating_sub(total) / 2;
    let jst = if can_jump { Style::new().fg(SEL_BG).bg(OK).add_modifier(Modifier::BOLD) } else { Style::new().fg(DIM).bg(EMPTY) };
    put(buf, bx, by, jw, jump, jst);
    put(buf, bx + jw + 2, by, cw, close, Style::new().fg(SEL_BG).bg(MUTED));
    if can_jump {
        hits.push((Rect::new(bx, by, jw, 1), Hit::Jump));
    }
    hits.push((Rect::new(bx + jw + 2, by, cw, 1), Hit::Close));
}
