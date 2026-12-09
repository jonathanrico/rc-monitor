//! Layouts: a btop-style wide dashboard for desktops and a single-column,
//! tap-friendly layout for narrow terminals (Rex mobile app).

mod panels;
pub mod theme;
pub mod widgets;

use chrono::Utc;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear};
use ratatui::Frame;

use crate::app::{App, Hit, Page};
use crate::fmt;
use theme::*;
use widgets::*;

pub type Hits = Vec<(Rect, Hit)>;

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    let mut hits = Hits::new();
    let compact = app.compact(area);
    app.compact_now = compact;
    if compact {
        draw_compact(f, area, app, &mut hits);
    } else {
        draw_wide(f, area, app, &mut hits);
    }
    if app.detail {
        panels::detail(f, area, app, compact, &mut hits);
    } else if app.help {
        help(f, area, compact, &mut hits);
    }
    if let Some((msg, _)) = &app.notice {
        let w = (Span::raw(msg.as_str()).width() as u16 + 4).min(area.width);
        let r = Rect::new(area.x + (area.width - w) / 2, area.bottom().saturating_sub(2), w, 1);
        f.render_widget(Clear, r);
        let buf = f.buffer_mut();
        put(buf, r.x, r.y, r.width, &format!("  {msg}  "), Style::new().fg(SEL_BG).bg(ACCENT));
    }
    app.hits = hits;
}

pub fn panel<'a>(title: Vec<Span<'a>>, right: Option<Line<'a>>) -> Block<'a> {
    let mut b = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(BORDER))
        .title(Line::from(
            std::iter::once(Span::raw(" ")).chain(title).chain(std::iter::once(Span::raw(" "))).collect::<Vec<_>>(),
        ));
    if let Some(r) = right {
        let mut spans = vec![Span::raw(" ")];
        spans.extend(r.spans);
        spans.push(Span::raw(" "));
        b = b.title_top(Line::from(spans).right_aligned());
    }
    b
}

/// Render the block and return its inner area.
pub fn framed(f: &mut Frame, area: Rect, block: Block) -> Rect {
    let inner = block.inner(area);
    f.render_widget(block, area);
    inner
}

// ───────────────────────────── wide ─────────────────────────────

fn draw_wide(f: &mut Frame, area: Rect, app: &App, hits: &mut Hits) {
    let limits_h = panels::limits_height(app).max(4);
    let [header, top, limits, agents, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(if area.height >= 40 { 12 } else if area.height >= 30 { 10 } else { 8 }),
        Constraint::Length(limits_h),
        Constraint::Min(5),
        Constraint::Length(1),
    ])
    .areas(area);

    header_wide(f.buffer_mut(), header, app, hits);

    if area.width >= 150 {
        let [cpu, mem, procs] =
            Layout::horizontal([Constraint::Percentage(46), Constraint::Percentage(30), Constraint::Fill(1)]).areas(top);
        panels::cpu(f, cpu, app);
        panels::memory(f, mem, app);
        panels::procs(f, procs, app);
    } else {
        let [cpu, mem] = Layout::horizontal([Constraint::Percentage(58), Constraint::Fill(1)]).areas(top);
        panels::cpu(f, cpu, app);
        panels::memory(f, mem, app);
    }

    let [cl, cx] = Layout::horizontal([Constraint::Percentage(55), Constraint::Fill(1)]).areas(limits);
    panels::claude_limits(f, cl, app, false);
    panels::codex_limits(f, cx, app, false);

    panels::agents_table(f, agents, app, hits);
    footer_wide(f.buffer_mut(), footer, app, hits);
}

fn header_wide(buf: &mut Buffer, r: Rect, app: &App, hits: &mut Hits) {
    let s = &app.sys;
    let mut left = vec![
        Span::styled(" ◆ rc-monitor ", bold(ACCENT)),
        Span::styled(concat!("v", env!("CARGO_PKG_VERSION"), "  "), dim()),
        Span::styled(s.host.clone(), text()),
    ];
    if app.have_sys {
        left.push(Span::styled(format!("  up {}", fmt::dur(s.uptime as i64)), muted()));
        left.push(Span::styled(
            format!("  load {:.2} {:.2} {:.2}", s.load[0], s.load[1], s.load[2]),
            muted(),
        ));
        left.push(Span::styled(format!("  {} procs", s.nprocs), dim()));
    }
    put_line(buf, r.x, r.y, r.width, &Line::from(left));

    let mut right = summary_pills(app);
    right.push(Span::styled(format!("  {} ", chrono::Local::now().format("%H:%M:%S")), bold(TEXT)));
    let line = Line::from(right);
    let w = line.width() as u16;
    let x = r.right().saturating_sub(w);
    put_line(buf, x, r.y, w, &line);
    hits.push((Rect::new(x, r.y, w, 1), Hit::Tab(Page::Limits)));
}

