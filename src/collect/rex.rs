//! Rex multiplexer: which session/tab each agent runs in, which apps are
//! watching (to detect the Rex mobile app), and jumping an app to a session.

use std::collections::{HashMap, HashSet};
use std::io::BufRead;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::model::{RexClient, RexState};

fn rex(args: &[&str]) -> Option<Value> {
    let out = Command::new("rex")
        .args(["--autostart=false", "--timeout", "3s", "--color", "never"])
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

pub fn in_rex() -> bool {
    std::env::var_os("REX_BLOCK").is_some() || std::env::var("TERM_PROGRAM").is_ok_and(|t| t == "rex")
}

/// Poll Rex. Pane locations change rarely, so the per-session block
/// listings (one CLI call each) are reused from `prev` unless the set of
/// sessions changed or `full` is set.
pub fn collect_with(prev: Option<&RexState>, full: bool) -> RexState {
    let Some(list) = rex(&["api", "call", "session.list"]) else {
        return RexState::default();
    };
    let sessions: Vec<(String, String)> = list["sessions"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    Some((s["session_id"].as_str()?.to_string(), s["label"].as_str().unwrap_or("").to_string()))
                })
                .collect()
        })
        .unwrap_or_default();

    let same_sessions = prev.is_some_and(|p| {
        p.available && p.sessions.len() == sessions.len() && p.sessions.iter().zip(&sessions).all(|(a, b)| a.0 == b.0)
    });
    let mut blocks = HashMap::new();
    if let (false, true, Some(p)) = (full, same_sessions, prev) {
        blocks = p.blocks.clone();
    } else {
        for (sid, _) in &sessions {
            let Some(v) = rex(&["block", "ls", "-s", sid, "--json", "--short=false"]) else { continue };
            for b in v["blocks"].as_array().into_iter().flatten() {
                if let (Some(id), Some(w)) = (b["block_id"].as_str(), b["window_id"].as_str()) {
                    blocks.insert(id.to_string(), (sid.clone(), w.to_string()));
                }
            }
        }
    }

    let clients = rex(&["client", "ls", "--json"])
        .and_then(|v| v["clients"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter(|c| c["connection_state"].as_str().is_none_or(|s| s == "connected"))
        .map(|c| RexClient {
            id: c["client_id"].as_str().unwrap_or("").to_string(),
            label: c["info"]["label"].as_str().unwrap_or("").to_string(),
            platform: c["info"]["platform"].as_str().unwrap_or("other").to_string(),
            kind: c["info"]["kind"].as_str().unwrap_or("").to_string(),
            session_ids: c["session_ids"]
                .as_array()
                .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect())
                .unwrap_or_default(),
        })
        .collect();

    let my_session = std::env::var("REX_BLOCK")
        .ok()
        .and_then(|b| blocks.get(&b).map(|(s, _): &(String, String)| s.clone()));

    RexState { available: true, sessions, blocks, my_session, clients }
}

pub fn collect() -> RexState {
    collect_with(None, true)
}

/// Ask a Rex app to show `session` (and `window`). Prefers the app that is
/// showing this monitor, and the phone over the desktop when both are.
pub fn jump(state: &RexState, session: &str, window: Option<&str>) -> Result<String, String> {
    let mut viewers: Vec<_> = state.viewers().collect();
    if viewers.is_empty() {
        viewers = state.clients.iter().filter(|c| c.kind == "app").collect();
    }
    viewers.sort_by_key(|c| !crate::model::is_mobile_platform(&c.platform));
    let client = viewers.first().ok_or("no Rex app connected")?;
    let mut args = vec![
        "--autostart=false".to_string(),
        "--timeout".into(),
        "3s".into(),
        "-C".into(),
        client.id.clone(),
        "do".into(),
        "session.select".into(),
        format!("session_id={session}"),
    ];
    if let Some(w) = window {
        args.push(format!("window_id={w}"));
    }
    let out = Command::new("rex")
        .args(&args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(if client.label.is_empty() { client.platform.clone() } else { client.label.clone() })
    } else {
        Err(String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("rex failed").to_string())
    }
}

/// What a Rex event means for us.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Trigger {
    /// An app connected, left, or switched sessions (phone detection).
    Clients,
    /// Sessions, tabs or panes changed (agent → session mapping).
    Layout,
}

