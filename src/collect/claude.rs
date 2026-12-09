//! Live Claude Code sessions.
//!
//! Claude Code writes `~/.claude/sessions/<pid>.json` for each running session
//! (cwd, session id, name, busy/idle). Per-turn model and token usage come from
//! the transcript `~/.claude/projects/<sanitised cwd>/<session id>.jsonl`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, TimeZone, Utc};
use serde::Deserialize;

use super::system::ProcIndex;
use super::tail::{contains, JsonlTail, Poll};
use crate::model::{AgentKind, AgentSession, TokenUsage};

pub fn config_dir() -> PathBuf {
    if let Ok(d) = std::env::var("CLAUDE_CONFIG_DIR") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".claude")
}

/// Context window by model id. Every current model has 1M; Haiku 4.5 and
/// the Claude 3 / early Claude 4 models have 200K.
pub fn context_window(model: &str) -> u64 {
    if model.contains("[1m]") {
        return 1_000_000;
    }
    const SMALL: [&str; 9] = [
        "claude-3",
        "claude-haiku-4",
        "claude-opus-4-0",
        "claude-opus-4-1",
        "claude-opus-4-5",
        "claude-opus-4-2", // claude-opus-4-20250514
        "claude-sonnet-4-0",
        "claude-sonnet-4-5",
        "claude-sonnet-4-2", // claude-sonnet-4-20250514
    ];
    if SMALL.iter().any(|p| model.starts_with(p)) { 200_000 } else { 1_000_000 }
}

#[derive(Deserialize)]
struct SessionFile {
    pid: u32,
    #[serde(rename = "sessionId")]
    session_id: String,
    #[serde(default)]
    cwd: String,
    #[serde(rename = "startedAt")]
    started_at: Option<i64>,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    name: String,
    version: Option<String>,
    #[serde(rename = "updatedAt")]
    updated_at: Option<i64>,
}

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    ty: Option<String>,
    message: Option<Msg>,
    timestamp: Option<String>,
    #[serde(rename = "isSidechain", default)]
    sidechain: bool,
}

#[derive(Deserialize)]
struct Msg {
    id: Option<String>,
    model: Option<String>,
    usage: Option<Usage>,
}

#[derive(Deserialize, Default)]
struct Usage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    cache_creation_input_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
}

impl Usage {
    fn to_tokens(&self) -> TokenUsage {
        TokenUsage {
            input: self.input_tokens,
            cache_write: self.cache_creation_input_tokens,
            cache_read: self.cache_read_input_tokens,
            output: self.output_tokens,
        }
    }
}

#[derive(Default)]
struct Stats {
    model: Option<String>,
    ctx_tokens: u64,
    committed: TokenUsage,
    /// Usage of the newest message; Claude Code writes one line per content
    /// block, all carrying the same message id and usage, so a message is
    /// counted once, when the next id appears.
    pending: TokenUsage,
    pending_id: Option<String>,
    turns: u32,
    last_ts: Option<DateTime<Utc>>,
}

impl Stats {
    fn ingest(&mut self, raw: &[u8]) {
        if !contains(raw, b"\"usage\"") || !contains(raw, b"\"assistant\"") {
            return;
        }
        let Ok(l) = serde_json::from_slice::<Line>(raw) else { return };
        if l.ty.as_deref() != Some("assistant") || l.sidechain {
            return;
        }
        let Some(m) = l.message else { return };
        let Some(u) = m.usage else { return };
        if let Some(model) = m.model.as_deref() {
            if model.starts_with('<') {
                return; // "<synthetic>" placeholder messages
            }
            self.model = Some(model.to_string());
        }
        let t = u.to_tokens();
        if m.id.is_some() && m.id == self.pending_id {
            self.pending = t;
        } else {
            self.committed.add(&self.pending);
            self.pending = t;
            self.pending_id = m.id;
            self.turns += 1;
        }
        self.ctx_tokens = t.read_total() + t.output;
        if let Some(ts) = l.timestamp.and_then(|s| DateTime::parse_from_rfc3339(&s).ok()) {
            self.last_ts = Some(ts.with_timezone(&Utc));
        }
    }

    fn total(&self) -> TokenUsage {
        let mut t = self.committed;
        t.add(&self.pending);
        t
    }
}

struct Transcript {
    tail: JsonlTail,
    stats: Stats,
}

pub struct ClaudeCollector {
    dir: PathBuf,
    transcripts: HashMap<String, Transcript>,
    rex_blocks: HashMap<u32, Option<String>>,
}

impl ClaudeCollector {
    pub fn new() -> Self {
        Self { dir: config_dir(), transcripts: HashMap::new(), rex_blocks: HashMap::new() }
    }