/// "✳ 5h 12% wk 40%   ◎ 5h 34% wk 8%"
fn summary_pills(app: &App) -> Vec<Span<'static>> {
    let mut v = Vec::new();
    let pill = |v: &mut Vec<Span<'static>>, icon: &'static str, c, limits: &[crate::model::LimitBar]| {
        v.push(Span::styled(format!("{icon} "), bold(c)));
        for l in limits.iter().take(2) {
            let short = if l.label.starts_with('5') { "5h" } else { "wk" };
            v.push(Span::styled(format!("{short} "), dim()));
            v.push(Span::styled(format!("{:.0}% ", l.percent), bold(percent_color(l.percent))));
        }
        v.push(Span::raw("  "));
    };
    if !app.claude.limits.is_empty() {
        pill(&mut v, "✳", CLAUDE, &app.claude.limits);
    }
    if app.codex.found {
        pill(&mut v, "◎", CODEX, &app.codex.limits);
    }
    v
}

fn footer_wide(buf: &mut Buffer, r: Rect, app: &App, hits: &mut Hits) {
    let keys: [(&str, &str); 8] = [
        ("↑↓", "select"),
        ("⏎", "details"),
        ("o", "open in Rex"),
        ("r", "refresh"),
        ("m", "layout"),
        ("b", "graph"),
        ("?", "help"),
        ("q", "quit"),
    ];
    let mut spans = vec![Span::raw(" ")];
    for (k, d) in keys {
        spans.push(Span::styled(k, bold(ACCENT)));
        spans.push(Span::styled(format!(" {d}   "), dim()));
    }
    put_line(buf, r.x, r.y, r.width, &Line::from(spans));
    let right = Line::from(rex_status(app));
    let w = right.width() as u16;
    put_line(buf, r.right().saturating_sub(w + 1), r.y, w, &right);
    hits.push((Rect::new(r.right().saturating_sub(w + 1), r.y, w, 1), Hit::Layout));
}

fn rex_status(app: &App) -> Vec<Span<'static>> {
    let mut v = Vec::new();
    if app.rex.available {
        v.push(Span::styled("rex ", dim()));
        v.push(Span::styled(format!("{} sessions", app.rex.sessions.len()), muted()));
        let viewers: Vec<String> = app.rex.viewers().map(|c| c.platform.clone()).collect();
        if !viewers.is_empty() {
            v.push(Span::styled(" · viewing on ", dim()));
            v.push(Span::styled(viewers.join("+"), bold(if app.rex.mobile_viewer() { OK } else { MUTED })));
        }
    }
    v.push(Span::styled(format!("  layout {}", format!("{:?}", app.pref).to_lowercase()), dim()));
    v
}

// ──────────────────────────── compact ───────────────────────────

