//! Claude subscription limits, from the same endpoint Claude Code's `/usage` reads.
//!
//! The OAuth token is read from Claude Code's credential store on every fetch
//! and never refreshed or written here: Claude Code owns the login. If the
//! token has expired, we report that and wait for Claude Code to refresh it.

use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::fmt;
use crate::model::{ClaudeUsage, FetchStatus, LimitBar, ResetGrant, ResetInfo};

const URL: &str = "https://api.anthropic.com/api/oauth/usage?cedar_ember=1";

struct Creds {
    token: String,
    expires_at: Option<i64>,
    plan: Option<String>,
}

fn read_creds() -> Option<Creds> {
    let raw = read_cred_blob()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    let o = &v["claudeAiOauth"];
    let token = o["accessToken"].as_str()?.to_string();
    let plan = o["subscriptionType"]
        .as_str()
        .map(|s| fmt::plan_name(s, o["rateLimitTier"].as_str()));
    Some(Creds { token, expires_at: o["expiresAt"].as_i64(), plan })
}

fn read_cred_blob() -> Option<String> {
    let path = super::claude::config_dir().join(".credentials.json");
    if let Ok(s) = std::fs::read_to_string(&path) {
        return Some(s);
    }
    // macOS keeps the same JSON in the login keychain.
    if cfg!(target_os = "macos") {
        let out = std::process::Command::new("security")
            .args(["find-generic-password", "-s", "Claude Code-credentials", "-w"])
            .output()
            .ok()?;
        if out.status.success() {
            return Some(String::from_utf8_lossy(&out.stdout).trim().to_string());
        }
    }
    None
}

pub struct UsageClient {
    agent: ureq::Agent,
    last: ClaudeUsage,
}

impl UsageClient {
    pub fn new() -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(10)))
            .user_agent(concat!("rc-monitor/", env!("CARGO_PKG_VERSION")))
            .http_status_as_error(false)
            .build()
            .into();
        Self { agent, last: ClaudeUsage::default() }
    }

    /// Fetch once. Returns the state to show and how long to wait before the
    /// next fetch (longer after errors and rate limiting).
    pub fn fetch(&mut self, interval: Duration) -> (ClaudeUsage, Duration) {
        let Some(c) = read_creds() else {
            return (ClaudeUsage { status: FetchStatus::NoCredentials, ..Default::default() }, interval * 2);
        };
        let mut u = self.last.clone();
        u.plan = c.plan.clone();
        if c.expires_at.is_some_and(|e| e < Utc::now().timestamp_millis()) {
            u.status = FetchStatus::Expired;
            return (u, Duration::from_secs(30));
        }
        let res = self
            .agent
            .get(URL)
            .header("Authorization", &format!("Bearer {}", c.token))
            .header("anthropic-beta", "oauth-2025-04-20")
            .header("Accept", "application/json")
            .call();
        let mut resp = match res {
            Ok(r) => r,
            Err(e) => {
                u.status = FetchStatus::Error(short_err(&e.to_string()));
                return (u, interval.max(Duration::from_secs(60)));
            }
        };
        let code = resp.status().as_u16();
        if code == 401 {
            u.status = FetchStatus::Expired;
            return (u, Duration::from_secs(30));
        }
        if code == 429 {
            u.status = FetchStatus::Error("rate limited, backing off".into());
            return (u, Duration::from_secs(300));
        }
        if code != 200 {
            u.status = FetchStatus::Error(format!("HTTP {code}"));
            return (u, interval.max(Duration::from_secs(120)));
        }
        let v: Value = match resp.body_mut().read_json() {
            Ok(v) => v,
            Err(e) => {
                u.status = FetchStatus::Error(short_err(&e.to_string()));
                return (u, interval);
            }
        };
        let mut parsed = parse(&v);
        parsed.plan = c.plan;
        parsed.fetched_at = Some(Utc::now());
        parsed.status = FetchStatus::Ok;
        self.last = parsed.clone();
        (parsed, interval)
    }
}

fn short_err(s: &str) -> String {
    fmt::truncate(s.lines().next().unwrap_or(s), 60)
}

fn ts(v: &Value) -> Option<DateTime<Utc>> {
    v.as_str()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc))
}

