//! Render a ratatui buffer as an SVG "screenshot" (`--preview … --svg FILE`).
//! Every glyph gets an explicit x position, so the grid stays exact whatever
//! font the viewer substitutes.

use std::fmt::Write;

use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};

const FONT: f32 = 16.0;
const CW: f32 = FONT * 0.6; // monospace advance
const LH: f32 = FONT * 1.32; // ascent + descent, so box lines join up
const PAD: f32 = 18.0;
const BAR: f32 = 30.0; // window title bar
const BG: (u8, u8, u8) = (30, 30, 46);
const FG: (u8, u8, u8) = (205, 214, 244);

fn rgb(c: Color, default: (u8, u8, u8)) -> (u8, u8, u8) {
    match c {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Black => (69, 71, 90),
        Color::Red => (243, 139, 168),
        Color::Green => (166, 227, 161),
        Color::Yellow => (249, 226, 175),
        Color::Blue => (137, 180, 250),
        Color::Magenta => (245, 194, 231),
        Color::Cyan => (148, 226, 213),
        Color::Gray => (186, 194, 222),
        Color::DarkGray => (88, 91, 112),
        Color::White => (205, 214, 244),
        _ => default,
    }
}

fn hex((r, g, b): (u8, u8, u8)) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn escape(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
}

pub fn render(buf: &Buffer, title: &str) -> String {
    let (w, h) = (buf.area.width, buf.area.height);
    let width = w as f32 * CW + PAD * 2.0;
    let height = h as f32 * LH + PAD * 2.0 + BAR;
    let (x0, y0) = (PAD, PAD + BAR);
    let mut s = String::new();
    let _ = write!(
        s,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}">
<rect width="100%" height="100%" rx="10" fill="{bg}"/>
<circle cx="22" cy="18" r="6" fill="#f38ba8"/><circle cx="42" cy="18" r="6" fill="#f9e2af"/><circle cx="62" cy="18" r="6" fill="#a6e3a1"/>
<text x="{mid}" y="23" fill="#6c7086" font-family="JetBrains Mono, monospace" font-size="13" text-anchor="middle">"##,
        bg = hex(BG),
        mid = width / 2.0,
    );
    escape(title, &mut s);
    s.push_str("</text>\n");

    // Backgrounds: one rect per run of equal colour.
    for y in 0..h {
        let mut x = 0;
        while x < w {
            let c = &buf[(x, y)];
            let rev = c.modifier.contains(Modifier::REVERSED);
            let bg = rgb(if rev { c.fg } else { c.bg }, if rev { FG } else { BG });
            let start = x;
            while x < w {
                let d = &buf[(x, y)];
                let r = d.modifier.contains(Modifier::REVERSED);
                if rgb(if r { d.fg } else { d.bg }, if r { FG } else { BG }) != bg {
                    break;
                }
                x += 1;
            }
            if bg != BG {
                let _ = writeln!(
                    s,
                    r#"<rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" fill="{}"/>"#,
                    x0 + start as f32 * CW,
                    y0 + y as f32 * LH,
                    (x - start) as f32 * CW,
                    LH,
                    hex(bg)
                );
            }
        }
    }

    // Text: one <text> per run of equal style, each glyph positioned.
    let _ = writeln!(
        s,
        r#"<g font-family="JetBrainsMono Nerd Font Mono, JetBrains Mono, DejaVu Sans Mono, Symbola, monospace" font-size="{FONT}" xml:space="preserve">"#
    );
    let baseline = FONT * 1.02;
    for y in 0..h {
        let mut x = 0;
        while x < w {
            let c = &buf[(x, y)];
            let sym = c.symbol();
            if sym.is_empty() || sym == " " {
                x += 1;
                continue;
            }
            let rev = c.modifier.contains(Modifier::REVERSED);
            let fg = rgb(if rev { c.bg } else { c.fg }, if rev { BG } else { FG });
            let bold = c.modifier.contains(Modifier::BOLD);
            let mut xs = Vec::new();
            let mut text = String::new();
            while x < w {
                let d = &buf[(x, y)];
                let r = d.modifier.contains(Modifier::REVERSED);
                let dfg = rgb(if r { d.bg } else { d.fg }, if r { BG } else { FG });
                let sym = d.symbol();
                if dfg != fg || d.modifier.contains(Modifier::BOLD) != bold || sym.is_empty() || sym == " " {
                    break;
                }
                for ch in sym.chars().take(1) {
                    xs.push(format!("{:.1}", x0 + x as f32 * CW));
                    escape(&ch.to_string(), &mut text);
                }
                x += 1;
            }
            let _ = writeln!(
                s,
                r#"<text x="{}" y="{:.1}" fill="{}"{}>{}</text>"#,
                xs.join(" "),
                y0 + y as f32 * LH + baseline,
                hex(fg),
                if bold { r#" font-weight="bold""# } else { "" },
                text
            );
        }
    }
    s.push_str("</g>\n</svg>\n");
    s
}