/// Classify one `rex events --all --json` line. CLI clients (including this
/// monitor's own `rex` calls) and per-pane status chatter are ignored, so
/// polling never feeds itself.
pub fn classify(line: &[u8], apps: &HashSet<String>) -> Option<Trigger> {
    let v: Value = serde_json::from_slice(line).ok()?;
    let ty = v["type"].as_str()?;
    let p = &v["payload"];
    if ty.starts_with("client_") {
        let kind = p["client"]["info"]["kind"].as_str();
        let id = p["client_id"].as_str().or_else(|| p["client"]["client_id"].as_str()).unwrap_or("");
        return match kind {
            Some("cli") => None,
            Some(_) => Some(Trigger::Clients),
            None if apps.contains(id) => Some(Trigger::Clients),
            None => None,
        };
    }
    if ty == "session_event" {
        let inner = p["event"]["type"].as_str().unwrap_or("");
        if inner.starts_with("client_") {
            // A client attaching to / leaving a session. Our own CLI calls do
            // this too, so only apps count (an app switching sessions).
            let id = p["event"]["payload"]["client_id"].as_str().unwrap_or("");
            return apps.contains(id).then_some(Trigger::Clients);
        }
        return (inner != "block_event").then_some(Trigger::Layout);
    }
    if ty.starts_with("session") || ty.starts_with("window") || ty.starts_with("block") {
        return Some(Trigger::Layout);
    }
    None
}

/// Start `rex events --all --json` and forward relevant events. The channel
/// disconnects when the stream ends.
pub fn watch(apps: Arc<Mutex<HashSet<String>>>) -> Option<Receiver<Trigger>> {
    let mut cmd = Command::new("rex");
    cmd.args(["--autostart=false", "events", "--all", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: prctl is async-signal-safe; ends the stream when we exit.
        unsafe {
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
    }
    let mut child = cmd.spawn().ok()?;
    let out = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("rex-events".into())
        .spawn(move || {
            for line in std::io::BufReader::new(out).split(b'\n').map_while(Result::ok) {
                let known = apps.lock().map(|a| a.clone()).unwrap_or_default();
                if let Some(t) = classify(&line, &known) {
                    if tx.send(t).is_err() {
                        break;
                    }
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        })
        .ok()?;
    Some(rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_cli_and_status_chatter() {
        let apps: HashSet<String> = ["client:app1".to_string()].into();
        let cli = br#"{"type":"client_joined","payload":{"client":{"client_id":"client:x","info":{"kind":"cli","platform":"linux"}}}}"#;
        let phone = br#"{"type":"client_joined","payload":{"client":{"client_id":"client:p","info":{"kind":"app","platform":"ios"}}}}"#;
        let left_cli = br#"{"type":"client_left","payload":{"client_id":"client:x"}}"#;
        let left_app = br#"{"type":"client_left","payload":{"client_id":"client:app1"}}"#;
        let status = br#"{"type":"session_event","payload":{"session_id":"s","event":{"type":"block_event","payload":{}}}}"#;
        let window = br#"{"type":"session_event","payload":{"session_id":"s","event":{"type":"window_created","payload":{}}}}"#;
        assert_eq!(classify(cli, &apps), None);
        assert_eq!(classify(phone, &apps), Some(Trigger::Clients));
        assert_eq!(classify(left_cli, &apps), None);
        assert_eq!(classify(left_app, &apps), Some(Trigger::Clients));
        assert_eq!(classify(status, &apps), None);
        assert_eq!(classify(window, &apps), Some(Trigger::Layout));
        assert_eq!(classify(br#"{"type":"session_created","payload":{}}"#, &apps), Some(Trigger::Layout));
        let cli_attach = br#"{"type":"session_event","payload":{"session_id":"s","event":{"type":"client_connected","payload":{"client_id":"client:x"}}}}"#;
        let app_attach = br#"{"type":"session_event","payload":{"session_id":"s","event":{"type":"client_connected","payload":{"client_id":"client:app1"}}}}"#;
        assert_eq!(classify(cli_attach, &apps), None);
        assert_eq!(classify(app_attach, &apps), Some(Trigger::Clients));
    }
}
