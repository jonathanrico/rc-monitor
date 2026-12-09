//! Background collectors. Each runs on its own thread and sends results to
//! the UI over a channel, so the UI thread never blocks on disk or network.

pub mod claude;
pub mod codex;
#[cfg(target_os = "linux")]
pub mod procfs;
pub mod rex;
pub mod system;
pub mod tail;
pub mod usage;

#[cfg(not(target_os = "linux"))]
pub fn procfs_skip_iface(name: &str) -> bool {
    name == "lo" || name.starts_with("lo0") || name.starts_with("docker") || name.starts_with("veth") || name.starts_with("br-")
}

use std::sync::mpsc::{Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::model::{AgentSession, ClaudeUsage, CodexLimits, RexState, SystemSnapshot};

pub enum Msg {
    Input(ratatui::crossterm::event::Event),
    Local {
        sys: Box<SystemSnapshot>,
        agents: Option<Vec<AgentSession>>,
        codex: Option<CodexLimits>,
    },
    Usage(ClaudeUsage),
    Rex(RexState),
}

/// Every live Claude and Codex session. When one agent runs inside another's
/// process tree, the outer one's CPU and memory leave the inner tree out, so
/// nothing is counted twice.
pub fn scan_agents(
    claude: &mut claude::ClaudeCollector,
    codex: &mut codex::CodexCollector,
    procs: &system::ProcIndex,
) -> (Vec<AgentSession>, CodexLimits) {
    let mut agents = claude.scan(procs);
    let (c, limits) = codex.scan(procs);
    agents.extend(c);
    if agents.len() > 1 {
        let roots: std::collections::HashSet<u32> = agents.iter().map(|a| a.pid).collect();
        for a in &mut agents {
            (a.cpu, a.mem, a.procs) = procs.tree_excluding(a.pid, &roots);
        }
    }
    (agents, limits)
}

pub struct Config {
    pub interval: Duration,
    pub usage_interval: Duration,
    pub usage: bool,
}

/// System every tick; agents and Codex limits every other tick (at least 1s apart).
pub fn spawn_local(tx: Sender<Msg>, cfg: &Config) {
    let interval = cfg.interval;
    thread::Builder::new()
        .name("local".into())
        .spawn(move || {
            let mut sys = system::SystemCollector::new();
            let mut claude = claude::ClaudeCollector::new();
            let mut codex = codex::CodexCollector::new();
            let mut last_agents: Option<Instant> = None;
            // CPU usage needs two samples; take the baseline now.
            sys.sample();
            thread::sleep(Duration::from_millis(250));
            loop {
                let start = Instant::now();
                let (snap, procs) = sys.sample();
                let due = last_agents.is_none_or(|t| t.elapsed() >= interval.max(Duration::from_secs(2)) - Duration::from_millis(50));
                let (agents, limits) = if due {
                    last_agents = Some(Instant::now());
                    let (a, l) = scan_agents(&mut claude, &mut codex, &procs);
                    (Some(a), Some(l))
                } else {
                    (None, None)
                };
                if tx.send(Msg::Local { sys: Box::new(snap), agents, codex: limits }).is_err() {
                    return;
                }
                thread::sleep(interval.saturating_sub(start.elapsed()));
            }
        })
        .expect("spawn local collector");
}

/// Subscription usage; `refresh` forces an early fetch.
pub fn spawn_usage(tx: Sender<Msg>, refresh: Receiver<()>, cfg: &Config) {
    if !cfg.usage {
        let _ = tx.send(Msg::Usage(ClaudeUsage { status: crate::model::FetchStatus::Disabled, ..Default::default() }));
        return;
    }
    let interval = cfg.usage_interval;
    thread::Builder::new()
        .name("usage".into())
        .spawn(move || {
            let mut client = usage::UsageClient::new();
            loop {
                let (u, wait) = client.fetch(interval);
                if tx.send(Msg::Usage(u)).is_err() {
                    return;
                }
                match refresh.recv_timeout(wait) {
                    Ok(()) => while refresh.try_recv().is_ok() {},
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(_) => return,
                }
            }
        })
        .expect("spawn usage collector");
}

/// Rex state, refreshed when `rex events` reports an app or layout change,
/// with a slow safety poll. Falls back to polling if the event stream fails.
pub fn spawn_rex(tx: Sender<Msg>) {
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};
    use std::sync::mpsc::RecvTimeoutError;
    thread::Builder::new()
        .name("rex".into())
        .spawn(move || {
            let apps = Arc::new(Mutex::new(HashSet::<String>::new()));
            let mut events = rex::watch(apps.clone());
            let mut last_watch_try = Instant::now();
            let mut prev: Option<RexState> = None;
            let mut full = true;
            let mut last_full = Instant::now();
            let mut last_collect: Option<Instant> = None;
            loop {
                // Never refresh more than once every 2s, whatever the events say.
                if let Some(t) = last_collect {
                    thread::sleep(Duration::from_secs(2).saturating_sub(t.elapsed()));
                }
                last_collect = Some(Instant::now());
                let s = rex::collect_with(prev.as_ref(), full || last_full.elapsed() >= Duration::from_secs(120));
                if full || prev.as_ref().is_none_or(|p| p.sessions.len() != s.sessions.len()) {
                    last_full = Instant::now();
                }
                if let Ok(mut a) = apps.lock() {
                    *a = s.clients.iter().filter(|c| c.kind != "cli").map(|c| c.id.clone()).collect();
                }
                let available = s.available;
                if tx.send(Msg::Rex(s.clone())).is_err() {
                    return;
                }
                prev = Some(s);
                full = false;

                if events.is_none() && available && last_watch_try.elapsed() >= Duration::from_secs(60) {
                    events = rex::watch(apps.clone());
                    last_watch_try = Instant::now();
                }
                match &events {
                    Some(rx) => match rx.recv_timeout(Duration::from_secs(60)) {
                        Ok(t) => {
                            // Debounce bursts (an app attaching emits several events).
                            thread::sleep(Duration::from_millis(250));
                            full = t == rex::Trigger::Layout;
                            while let Ok(t) = rx.try_recv() {
                                full |= t == rex::Trigger::Layout;
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => events = None,
                    },
                    None => thread::sleep(Duration::from_secs(if available { 10 } else { 30 })),
                }
            }
        })
        .expect("spawn rex collector");
}

pub fn spawn_input(tx: Sender<Msg>) {
    thread::Builder::new()
        .name("input".into())
        .spawn(move || {
            while let Ok(ev) = ratatui::crossterm::event::read() {
                if tx.send(Msg::Input(ev)).is_err() {
                    return;
                }
            }
        })
        .expect("spawn input reader");
}
