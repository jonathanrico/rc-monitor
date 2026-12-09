//! Codex CLI sessions and plan limits.
//!
//! Codex appends each session to `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-*.jsonl`.
//! Lines we use:
//!   {"type":"session_meta","payload":{"id","cwd","cli_version",…}}
//!   {"type":"turn_context","payload":{"model",…}}
//!   {"type":"event_msg","payload":{"type":"token_count","info":{…},"rate_limits":{…}}}
//! The `rate_limits` snapshot is what Codex itself shows in `/status`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, TimeZone, Utc};
use serde_json::Value;

use super::system::ProcIndex;
use super::tail::{contains, scan_tail_rev, JsonlTail};
use crate::model::{AgentKind, AgentSession, CodexLimits, LimitBar, TokenUsage};

pub fn home() -> PathBuf {
    if let Ok(d) = std::env::var("CODEX_HOME") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".codex")
}

#[derive(Default, Clone)]
struct Stats {
    id: Option<String>,
    cwd: Option<String>,
    model: Option<String>,
    version: Option<String>,
    started: Option<DateTime<Utc>>,
    total: TokenUsage,
    ctx_tokens: u64,
    ctx_window: u64,
    turns: u32,
    last_ts: Option<DateTime<Utc>>,
}

impl Stats {
    fn ingest(&mut self, raw: &[u8]) {
        let interesting = contains(raw, b"session_meta")
            || contains(raw, b"turn_context")
            || contains(raw, b"token_count");
        if !interesting {
            return;
        }
        let Ok(v) = serde_json::from_slice::<Value>(raw) else { return };
        let ts = v.get("timestamp").and_then(Value::as_str).and_then(parse_ts);
        let p = &v["payload"];
        match v["type"].as_str() {
            Some("session_meta") => {
                self.id = p["id"].as_str().map(str::to_string);
                self.cwd = p["cwd"].as_str().map(str::to_string);
                self.version = p["cli_version"].as_str().map(str::to_string);
                self.started = p["timestamp"].as_str().and_then(parse_ts).or(ts);
            }
            Some("turn_context") => {
                if let Some(m) = p["model"].as_str() {
                    self.model = Some(m.to_string());
                }
                self.turns += 1;
            }
            Some("event_msg") if p["type"] == "token_count" => {
                let info = &p["info"];
                if !info.is_null() {
                    let t = &info["total_token_usage"];
                    let cached = t["cached_input_tokens"].as_u64().unwrap_or(0);
                    self.total = TokenUsage {
                        input: t["input_tokens"].as_u64().unwrap_or(0).saturating_sub(cached),
                        cache_write: 0,
                        cache_read: cached,
                        output: t["output_tokens"].as_u64().unwrap_or(0),
                    };
                    let last = &info["last_token_usage"];
                    self.ctx_tokens = last["total_tokens"].as_u64().unwrap_or_else(|| {
                        last["input_tokens"].as_u64().unwrap_or(0) + last["output_tokens"].as_u64().unwrap_or(0)
                    });
                    if let Some(w) = info["model_context_window"].as_u64() {
                        self.ctx_window = w;
                    }
                }
            }
            _ => {}
        }
        if ts.is_some() {
            self.last_ts = ts;
        }
    }
}

struct Rollout {
    tail: JsonlTail,
    stats: Stats,
}

pub struct CodexCollector {
    home: PathBuf,
    rollouts: HashMap<PathBuf, Rollout>,
    limits_key: Option<(PathBuf, SystemTime, u64)>,
    limits: CodexLimits,
    rex_blocks: HashMap<u32, Option<String>>,
    /// rollout path -> cwd from its first line (immutable once written)
    cwd_cache: HashMap<PathBuf, Option<String>>,
}

impl CodexCollector {
    pub fn new() -> Self {
        Self {
            home: home(),
            rollouts: HashMap::new(),
            limits_key: None,
            limits: CodexLimits::default(),
            rex_blocks: HashMap::new(),
            cwd_cache: HashMap::new(),
        }
    }