pub fn parse(v: &Value) -> ClaudeUsage {
    let mut limits = Vec::new();
    if let Some(arr) = v["limits"].as_array() {
        for l in arr {
            let kind = l["kind"].as_str().unwrap_or("");
            let scope = l["scope"]["model"]["display_name"]
                .as_str()
                .or_else(|| l["scope"]["surface"]["display_name"].as_str());
            let label = match (kind, scope) {
                ("session", _) => "5-hour".to_string(),
                ("weekly_all", _) => "weekly".to_string(),
                (_, Some(s)) if l["group"] == "weekly" => format!("weekly {s}"),
                (_, Some(s)) => s.to_string(),
                (k, None) => k.replace('_', " "),
            };
            let window = match l["group"].as_str() {
                Some("session") => Some(5 * 3600),
                Some("weekly") => Some(7 * 86_400),
                _ => None,
            };
            let pct = l["percent_precise"].as_f64().or_else(|| l["percent"].as_f64()).unwrap_or(0.0);
            limits.push(LimitBar {
                label,
                percent: pct,
                resets_at: ts(&l["resets_at"]),
                window_secs: window,
                severity: l["severity"].as_str().unwrap_or("").to_string(),
            });
        }
    }
    if limits.is_empty() {
        // Older response shape.
        for (key, label, window) in [
            ("five_hour", "5-hour", 5 * 3600),
            ("seven_day", "weekly", 7 * 86_400),
            ("seven_day_opus", "weekly Opus", 7 * 86_400),
            ("seven_day_sonnet", "weekly Sonnet", 7 * 86_400),
        ] {
            let w = &v[key];
            if let Some(p) = w["utilization"].as_f64() {
                limits.push(LimitBar {
                    label: label.into(),
                    percent: p,
                    resets_at: ts(&w["resets_at"]),
                    window_secs: Some(window),
                    severity: String::new(),
                });
            }
        }
    }

    let extra = {
        let e = &v["extra_usage"];
        if e["is_enabled"].as_bool() == Some(true) {
            let used = e["used_credits"].as_f64();
            let limit = e["monthly_limit"].as_f64();
            Some(match (used, limit) {
                (Some(u), Some(l)) => format!("extra usage ${:.2} / ${:.2}", u / 100.0, l / 100.0),
                (Some(u), None) => format!("extra usage ${:.2}", u / 100.0),
                _ => "extra usage on".to_string(),
            })
        } else {
            None
        }
    };

    ClaudeUsage { limits, resets: parse_resets(&v["cedar_ember"]), extra, ..Default::default() }
}

/// Limit resets (Claude Code's `/limit-reset`).
fn parse_resets(c: &Value) -> ResetInfo {
    if c.is_null() || !c.is_object() {
        return ResetInfo::Unknown;
    }
    if c["eligible"].as_bool() == Some(false) {
        let why = c["ineligible_reason"].as_str().unwrap_or("not eligible");
        return ResetInfo::NotReported(why.to_string());
    }
    let grants = c["grants"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|g| ResetGrant {
                    kind: g["kind"]
                        .as_str()
                        .or_else(|| g["type"].as_str())
                        .or_else(|| g["limit"].as_str())
                        .unwrap_or("reset")
                        .replace('_', " "),
                    expires_at: ["expires_at", "use_by", "deadline", "expiry"]
                        .iter()
                        .find_map(|k| ts(&g[*k])),
                })
                .collect()
        })
        .unwrap_or_default();
    ResetInfo::Available {
        grants,
        cooldown_until: ts(&c["cooldown_until"]),
        weekly_resets_at: ts(&c["weekly_resets_at"]),
        at_limit: c["at_limit"].as_bool().unwrap_or(false),
        exhausted: c["exhausted"]
            .as_array()
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_limits_and_resets() {
        let v: Value = serde_json::from_str(r#"{
          "limits":[
            {"kind":"session","group":"session","percent":12,"percent_precise":11.5,"resets_at":"2026-12-09T06:20:00+00:00","severity":"normal"},
            {"kind":"weekly_all","group":"weekly","percent":40,"resets_at":"2026-12-10T18:00:00+00:00"},
            {"kind":"weekly_scoped","group":"weekly","percent":22,"scope":{"model":{"display_name":"Fable"}}}
          ],
          "cedar_ember":{"eligible":true,"at_limit":false,"exhausted":[],"grants":[{"kind":"five_hour","expires_at":"2026-12-20T00:00:00Z"}],"cooldown_until":null,"weekly_resets_at":null},
          "extra_usage":{"is_enabled":false}
        }"#).unwrap();
        let u = parse(&v);
        assert_eq!(u.limits.len(), 3);
        assert_eq!(u.limits[0].label, "5-hour");
        assert!((u.limits[0].percent - 11.5).abs() < 1e-9);
        assert_eq!(u.limits[2].label, "weekly Fable");
        match u.resets {
            ResetInfo::Available { grants, .. } => {
                assert_eq!(grants.len(), 1);
                assert_eq!(grants[0].kind, "five hour");
                assert!(grants[0].expires_at.is_some());
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn ineligible_resets() {
        let v: Value = serde_json::from_str(r#"{"cedar_ember":{"eligible":false,"ineligible_reason":"surface","grants":[]}}"#).unwrap();
        assert!(matches!(parse(&v).resets, ResetInfo::NotReported(ref r) if r == "surface"));
    }
}
