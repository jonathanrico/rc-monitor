//! Colours. The background is left to the terminal so the monitor matches
//! whatever theme the desktop or Rex mobile app uses.

use ratatui::style::{Color, Modifier, Style};

pub const TEXT: Color = Color::Rgb(205, 214, 244);
pub const MUTED: Color = Color::Rgb(147, 153, 178);
pub const DIM: Color = Color::Rgb(108, 112, 134);
pub const BORDER: Color = Color::Rgb(69, 71, 90);
pub const EMPTY: Color = Color::Rgb(49, 50, 68);
pub const SEL_BG: Color = Color::Rgb(40, 42, 58);
pub const ACCENT: Color = Color::Rgb(137, 220, 235);
pub const CLAUDE: Color = Color::Rgb(217, 119, 87);
pub const CODEX: Color = Color::Rgb(122, 162, 247);
pub const OK: Color = Color::Rgb(166, 227, 161);
pub const WARN: Color = Color::Rgb(249, 226, 175);
pub const BAD: Color = Color::Rgb(243, 139, 168);
pub const NET_RX: Color = Color::Rgb(148, 226, 213);
pub const NET_TX: Color = Color::Rgb(203, 166, 247);

pub fn text() -> Style {
    Style::new().fg(TEXT)
}
pub fn muted() -> Style {
    Style::new().fg(MUTED)
}
pub fn dim() -> Style {
    Style::new().fg(DIM)
}
pub fn bold(c: Color) -> Style {
    Style::new().fg(c).add_modifier(Modifier::BOLD)
}

/// Green → yellow → orange → red, btop style.
pub fn heat(f: f64) -> Color {
    const STOPS: [(f64, (f64, f64, f64)); 4] = [
        (0.0, (80.0, 220.0, 120.0)),
        (0.5, (230.0, 220.0, 110.0)),
        (0.75, (250.0, 170.0, 100.0)),
        (1.0, (243.0, 90.0, 110.0)),
    ];
    let f = f.clamp(0.0, 1.0);
    for w in STOPS.windows(2) {
        let ((a, ca), (b, cb)) = (w[0], w[1]);
        if f <= b {
            let t = (f - a) / (b - a);
            let l = |x: f64, y: f64| (x + (y - x) * t).round() as u8;
            return Color::Rgb(l(ca.0, cb.0), l(ca.1, cb.1), l(ca.2, cb.2));
        }
    }
    Color::Rgb(243, 90, 110)
}

/// Blend from a dim version of `c` (bottom) to `c` (top), for graph rows.
pub fn fade(c: Color, f: f64) -> Color {
    if let Color::Rgb(r, g, b) = c {
        let k = 0.45 + 0.55 * f.clamp(0.0, 1.0);
        Color::Rgb((r as f64 * k) as u8, (g as f64 * k) as u8, (b as f64 * k) as u8)
    } else {
        c
    }
}

pub fn percent_color(p: f64) -> Color {
    heat(p / 100.0)
}