    /// Returns live sessions and the newest plan-limit snapshot.
    pub fn scan(&mut self, procs: &ProcIndex) -> (Vec<AgentSession>, CodexLimits) {
        let recent = recent_rollouts(&self.home.join("sessions"), 3);
        self.update_limits(&recent);

        // Newer Codex versions write rollouts from a shared app-server daemon,
        // not the TUI process; collect every rollout any codex process holds.
        let held: Vec<PathBuf> = procs
            .procs
            .iter()
            .filter(|(_, i)| &*i.name == "codex" || i.name.starts_with("codex-"))
            .filter_map(|(&p, _)| open_rollout(p))
            .collect();

        let mut out = Vec::new();
        let mut used = HashSet::new();
        for (&pid, info) in &procs.procs {
            if !is_codex(info) {
                continue;
            }
            // Skip anything running under another codex process: the npm
            // launcher's native child, and the sandbox helpers Codex starts for
            // tool calls (`codex-linux-sandbox → bwrap → codex`, whose direct
            // parent is bwrap, not codex).
            if has_codex_ancestor(procs, info.ppid) {
                continue;
            }
            // The launcher's native child holds the rollout file open.
            let mut path = open_rollout(pid);
            if path.is_none() {
                for c in child_pids(procs, pid) {
                    if let Some(p) = open_rollout(c) {
                        path = Some(p);
                        break;
                    }
                }
            }
            let cwd = std::fs::read_link(format!("/proc/{pid}/cwd"))
                .ok()
                .map(|p| p.to_string_lossy().to_string());
            if path.is_none() {
                path = self.guess_by_cwd(&held, &recent, cwd.as_deref(), info.start, &used);
            }
            let stats = match &path {
                Some(p) => {
                    used.insert(p.clone());
                    let r = self.rollouts.entry(p.clone()).or_insert_with(|| Rollout {
                        tail: JsonlTail::new(p.clone()),
                        stats: Stats::default(),
                    });
                    if r.tail.check_reset() {
                        r.stats = Stats::default();
                    }
                    let st = &mut r.stats;
                    r.tail.poll(|l| st.ingest(l));
                    r.stats.clone()
                }
                None => Stats::default(),
            };
            let (cpu, mem, n) = procs.tree(pid);
            let rex_block = self
                .rex_blocks
                .entry(pid)
                .or_insert_with(|| super::claude::read_rex_block(pid))
                .clone();
            let cwd = stats.cwd.clone().or(cwd).unwrap_or_default();
            let name = Path::new(&cwd)
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "codex".into());
            let busy = stats.last_ts.is_some_and(|t| (Utc::now() - t).num_seconds() < 20) || cpu > 15.0;
            out.push(AgentSession {
                kind: AgentKind::Codex,
                pid,
                id: stats.id.clone().unwrap_or_else(|| format!("pid-{pid}")),
                name,
                cwd,
                model: stats.model.clone(),
                status: if busy { "busy".into() } else { "idle".into() },
                ctx_tokens: stats.ctx_tokens,
                ctx_window: stats.ctx_window,
                usage: stats.total,
                turns: stats.turns,
                started: stats.started,
                last_active: stats.last_ts,
                cpu,
                mem,
                procs: n,
                rex_block,
                version: stats.version.clone(),
            });
        }
        self.rollouts.retain(|k, _| used.contains(k));
        if self.cwd_cache.len() > 500 {
            self.cwd_cache.clear();
        }
        let pids: HashSet<u32> = out.iter().map(|a| a.pid).collect();
        self.rex_blocks.retain(|k, _| pids.contains(k));
        (out, self.limits.clone())
    }

    /// Match a codex TUI to a rollout by working directory: first among
    /// rollouts a codex process holds open, then recent files written since
    /// the TUI started (so an idle new session never borrows an old one's).
    fn guess_by_cwd(
        &mut self,
        held: &[PathBuf],
        recent: &[(PathBuf, SystemTime)],
        cwd: Option<&str>,
        started: u64,
        used: &HashSet<PathBuf>,
    ) -> Option<PathBuf> {
        let cwd = cwd?;
        let since = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(started.saturating_sub(5));
        let fresh = recent.iter().take(40).filter(|(_, m)| *m >= since).map(|(p, _)| p);
        let candidates: Vec<PathBuf> = held.iter().chain(fresh).cloned().collect();
        for p in candidates {
            if used.contains(&p) {
                continue;
            }
            let found = self.cwd_cache.entry(p.clone()).or_insert_with(|| first_line_cwd(&p));
            if found.as_deref() == Some(cwd) {
                return Some(p);
            }
        }
        None
    }

    fn update_limits(&mut self, recent: &[(PathBuf, SystemTime)]) {
        let Some((newest, mtime)) = recent.first() else {
            self.limits = CodexLimits::default();
            return;
        };
        let len = std::fs::metadata(newest).map(|m| m.len()).unwrap_or(0);
        let key = (newest.clone(), *mtime, len);
        if self.limits_key.as_ref() == Some(&key) {
            return;
        }
        self.limits_key = Some(key);
        // The newest file may not have a snapshot yet; look at a few.
        for (p, _) in recent.iter().take(6) {
            if let Some(l) = limits_from_file(p) {
                self.limits = l;
                return;
            }
        }
    }
}

