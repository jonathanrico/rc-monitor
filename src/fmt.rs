//! Compact human-readable formatting.

use chrono::{DateTime, Utc};

pub fn bytes(b: u64) -> String {
    const U: [&str; 6] = ["B", "K", "M", "G", "T", "P"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b}B")
    } else if v < 10.0 {
        format!("{v:.1}{}", U[i])
    } else {
        format!("{v:.0}{}", U[i])
    }
}

pub fn rate(bps: f64) -> String {
    format!("{}/s", bytes(bps.max(0.0) as u64))
}

pub fn tokens(n: u64) -> String {
    let v = n as f64;
    if n < 1_000 {
        format!("{n}")
    } else if n < 10_000 {
        format!("{:.1}k", v / 1e3)
    } else if n < 1_000_000 {
        format!("{:.0}k", v / 1e3)
    } else if n < 10_000_000 {
        format!("{:.2}M", v / 1e6)
    } else if n < 1_000_000_000 {
        format!("{:.1}M", v / 1e6)
    } else {
        format!("{:.2}B", v / 1e9)
    }
}

/// 45s, 12m, 2h58m, 1d15h
pub fn dur(secs: i64) -> String {
    let s = secs.max(0);
    let (d, h, m) = (s / 86_400, (s % 86_400) / 3_600, (s % 3_600) / 60);
    if d > 0 {
        format!("{d}d{h}h")
    } else if h > 0 {
        format!("{h}h{m:02}m")
    } else if m > 0 {
        format!("{m}m")
    } else {
        format!("{s}s")
    }
}

pub fn ago(t: Option<DateTime<Utc>>, now: DateTime<Utc>) -> String {
    match t {
        Some(t) => {
            let s = (now - t).num_seconds();
            if s < 5 { "now".into() } else { dur(s) }
        }
        None => "–".into(),
    }
}

/// "just now" / "3m ago"
pub fn ago_phrase(t: Option<DateTime<Utc>>, now: DateTime<Utc>) -> String {
    match ago(t, now).as_str() {
        "now" => "just now".into(),
        "–" => "–".into(),
        s => format!("{s} ago"),
    }
}

/// "58611.5117" -> "58,611.51"
pub fn amount(s: &str) -> String {
    let Ok(v) = s.trim().parse::<f64>() else { return s.to_string() };
    let whole = v.trunc() as i64;
    let frac = ((v - v.trunc()).abs() * 100.0).round() as i64;
    let digits = whole.abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    let sign = if v < 0.0 { "-" } else { "" };
    format!("{sign}{out}.{frac:02}")
}

pub fn until(t: Option<DateTime<Utc>>, now: DateTime<Utc>) -> String {
    match t {
        Some(t) => {
            let s = (t - now).num_seconds();
            if s <= 0 { "now".into() } else { dur(s) }
        }
        None => "".into(),
    }
}

/// "claude-opus-5-5" -> "Opus 5.5", "claude-sonnet-4-5-20250929" -> "Sonnet 4.5".
/// Non-Claude names pass through ("gpt-5.1-codex" stays).
pub fn model(m: &str) -> String {
    let one_m = m.ends_with("[1m]");
    let base = m.trim_end_matches("[1m]");
    let Some(rest) = base.strip_prefix("claude-") else {
        return m.to_string();
    };
    let mut parts = rest.split('-');
    let Some(family) = parts.next() else { return m.into() };
    if family.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        // claude-3-5-sonnet-… style
        return m.to_string();
    }
    let ver: Vec<&str> = parts
        .filter(|p| p.len() < 8 && p.chars().all(|c| c.is_ascii_digit()))
        .collect();
    let mut s = String::new();
    let mut c = family.chars();
    if let Some(f) = c.next() {
        s.extend(f.to_uppercase());
        s.push_str(c.as_str());
    }
    if !ver.is_empty() {
        s.push(' ');
        s.push_str(&ver.join("."));
    }
    if one_m {
        s.push_str(" 1M");
    }
    s
}

/// Replace $HOME with ~ and, if still too long, keep the tail.
pub fn path(p: &str, max: usize) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let s = if !home.is_empty() && p.starts_with(&home) {
        format!("~{}", &p[home.len()..])
    } else {
        p.to_string()
    };
    truncate_left(&s, max)
}

pub fn truncate_left(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max || max == 0 {
        return s.to_string();
    }
    let skip = n - max + 1;
    format!("…{}", s.chars().skip(skip).collect::<String>())
}

pub fn truncate(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    if max == 0 {
        return String::new();
    }
    format!("{}…", s.chars().take(max - 1).collect::<String>())
}

pub fn plan_name(sub: &str, tier: Option<&str>) -> String {
    let mut s = match sub {
        "max" => "Max".to_string(),
        "pro" => "Pro".to_string(),
        "team" => "Team".to_string(),
        "enterprise" => "Enterprise".to_string(),
        other => {
            let mut c = other.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        }
    };
    if let Some(t) = tier {
        for x in ["20x", "5x"] {
            if t.contains(x) {
                s.push(' ');
                s.push_str(x);
                break;
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn models() {
        assert_eq!(model("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(model("claude-fable-5-2"), "Fable 5.2");
        assert_eq!(model("claude-sonnet-4-5-20250929"), "Sonnet 4.5");
        assert_eq!(model("claude-opus-4-6[1m]"), "Opus 4.6 1M");
        assert_eq!(model("gpt-5.1-codex"), "gpt-5.1-codex");
    }
    #[test]
    fn numbers() {
        assert_eq!(tokens(950), "950");
        assert_eq!(tokens(84_200), "84k");
        assert_eq!(tokens(1_234_567), "1.23M");
        assert_eq!(dur(10_680), "2h58m");
        assert_eq!(bytes(1536), "1.5K");
        assert_eq!(plan_name("max", Some("default_claude_max_5x")), "Max 5x");
        assert_eq!(amount("58611.5117000000"), "58,611.51");
        assert_eq!(amount("12.5"), "12.50");
    }
}