fn draw_compact(f: &mut Frame, area: Rect, app: &App, hits: &mut Hits) {
    let [header, tabs, body] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Fill(1)]).areas(area);

    {
        let buf = f.buffer_mut();
        let busy = app.agents.iter().filter(|a| a.is_busy()).count();
        let right = Line::from(vec![
            Span::styled(format!("{}", app.agents.len()), bold(TEXT)),
            Span::styled(" agents", dim()),
            if busy > 0 { Span::styled(format!(" {busy}▶"), bold(OK)) } else { Span::raw("") },
            Span::styled(format!("  {} ", chrono::Local::now().format("%H:%M")), bold(TEXT)),
        ]);
        let w = right.width() as u16;
        let host = fmt::truncate(&app.sys.host, (area.width as usize).saturating_sub(20));
        let mut left = vec![Span::styled(" ◆ ", bold(ACCENT)), Span::styled(host, bold(TEXT))];
        // The version too, when it fits beside the host (it is also in help).
        let version = concat!(" v", env!("CARGO_PKG_VERSION"));
        if Line::from(left.clone()).width() + version.len() + 1 + w as usize <= header.width as usize {
            left.push(Span::styled(version, dim()));
        }
        put_line(buf, header.x, header.y, header.width, &Line::from(left));
        put_line(buf, header.right().saturating_sub(w), header.y, w, &right);

        // Tab bar: each tab is a tap target.
        let mut x = tabs.x;
        let narrow = tabs.width < 40;
        for p in Page::ALL {
            let label = if narrow { &p.title()[..3] } else { p.title() };
            let s = format!(" {label} ");
            let w = s.chars().count() as u16;
            if x + w > tabs.right() {
                break;
            }
            let st = if p == app.page {
                Style::new().fg(SEL_BG).bg(ACCENT).add_modifier(Modifier::BOLD)
            } else {
                muted()
            };
            put(buf, x, tabs.y, w, &s, st);
            hits.push((Rect::new(x, tabs.y, w, 1), Hit::Tab(p)));
            x += w + 1;
        }
        if x + 3 <= tabs.right() {
            let hx = tabs.right() - 3;
            put(buf, hx, tabs.y, 3, " ? ", dim());
            hits.push((Rect::new(hx, tabs.y, 3, 1), Hit::Help));
        }
    }

    match app.page {
        Page::Overview => {
            let lim_h = panels::compact_limits_height(app);
            let sys_h = 5;
            let [sys, lim, agents] = Layout::vertical([
                Constraint::Length(sys_h),
                Constraint::Length(lim_h),
                Constraint::Min(4),
            ])
            .areas(body);
            panels::compact_system(f, sys, app, hits);
            panels::compact_limits(f, lim, app, hits);
            panels::agent_cards(f, agents, app, hits, 2);
        }
        Page::Agents => panels::agent_cards(f, body, app, hits, 3),
        Page::Limits => {
            let ch = panels::claude_limits_height(app, true);
            let [cl, cx] = Layout::vertical([Constraint::Length(ch), Constraint::Fill(1)]).areas(body);
            panels::claude_limits(f, cl, app, true);
            panels::codex_limits(f, cx, app, true);
        }
        Page::System => {
            let cores_rows = (app.sys.cpu_cores.len() as u16).div_ceil(2).min(8);
            let [cpu, mem, procs] = Layout::vertical([
                Constraint::Length(2 + 4 + cores_rows),
                Constraint::Length(9),
                Constraint::Min(3),
            ])
            .areas(body);
            panels::cpu_stacked(f, cpu, app);
            panels::memory(f, mem, app);
            panels::procs(f, procs, app);
        }
    }
}

// ───────────────────────────── help ─────────────────────────────

fn help(f: &mut Frame, area: Rect, compact: bool, hits: &mut Hits) {
    let rows: &[(&str, &str)] = &[
        ("↑ ↓  j k", "select agent (or scroll / swipe)"),
        ("⏎  tap selected", "agent details"),
        ("o  ⏎ in details", "open the agent's Rex session"),
        ("tab ← →  1-4", "switch page (compact layout)"),
        ("r", "refresh Claude plan usage now"),
        ("m", "layout: auto → compact → wide"),
        ("b", "braille / block graphs"),
        ("esc", "close"),
        ("q", "quit"),
    ];
    let w = if compact { area.width.saturating_sub(2) } else { 64.min(area.width) };
    let h = (rows.len() as u16 + 6).min(area.height);
    let r = Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h);
    f.render_widget(Clear, r);
    let inner = framed(f, r, panel(
            vec![
                Span::styled("help", bold(ACCENT)),
                Span::styled(concat!(" · rc-monitor v", env!("CARGO_PKG_VERSION")), dim()),
            ],
            None,
        ));
    let buf = f.buffer_mut();
    let kw = if compact { 16 } else { 20 };
    for (i, (k, d)) in rows.iter().enumerate() {
        let y = inner.y + i as u16;
        if y >= inner.bottom() {
            break;
        }
        put(buf, inner.x + 1, y, kw, k, bold(ACCENT));
        put(buf, inner.x + 1 + kw, y, inner.width.saturating_sub(kw + 1), d, text());
    }
    let y = inner.bottom().saturating_sub(1);
    let note = "auto layout goes compact when the Rex phone app is watching";
    put(buf, inner.x + 1, y.saturating_sub(1), inner.width.saturating_sub(2), note, dim());
    let close = " close ";
    put(buf, inner.x + 1, y, close.len() as u16, close, Style::new().fg(SEL_BG).bg(MUTED));
    hits.push((Rect::new(inner.x + 1, y, close.len() as u16, 1), Hit::Close));
    hits.push((r, Hit::Close));
}

pub fn now() -> chrono::DateTime<Utc> {
    Utc::now()
}