    pub fn scan(&mut self, procs: &ProcIndex) -> Vec<AgentSession> {
        let mut out = Vec::new();
        let mut live = HashSet::new();
        let Ok(rd) = std::fs::read_dir(self.dir.join("sessions")) else {
            return out;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("json") {
                continue;
            }
            let Ok(bytes) = std::fs::read(&p) else { continue };
            let Ok(s) = serde_json::from_slice::<SessionFile>(&bytes) else { continue };
            // The file outlives a crashed process; require a live claude process.
            let Some(info) = procs.get(s.pid) else { continue };
            let looks_like_claude = info.name.contains("claude")
                || info.cmd.iter().any(|c| c.contains("claude"));
            if !looks_like_claude {
                continue;
            }
            live.insert(s.session_id.clone());
            let tr = self.transcripts.entry(s.session_id.clone()).or_insert_with(|| Transcript {
                tail: JsonlTail::new(find_transcript(&self.dir, &s.cwd, &s.session_id)),
                stats: Stats::default(),
            });
            if !tr.tail.path.exists() {
                tr.tail = JsonlTail::new(find_transcript(&self.dir, &s.cwd, &s.session_id));
            }
            if tr.tail.check_reset() {
                tr.stats = Stats::default();
            }
            let stats = &mut tr.stats;
            if let Poll::Missing = tr.tail.poll(|l| stats.ingest(l)) {
                // No transcript yet (session has not answered anything).
            }

            let (cpu, mem, n) = procs.tree(s.pid);
            let rex_block = self
                .rex_blocks
                .entry(s.pid)
                .or_insert_with(|| read_rex_block(s.pid))
                .clone();
            let model = tr.stats.model.clone();
            let updated = s.updated_at.and_then(ms_to_dt);
            out.push(AgentSession {
                kind: AgentKind::Claude,
                pid: s.pid,
                id: s.session_id,
                name: if s.name.is_empty() { short_dir(&s.cwd) } else { s.name },
                cwd: s.cwd,
                ctx_window: model.as_deref().map(context_window).unwrap_or(1_000_000),
                model,
                status: if s.kind == "interactive" || s.kind.is_empty() {
                    s.status
                } else {
                    format!("{} {}", s.kind, s.status).trim().to_string()
                },
                ctx_tokens: tr.stats.ctx_tokens,
                usage: tr.stats.total(),
                turns: tr.stats.turns,
                started: s.started_at.and_then(ms_to_dt),
                last_active: tr.stats.last_ts.max(updated),
                cpu,
                mem,
                procs: n,
                rex_block,
                version: s.version,
            });
        }
        self.transcripts.retain(|k, _| live.contains(k));
        let pids: HashSet<u32> = out.iter().map(|a| a.pid).collect();
        self.rex_blocks.retain(|k, _| pids.contains(k));
        out
    }
}

fn ms_to_dt(ms: i64) -> Option<DateTime<Utc>> {
    Utc.timestamp_millis_opt(ms).single()
}

fn short_dir(cwd: &str) -> String {
    Path::new(cwd).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| cwd.to_string())
}

/// Claude Code stores a transcript under the cwd with every non-alphanumeric
/// character replaced by '-'. Fall back to searching all project folders.
fn find_transcript(dir: &Path, cwd: &str, sid: &str) -> PathBuf {
    let projects = dir.join("projects");
    let sanitised: String = cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let direct = projects.join(&sanitised).join(format!("{sid}.jsonl"));
    if direct.exists() {
        return direct;
    }
    if let Ok(rd) = std::fs::read_dir(&projects) {
        for e in rd.flatten() {
            let p = e.path().join(format!("{sid}.jsonl"));
            if p.exists() {
                return p;
            }
        }
    }
    direct
}

/// Which Rex pane an agent runs in, from its environment (Linux only).
pub fn read_rex_block(pid: u32) -> Option<String> {
    let env = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    env.split(|&b| b == 0)
        .find_map(|kv| kv.strip_prefix(b"REX_BLOCK="))
        .map(|v| String::from_utf8_lossy(v).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedupes_message_lines_and_tracks_context() {
        let mut s = Stats::default();
        let l1 = br#"{"type":"assistant","timestamp":"2026-12-09T03:20:58.764Z","message":{"id":"m1","model":"claude-opus-5-5","usage":{"input_tokens":2,"cache_creation_input_tokens":100,"cache_read_input_tokens":1000,"output_tokens":5}}}"#;
        let l1b = br#"{"type":"assistant","message":{"id":"m1","model":"claude-opus-5-5","usage":{"input_tokens":2,"cache_creation_input_tokens":100,"cache_read_input_tokens":1000,"output_tokens":50}}}"#;
        let l2 = br#"{"type":"assistant","message":{"id":"m2","model":"claude-opus-5-5","usage":{"input_tokens":1,"cache_creation_input_tokens":0,"cache_read_input_tokens":1200,"output_tokens":7}}}"#;
        s.ingest(l1);
        s.ingest(l1b);
        s.ingest(l2);
        assert_eq!(s.turns, 2);
        let t = s.total();
        assert_eq!(t.output, 57);
        assert_eq!(t.cache_read, 2200);
        assert_eq!(s.ctx_tokens, 1208);
        assert_eq!(s.model.as_deref(), Some("claude-opus-5-5"));
    }

    #[test]
    fn windows() {
        assert_eq!(context_window("claude-opus-5-5"), 1_000_000);
        assert_eq!(context_window("claude-haiku-4-5"), 200_000);
        assert_eq!(context_window("claude-sonnet-4-5-20250929"), 200_000);
        assert_eq!(context_window("claude-sonnet-4-6"), 1_000_000);
    }
}
