//! Low-level drawing: meters, graphs, clipped text.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use super::theme;

/// Write `s` at (x, y), clipped to `w` cells. Returns the next x.
pub fn put(buf: &mut Buffer, x: u16, y: u16, w: u16, s: &str, style: Style) -> u16 {
    if w == 0 {
        return x;
    }
    let (nx, _) = buf.set_stringn(x, y, s, w as usize, style);
    nx
}

/// Right-align `s` so it ends at x + w.
pub fn put_right(buf: &mut Buffer, x: u16, y: u16, w: u16, s: &str, style: Style) {
    let len = Span::raw(s).width() as u16;
    let start = x + w.saturating_sub(len);
    put(buf, start, y, w.min(len), s, style);
}

pub fn put_line(buf: &mut Buffer, x: u16, y: u16, w: u16, line: &Line) {
    if w > 0 {
        buf.set_line(x, y, line, w);
    }
}

/// Horizontal bar of '■' coloured along a heat gradient, with an optional
/// pace marker (where usage would be if spread evenly over the window).
pub fn meter(buf: &mut Buffer, x: u16, y: u16, w: u16, ratio: f64, marker: Option<f64>) {
    if w == 0 {
        return;
    }
    let ratio = ratio.clamp(0.0, 1.0);
    let filled = (ratio * w as f64).round() as u16;
    let filled = if ratio > 0.0 { filled.max(1) } else { 0 };
    let mark = marker.map(|m| ((m.clamp(0.0, 1.0) * w as f64) as u16).min(w - 1));
    for i in 0..w {
        let Some(cell) = buf.cell_mut((x + i, y)) else { continue };
        if Some(i) == mark {
            cell.set_symbol("┃").set_fg(if i < filled { theme::TEXT } else { theme::MUTED });
            continue;
        }
        if i < filled {
            cell.set_symbol("■").set_fg(theme::heat((i as f64 + 0.5) / w as f64));
        } else {
            cell.set_symbol("■").set_fg(theme::EMPTY);
        }
    }
}

/// Area graph of `data` (0..=1, oldest first), newest at the right edge.
/// Braille gives 2×4 dots per cell; block mode uses ▁▂▃▄▅▆▇█ for fonts
/// without braille.
pub fn graph(buf: &mut Buffer, area: Rect, data: &[f64], braille: bool, color: impl Fn(f64) -> Color) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let h = area.height as usize;
    let w = area.width as usize;
    let per_cell = if braille { 2 } else { 1 };
    let need = w * per_cell;
    let skip = data.len().saturating_sub(need);
    let data = &data[skip..];
    // Right-align: pad with None on the left.
    let pad = need - data.len();
    let sample = |i: usize| -> Option<f64> { if i < pad { None } else { Some(data[i - pad].clamp(0.0, 1.0)) } };

    for col in 0..w {
        for row in 0..h {
            // row 0 = bottom
            let y = area.y + (h - 1 - row) as u16;
            let x = area.x + col as u16;
            let row_frac = (row as f64 + 1.0) / h as f64;
            let Some(cell) = buf.cell_mut((x, y)) else { continue };
            if braille {
                let levels = |v: Option<f64>| -> usize {
                    let Some(v) = v else { return 0 };
                    let dots = (v * (h * 4) as f64).round() as usize;
                    let dots = if v > 0.002 { dots.max(1) } else { dots };
                    dots.saturating_sub(row * 4).min(4)
                };
                let (l, r) = (levels(sample(col * 2)), levels(sample(col * 2 + 1)));
                const LEFT: [u32; 4] = [0x40, 0x04, 0x02, 0x01];
                const RIGHT: [u32; 4] = [0x80, 0x20, 0x10, 0x08];
                let mut bits = 0;
                for i in 0..l {
                    bits |= LEFT[i];
                }
                for i in 0..r {
                    bits |= RIGHT[i];
                }
                if bits != 0 {
                    let ch = char::from_u32(0x2800 + bits).unwrap_or(' ');
                    cell.set_char(ch).set_fg(color(row_frac));
                }
            } else {
                let Some(v) = sample(col) else { continue };
                let eighths = (v * (h * 8) as f64).round() as usize;
                let eighths = if v > 0.002 { eighths.max(1) } else { eighths };
                let n = eighths.saturating_sub(row * 8).min(8);
                if n > 0 {
                    const B: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
                    cell.set_symbol(B[n]).set_fg(color(row_frac));
                }
            }
        }
    }
}

/// Busy indicator; changes once per refresh.
pub fn spinner(frame: u64, braille: bool) -> &'static str {
    if braille {
        const F: [&str; 8] = ["⣾", "⣽", "⣻", "⢿", "⡿", "⣟", "⣯", "⣷"];
        F[(frame % 8) as usize]
    } else {
        const F: [&str; 4] = ["◐", "◓", "◑", "◒"];
        F[(frame % 4) as usize]
    }
}