/// `cwd` from a rollout's first line (session_meta), reading at most 256 KiB.
fn first_line_cwd(p: &Path) -> Option<String> {
    use std::io::{BufRead, Read};
    let f = std::fs::File::open(p).ok()?;
    let mut buf = Vec::new();
    std::io::BufReader::new(f.take(256 * 1024)).read_until(b'\n', &mut buf).ok()?;
    let v: Value = serde_json::from_slice(&buf).ok()?;
    v["payload"]["cwd"].as_str().map(str::to_string)
}

/// A Codex TUI (or `codex exec`): the `codex` binary itself, or the npm
/// launcher's platform binary, never one of its helpers. Helpers are often
/// the same binary started under another name (`codex-linux-sandbox`), so
/// check argv[0] as well as the process name.
fn is_codex(p: &super::system::ProcInfo) -> bool {
    // npm launcher: `node …/codex.js`
    if &*p.name == "node" {
        return p.cmd.iter().take(2).any(|c| c.ends_with("/codex") || c.ends_with("codex.js"));
    }
    if !is_codex_binary(&p.name) {
        return false;
    }
    if let Some(arg0) = p.cmd.first() {
        let base = arg0.rsplit('/').next().unwrap_or(arg0);
        if !is_codex_binary(base) {
            return false;
        }
    }
    !p.cmd.iter().skip(1).any(|a| a == "app-server" || a == "mcp" || a == "mcp-server")
}

/// `codex`, or the npm package's native binary (`codex-x86_64-unknown-linux-musl`).
/// Linux cuts process names to 15 chars, so match prefixes.
fn is_codex_binary(name: &str) -> bool {
    name == "codex" || name.starts_with("codex-x86_64") || name.starts_with("codex-aarch64")
}

/// Any process of Codex's own: the TUI and launcher, the app-server daemon,
/// sandbox and code-mode helpers.
fn is_codex_family(p: &super::system::ProcInfo) -> bool {
    p.name.starts_with("codex") || is_codex(p)
}

fn has_codex_ancestor(procs: &ProcIndex, mut pid: u32) -> bool {
    for _ in 0..64 {
        let Some(p) = procs.get(pid) else { return false };
        if is_codex_family(p) {
            return true;
        }
        if p.ppid == pid || p.ppid == 0 {
            return false;
        }
        pid = p.ppid;
    }
    false
}

fn child_pids(procs: &ProcIndex, pid: u32) -> Vec<u32> {
    procs.procs.iter().filter(|(_, i)| i.ppid == pid).map(|(p, _)| *p).collect()
}

