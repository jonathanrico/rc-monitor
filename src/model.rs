//! Plain data shared between the collector threads and the UI.

use chrono::{DateTime, Utc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentKind {
    Claude,
    Codex,
}

impl AgentKind {
    pub fn label(self) -> &'static str {
        match self {
            AgentKind::Claude => "claude",
            AgentKind::Codex => "codex",
        }
    }
}

/// Token counters, normalised across providers.
/// `input` excludes cached reads; `cache_write` is Claude-only.
#[derive(Clone, Copy, Debug, Default)]
pub struct TokenUsage {
    pub input: u64,
    pub cache_write: u64,
    pub cache_read: u64,
    pub output: u64,
}

impl TokenUsage {
    pub fn add(&mut self, o: &TokenUsage) {
        self.input += o.input;
        self.cache_write += o.cache_write;
        self.cache_read += o.cache_read;
        self.output += o.output;
    }
    /// Everything the model read, cached or not.
    pub fn read_total(&self) -> u64 {
        self.input + self.cache_write + self.cache_read
    }
}

/// One live agent session (a running Claude Code or Codex process).
#[derive(Clone, Debug)]
pub struct AgentSession {
    pub kind: AgentKind,
    pub pid: u32,
    pub id: String,
    pub name: String,
    pub cwd: String,
    pub model: Option<String>,
    /// "busy", "idle", "waiting", … as reported by the agent ("" if unknown).
    pub status: String,
    pub ctx_tokens: u64,
    pub ctx_window: u64,
    pub usage: TokenUsage,
    pub turns: u32,
    pub started: Option<DateTime<Utc>>,
    pub last_active: Option<DateTime<Utc>>,
    /// CPU % (100 = one core) and RSS of the agent process plus all descendants.
    pub cpu: f32,
    pub mem: u64,
    pub procs: u32,
    pub rex_block: Option<String>,
    pub version: Option<String>,
}

impl AgentSession {
    pub fn ctx_ratio(&self) -> f64 {
        if self.ctx_window == 0 {
            0.0
        } else {
            (self.ctx_tokens as f64 / self.ctx_window as f64).clamp(0.0, 1.0)
        }
    }
    pub fn is_busy(&self) -> bool {
        matches!(self.status.as_str(), "busy" | "running" | "working" | "thinking" | "shell" | "compacting")
    }
}

/// One rate-limit window ("5-hour", "weekly", …).
#[derive(Clone, Debug)]
pub struct LimitBar {
    pub label: String,
    pub percent: f64,
    pub resets_at: Option<DateTime<Utc>>,
    /// Window length, used to draw the "even pace" marker.
    pub window_secs: Option<i64>,
    pub severity: String,
}

impl LimitBar {
    /// Fraction of the window already elapsed (for the pace marker).
    pub fn elapsed_ratio(&self, now: DateTime<Utc>) -> Option<f64> {
        let (r, w) = (self.resets_at?, self.window_secs?);
        if w <= 0 {
            return None;
        }
        let left = (r - now).num_seconds() as f64;
        Some((1.0 - left / w as f64).clamp(0.0, 1.0))
    }
}

/// A limit reset the user holds (Claude Code's `/limit-reset`).
#[derive(Clone, Debug)]
pub struct ResetGrant {
    pub kind: String,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, Default)]
pub enum ResetInfo {
    /// The server didn't include reset data.
    #[default]
    Unknown,
    /// The server declined to say for this client (reason given).
    NotReported(String),
    Available {
        grants: Vec<ResetGrant>,
        cooldown_until: Option<DateTime<Utc>>,
        weekly_resets_at: Option<DateTime<Utc>>,
        at_limit: bool,
        exhausted: Vec<String>,
    },
}

#[derive(Clone, Debug, Default)]
pub enum FetchStatus {
    #[default]
    Loading,
    Ok,
    Disabled,
    NoCredentials,
    Expired,
    Error(String),
}

#[derive(Clone, Debug, Default)]
pub struct ClaudeUsage {
    pub plan: Option<String>,
    pub limits: Vec<LimitBar>,
    pub resets: ResetInfo,
    pub extra: Option<String>,
    pub fetched_at: Option<DateTime<Utc>>,
    pub status: FetchStatus,
}

#[derive(Clone, Debug, Default)]
pub struct CodexLimits {
    pub plan: Option<String>,
    pub limits: Vec<LimitBar>,
    pub credits: Option<String>,
    /// Set when Codex reports a limit has been hit.
    pub reached: Option<String>,
    /// When Codex last recorded these numbers (they come from its session logs).
    pub as_of: Option<DateTime<Utc>>,
    pub found: bool,
}

#[derive(Clone, Debug, Default)]
pub struct TopProc {
    pub name: String,
    pub cpu: f32,
    pub mem: u64,
}

#[derive(Clone, Debug, Default)]
pub struct DiskInfo {
    pub mount: String,
    pub used: u64,
    pub total: u64,
}

#[derive(Clone, Debug, Default)]
pub struct SystemSnapshot {
    pub host: String,
    pub uptime: u64,
    pub load: [f64; 3],
    pub cpu_total: f32,
    pub cpu_cores: Vec<f32>,
    pub cpu_freq_mhz: u64,
    pub cpu_temp: Option<f32>,
    pub cpu_brand: String,
    pub mem_total: u64,
    pub mem_used: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    pub net_rx_bps: f64,
    pub net_tx_bps: f64,
    pub disk_read_bps: f64,
    pub disk_write_bps: f64,
    pub disks: Vec<DiskInfo>,
    pub top: Vec<TopProc>,
    pub nprocs: usize,
}

#[derive(Clone, Debug, Default)]
pub struct RexClient {
    pub id: String,
    pub label: String,
    pub platform: String,
    pub kind: String,
    pub session_ids: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct RexState {
    pub available: bool,
    /// session id -> label
    pub sessions: Vec<(String, String)>,
    /// block id -> (session id, window id)
    pub blocks: std::collections::HashMap<String, (String, String)>,
    pub my_session: Option<String>,
    pub clients: Vec<RexClient>,
}

impl RexState {
    pub fn session_label(&self, id: &str) -> Option<&str> {
        self.sessions.iter().find(|(s, _)| s == id).map(|(_, l)| l.as_str())
    }
    pub fn locate(&self, block: &str) -> Option<&(String, String)> {
        self.blocks.get(block)
    }
    /// Apps (not CLIs) currently showing our session.
    pub fn viewers(&self) -> impl Iterator<Item = &RexClient> {
        let mine = self.my_session.clone();
        self.clients.iter().filter(move |c| {
            c.kind == "app"
                && mine
                    .as_ref()
                    .is_none_or(|m| c.session_ids.iter().any(|s| s == m))
        })
    }
    /// True when the Rex mobile app is attached to the session this monitor runs in.
    pub fn mobile_viewer(&self) -> bool {
        self.viewers().any(|c| is_mobile_platform(&c.platform))
    }
}

pub fn is_mobile_platform(p: &str) -> bool {
    matches!(p, "ios" | "ipados" | "android")
}
