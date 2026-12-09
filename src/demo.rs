//! Made-up data for `--demo`: try the UI (or take screenshots) without real
//! agents, plan credentials or Rex. Nothing here touches the system.

use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::collect::Msg;
use crate::model::*;

const GB: u64 = 1 << 30;

pub struct Demo {
    tick: u64,
    rng: u64,
    start: DateTime<Utc>,
    home: String,
}

impl Demo {
    pub fn new() -> Self {
        Demo {
            tick: 0,
            rng: 0x9e37_79b9_7f4a_7c15,
            start: Utc::now(),
            home: std::env::var("HOME").unwrap_or_else(|_| "/home/dev".into()),
        }
    }

    /// xorshift: deterministic noise in 0..1, so screenshots are reproducible.
    fn noise(&mut self) -> f64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 11) as f64 / (1u64 << 53) as f64
    }

    /// A smooth wave plus jitter, for graphs that look like real load.
    fn wave(&mut self, base: f64, amp: f64, period: f64, phase: f64) -> f64 {
        let t = self.tick as f64;
        let w = (t / period * std::f64::consts::TAU + phase).sin() * 0.6
            + (t / (period * 0.37) * std::f64::consts::TAU + phase * 2.0).sin() * 0.4;
        base + amp * w + (self.noise() - 0.5) * amp * 0.6
    }

    pub fn system(&mut self) -> SystemSnapshot {
        self.tick += 1;
        let cores: Vec<f32> = (0..16)
            .map(|i| {
                let busy = if i % 5 == 0 { 55.0 } else { 18.0 };
                self.wave(busy, 22.0, 40.0 + i as f64 * 3.0, i as f64).clamp(1.0, 100.0) as f32
            })
            .collect();
        let cpu_total = cores.iter().sum::<f32>() / cores.len() as f32;
        let mem_used = (self.wave(24.5, 1.2, 90.0, 0.3) * GB as f64) as u64;
        let net_rx_bps = self.wave(420_000.0, 380_000.0, 25.0, 1.0).max(2_000.0);
        let net_tx_bps = self.wave(90_000.0, 80_000.0, 31.0, 2.0).max(1_000.0);
        let disk_read_bps = self.wave(2_400_000.0, 2_000_000.0, 17.0, 0.5).max(0.0);
        let disk_write_bps = self.wave(1_100_000.0, 1_000_000.0, 23.0, 1.5).max(0.0);
        let temp = self.wave(54.0, 4.0, 60.0, 0.0) as f32;
        let mut top = vec![
            TopProc { name: "cargo".into(), cpu: self.wave(310.0, 60.0, 12.0, 0.0) as f32, mem: 2 * GB },
            TopProc { name: "rust-analyzer".into(), cpu: self.wave(95.0, 30.0, 20.0, 1.0) as f32, mem: 3 * GB },
            TopProc { name: "claude".into(), cpu: self.wave(28.0, 12.0, 9.0, 2.0) as f32, mem: 540 << 20 },
            TopProc { name: "node".into(), cpu: self.wave(22.0, 10.0, 14.0, 3.0) as f32, mem: 810 << 20 },
            TopProc { name: "codex".into(), cpu: self.wave(14.0, 8.0, 11.0, 4.0) as f32, mem: 260 << 20 },
            TopProc { name: "firefox".into(), cpu: self.wave(9.0, 5.0, 30.0, 5.0) as f32, mem: 4 * GB },
            TopProc { name: "postgres".into(), cpu: self.wave(4.0, 3.0, 18.0, 6.0) as f32, mem: 380 << 20 },
            TopProc { name: "rc-monitor".into(), cpu: 1.2, mem: 24 << 20 },
        ];
        top.iter_mut().for_each(|p| p.cpu = p.cpu.max(0.1));
        top.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
        SystemSnapshot {
            host: "workstation".into(),
            uptime: 3 * 86_400 + 5 * 3_600 + 12 * 60 + self.tick,
            load: [cpu_total as f64 / 6.0, 2.41, 2.08],
            cpu_total,
            cpu_cores: cores,
            cpu_freq_mhz: 4_350,
            cpu_temp: Some(temp),
            cpu_brand: "AMD Ryzen 9 7950X 16-Core Processor".into(),
            mem_total: 64 * GB,
            mem_used,
            swap_total: 8 * GB,
            swap_used: 0,
            net_rx_bps,
            net_tx_bps,
            disk_read_bps,
            disk_write_bps,
            disks: vec![
                DiskInfo { mount: "/".into(), used: 612 * GB, total: 1_862 * GB },
                DiskInfo { mount: "/data".into(), used: 2_950 * GB, total: 3_726 * GB },
            ],
            top,
            nprocs: 512,
        }
    }

    fn ago(&self, mins: i64) -> Option<DateTime<Utc>> {
        Some(self.start - chrono::Duration::minutes(mins))
    }

    pub fn agents(&self) -> Vec<AgentSession> {
        let spin = (self.tick % 7) as u64;
        let mk = |kind, pid, name: &str, model: &str, status: &str, ctx: u64, win: u64, tok: (u64, u64, u64), turns, started, active, cpu, mem_mb: u64, block: &str| AgentSession {
            kind,
            pid,
            id: format!("demo-{pid}"),
            name: name.into(),
            cwd: format!("{}/code/{name}", self.home),
            model: Some(model.into()),
            status: status.into(),
            ctx_tokens: ctx,
            ctx_window: win,
            usage: TokenUsage { input: tok.0, cache_write: tok.0 / 3, cache_read: tok.1, output: tok.2 },
            turns,
            started: self.ago(started),
            last_active: self.ago(active),
            cpu,
            mem: mem_mb << 20,
            procs: 3,
            rex_block: Some(block.into()),
            version: None,
        };
        use AgentKind::*;
        vec![
            mk(Claude, 41_022, "api-gateway", "claude-opus-5-5", "busy", 412_000 + spin * 900, 1_000_000, (182_000, 9_400_000, 96_000), 64, 95, 0, 31.0, 540, "b1"),
            mk(Codex, 41_388, "billing-service", "gpt-5.1-codex", "busy", 131_000, 272_000, (240_000, 3_100_000, 41_000), 27, 70, 0, 18.0, 260, "b2"),
            mk(Claude, 40_715, "web-dashboard", "claude-sonnet-5-5", "idle", 188_000, 1_000_000, (96_000, 4_800_000, 52_000), 38, 140, 4, 0.4, 410, "b3"),
            mk(Claude, 39_904, "infra", "claude-fable-5-2", "waiting", 740_000, 1_000_000, (260_000, 15_200_000, 130_000), 91, 260, 12, 0.2, 620, "b4"),
            mk(Codex, 39_210, "mobile-app", "gpt-5.1-codex", "idle", 52_000, 272_000, (61_000, 820_000, 12_000), 9, 310, 38, 0.1, 190, "b5"),
            mk(Claude, 38_551, "docs-site", "claude-haiku-5-5", "idle", 24_000, 200_000, (18_000, 410_000, 9_000), 6, 420, 75, 0.1, 230, "b6"),
        ]
    }

    pub fn claude(&self) -> ClaudeUsage {
        let now = Utc::now();
        let h = |hours: i64, mins: i64| Some(now + chrono::Duration::hours(hours) + chrono::Duration::minutes(mins));
        ClaudeUsage {
            plan: Some("Max 5x".into()),
            limits: vec![
                LimitBar { label: "5-hour".into(), percent: 42.0, resets_at: h(2, 12), window_secs: Some(5 * 3600), severity: "normal".into() },
                LimitBar { label: "weekly".into(), percent: 61.0, resets_at: h(51, 0), window_secs: Some(7 * 86_400), severity: "normal".into() },
                LimitBar { label: "weekly Fable".into(), percent: 18.0, resets_at: h(51, 0), window_secs: Some(7 * 86_400), severity: "normal".into() },
            ],
            resets: ResetInfo::Available {
                grants: vec![ResetGrant { kind: "five_hour".into(), expires_at: h(6 * 24, 0) }],
                cooldown_until: None,
                weekly_resets_at: h(51, 0),
                at_limit: false,
                exhausted: vec![],
            },
            extra: None,
            fetched_at: Some(now - chrono::Duration::seconds(40)),
            status: FetchStatus::Ok,
        }
    }

    pub fn codex(&self) -> CodexLimits {
        let now = Utc::now();
        CodexLimits {
            plan: Some("Pro".into()),
            limits: vec![
                LimitBar { label: "5-hour".into(), percent: 23.0, resets_at: Some(now + chrono::Duration::minutes(161)), window_secs: Some(5 * 3600), severity: String::new() },
                LimitBar { label: "weekly".into(), percent: 37.0, resets_at: Some(now + chrono::Duration::hours(88)), window_secs: Some(7 * 86_400), severity: String::new() },
            ],
            credits: Some("1,250.00".into()),
            reached: None,
            as_of: Some(now - chrono::Duration::minutes(2)),
            found: true,
        }
    }

    pub fn rex(&self) -> RexState {
        let sessions = [("s1", "backend"), ("s2", "frontend"), ("s3", "ops"), ("s0", "monitor")];
        let blocks = [("b1", "s1"), ("b2", "s1"), ("b3", "s2"), ("b4", "s3"), ("b5", "s2"), ("b6", "s2")];
        let app = |id: &str, label: &str, platform: &str| RexClient {
            id: id.into(),
            label: label.into(),
            platform: platform.into(),
            kind: "app".into(),
            session_ids: vec!["s0".into()],
        };
        RexState {
            available: true,
            sessions: sessions.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
            blocks: blocks.iter().map(|(b, s)| (b.to_string(), (s.to_string(), format!("w-{b}")))).collect(),
            my_session: Some("s0".into()),
            clients: vec![app("c1", "Laptop", "macos"), app("c2", "iPhone", "ios")],
        }
    }
}

/// Feed demo data to the UI on the same schedule as the real collectors.
pub fn spawn(tx: Sender<Msg>, interval: Duration) {
    thread::Builder::new()
        .name("demo".into())
        .spawn(move || {
            let mut d = Demo::new();
            // Pre-fill the graphs so they don't start empty.
            for _ in 0..240 {
                let sys = d.system();
                if tx.send(Msg::Local { sys: Box::new(sys), agents: None, codex: None }).is_err() {
                    return;
                }
            }
            let _ = tx.send(Msg::Usage(d.claude()));
            let _ = tx.send(Msg::Rex(d.rex()));
            loop {
                let sys = d.system();
                let msg = Msg::Local { sys: Box::new(sys), agents: Some(d.agents()), codex: Some(d.codex()) };
                if tx.send(msg).is_err() {
                    return;
                }
                thread::sleep(interval);
            }
        })
        .expect("spawn demo feed");
}