/// The rollout file a running codex process has open (Linux).
fn open_rollout(pid: u32) -> Option<PathBuf> {
    let rd = std::fs::read_dir(format!("/proc/{pid}/fd")).ok()?;
    rd.flatten().find_map(|e| {
        let t = std::fs::read_link(e.path()).ok()?;
        let name = t.file_name()?.to_str()?;
        (name.starts_with("rollout-") && name.ends_with(".jsonl")).then_some(t)
    })
}

/// Rollout files from the newest `days` date folders, newest first.
fn recent_rollouts(root: &Path, days: usize) -> Vec<(PathBuf, SystemTime)> {
    fn sorted_dirs(p: &Path) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(p)
            .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect())
            .unwrap_or_default();
        v.sort();
        v.reverse();
        v
    }
    let mut day_dirs = Vec::new();
    'outer: for y in sorted_dirs(root) {
        for m in sorted_dirs(&y) {
            for d in sorted_dirs(&m) {
                day_dirs.push(d);
                if day_dirs.len() >= days {
                    break 'outer;
                }
            }
        }
    }
    let mut files = Vec::new();
    for d in day_dirs {
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                let p = e.path();
                let ok = p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("rollout-") && n.ends_with(".jsonl"));
                if ok {
                    if let Ok(m) = e.metadata().and_then(|m| m.modified()) {
                        files.push((p, m));
                    }
                }
            }
        }
    }
    files.sort_by(|a, b| b.1.cmp(&a.1));
    files
}

fn limits_from_file(p: &Path) -> Option<CodexLimits> {
    let mut out = None;
    scan_tail_rev(p, 2 * 1024 * 1024, |line| {
        if !contains(line, b"rate_limits") {
            return false;
        }
        let Ok(v) = serde_json::from_slice::<Value>(line) else { return false };
        let rl = &v["payload"]["rate_limits"];
        if rl.is_null() {
            return false;
        }
        let ts = v["timestamp"].as_str().and_then(parse_ts);
        out = parse_rate_limits(rl, ts);
        out.is_some()
    });
    out
}

fn parse_rate_limits(rl: &Value, ts: Option<DateTime<Utc>>) -> Option<CodexLimits> {
    let mut limits = Vec::new();
    for key in ["primary", "secondary"] {
        let w = &rl[key];
        if w.is_null() {
            continue;
        }
        let Some(pct) = w["used_percent"].as_f64() else { continue };
        let mins = w["window_minutes"].as_i64();
        let resets_at = w["resets_at"]
            .as_i64()
            .and_then(|s| Utc.timestamp_opt(s, 0).single())
            .or_else(|| w["resets_at"].as_str().and_then(parse_ts))
            .or_else(|| {
                let secs = w["resets_in_seconds"].as_i64()?;
                Some(ts.unwrap_or_else(Utc::now) + chrono::Duration::seconds(secs))
            });
        // Once the window has rolled over the logged percentage is stale.
        let pct = if resets_at.is_some_and(|r| r <= Utc::now()) { 0.0 } else { pct };
        limits.push(LimitBar {
            label: window_label(mins, key),
            percent: pct,
            resets_at,
            window_secs: mins.map(|m| m * 60),
            severity: String::new(),
        });
    }
    if limits.is_empty() {
        return None;
    }
    let credits = {
        let c = &rl["credits"];
        if c.is_null() {
            None
        } else if c["unlimited"].as_bool() == Some(true) {
            Some("unlimited".to_string())
        } else if c["has_credits"].as_bool() == Some(false) {
            Some("none".to_string())
        } else {
            c["balance"]
                .as_str()
                .map(crate::fmt::amount)
                .or_else(|| c["balance"].as_f64().map(|b| crate::fmt::amount(&b.to_string())))
        }
    };
    Some(CodexLimits {
        plan: rl["plan_type"].as_str().map(|p| {
            let mut c = p.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }),
        limits,
        credits,
        reached: rl["rate_limit_reached_type"].as_str().map(|s| s.replace('_', " ")),
        as_of: ts,
        found: true,
    })
}

fn window_label(mins: Option<i64>, key: &str) -> String {
    match mins {
        Some(m) if (295..=305).contains(&m) => "5-hour".into(),
        Some(m) if (10_070..=10_090).contains(&m) => "weekly".into(),
        Some(m) if m % 1440 == 0 => format!("{}-day", m / 1440),
        Some(m) if m % 60 == 0 => format!("{}-hour", m / 60),
        Some(m) => format!("{m}-min"),
        None => key.into(),
    }
}

fn parse_ts(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rate_limits_both_shapes() {
        let v: Value = serde_json::from_str(r#"{"primary":{"used_percent":34.0,"window_minutes":300,"resets_in_seconds":3600},"secondary":{"used_percent":12.5,"window_minutes":10080,"resets_at":4102444800},"plan_type":"plus","credits":{"has_credits":true,"unlimited":false,"balance":"12.50"}}"#).unwrap();
        let l = parse_rate_limits(&v, Some(Utc::now())).unwrap();
        assert_eq!(l.limits.len(), 2);
        assert_eq!(l.limits[0].label, "5-hour");
        assert_eq!(l.limits[1].label, "weekly");
        assert_eq!(l.plan.as_deref(), Some("Plus"));
        assert_eq!(l.credits.as_deref(), Some("12.50"));
        assert!(l.reached.is_none());
    }

    fn proc(ppid: u32, name: &str, cmd: &[&str]) -> super::super::system::ProcInfo {
        super::super::system::ProcInfo {
            ppid,
            name: name.into(),
            cmd: cmd.iter().map(|s| s.to_string()).collect(),
            cpu: 0.0,
            mem: 0,
            start: 0,
        }
    }

    #[test]
    fn only_the_tui_counts_as_a_session() {
        // Codex 0.175 during a shell tool call, as seen on Linux.
        let mut idx = ProcIndex::default();
        for (pid, p) in [
            (1, proc(0, "systemd", &["/usr/lib/systemd/systemd"])),
            (10, proc(1, "codex", &["codex"])),
            (11, proc(1, "codex", &["/x/bin/codex", "app-server", "--listen", "unix://"])),
            (12, proc(10, "codex-code-mode", &["/x/bin/codex-code-mode-host", "--listen"])),
            (13, proc(10, "codex-linux-san", &["/x/codex-linux-sandbox", "--sandbox-policy-cwd"])),
            (14, proc(13, "bwrap", &["bwrap", "--as-pid-1"])),
            (15, proc(14, "codex", &["codex-linux-sandbox", "--sandbox-policy-cwd"])),
            (16, proc(1, "node", &["node", "/n/bin/codex"])),
            (17, proc(16, "codex-x86_64-u", &["/n/codex-x86_64-unknown-linux-musl"])),
            (18, proc(11, "codex", &["codex"])),
        ] {
            idx.procs.insert(pid, p);
        }
        let mut tuis: Vec<u32> = idx
            .procs
            .iter()
            .filter(|(_, i)| is_codex(i) && !has_codex_ancestor(&idx, i.ppid))
            .map(|(&p, _)| p)
            .collect();
        tuis.sort();
        assert_eq!(tuis, [10, 16]);
    }

    #[test]
    fn ingests_token_counts() {
        let mut s = Stats::default();
        s.ingest(br#"{"timestamp":"2026-12-01T10:00:00Z","type":"session_meta","payload":{"id":"abc","cwd":"/x","cli_version":"0.60.0"}}"#);
        s.ingest(br#"{"timestamp":"2026-12-01T10:00:01Z","type":"turn_context","payload":{"model":"gpt-5.1-codex"}}"#);
        s.ingest(br#"{"timestamp":"2026-12-01T10:00:02Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1000,"cached_input_tokens":600,"output_tokens":50,"total_tokens":1050},"last_token_usage":{"input_tokens":900,"output_tokens":40,"total_tokens":940},"model_context_window":272000}}}"#);
        assert_eq!(s.model.as_deref(), Some("gpt-5.1-codex"));
        assert_eq!(s.total.input, 400);
        assert_eq!(s.total.cache_read, 600);
        assert_eq!(s.ctx_tokens, 940);
        assert_eq!(s.ctx_window, 272000);
    }
}
