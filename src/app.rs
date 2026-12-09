//! UI state and input handling.

use std::collections::VecDeque;
use std::sync::mpsc::Sender;
use std::time::Instant;

use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::layout::{Position, Rect};

use crate::collect::{rex, Msg};
use crate::model::*;

pub const HISTORY: usize = 600;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LayoutPref {
    Auto,
    Wide,
    Compact,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Overview,
    Agents,
    Limits,
    System,
}

impl Page {
    pub const ALL: [Page; 4] = [Page::Overview, Page::Agents, Page::Limits, Page::System];
    pub fn title(self) -> &'static str {
        match self {
            Page::Overview => "Overview",
            Page::Agents => "Agents",
            Page::Limits => "Limits",
            Page::System => "System",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit {
    Tab(Page),
    Agent(usize),
    Jump,
    Close,
    Layout,
    Help,
    /// Swallows taps inside a popup so they don't reach what's underneath.
    Absorb,
}

#[derive(Default)]
pub struct History {
    pub v: VecDeque<f64>,
}

impl History {
    pub fn push(&mut self, x: f64) {
        if self.v.len() == HISTORY {
            self.v.pop_front();
        }
        self.v.push_back(x);
    }
    /// The newest `n` samples, oldest first.
    pub fn last(&self, n: usize) -> Vec<f64> {
        let skip = self.v.len().saturating_sub(n);
        self.v.iter().skip(skip).copied().collect()
    }
}

pub struct App {
    pub sys: SystemSnapshot,
    pub have_sys: bool,
    pub cpu_hist: History,
    pub mem_hist: History,
    pub rx_hist: History,
    pub tx_hist: History,
    pub agents: Vec<AgentSession>,
    pub agents_loaded: bool,
    pub claude: ClaudeUsage,
    pub codex: CodexLimits,
    pub rex: RexState,
    pub pref: LayoutPref,
    pub page: Page,
    pub selected: Option<String>,
    pub detail: bool,
    pub help: bool,
    pub braille: bool,
    /// Showing `--demo` data: actions that would touch Rex are simulated.
    pub demo: bool,
    pub notice: Option<(String, Instant)>,
    pub frame: u64,
    pub hits: Vec<(Rect, Hit)>,
    pub quit: bool,
    pub compact_now: bool,
    refresh_usage: Sender<()>,
}

impl App {
    pub fn new(pref: LayoutPref, braille: bool, refresh_usage: Sender<()>) -> Self {
        Self {
            sys: SystemSnapshot::default(),
            have_sys: false,
            cpu_hist: History::default(),
            mem_hist: History::default(),
            rx_hist: History::default(),
            tx_hist: History::default(),
            agents: Vec::new(),
            agents_loaded: false,
            claude: ClaudeUsage::default(),
            codex: CodexLimits::default(),
            rex: RexState::default(),
            pref,
            page: Page::Overview,
            selected: None,
            detail: false,
            help: false,
            braille,
            demo: false,
            notice: None,
            frame: 0,
            hits: Vec::new(),
            quit: false,
            compact_now: false,
            refresh_usage,
        }
    }

    /// Phone-style single-column layout?
    pub fn compact(&self, area: Rect) -> bool {
        match self.pref {
            LayoutPref::Wide => false,
            LayoutPref::Compact => true,
            LayoutPref::Auto => area.width < 100 || area.height < 24 && area.width < 140 || (self.rex.mobile_viewer() && area.width < 130),
        }
    }

    pub fn selected_index(&self) -> Option<usize> {
        let id = self.selected.as_ref()?;
        self.agents.iter().position(|a| &a.id == id)
    }

    pub fn selected_agent(&self) -> Option<&AgentSession> {
        self.selected_index().map(|i| &self.agents[i])
    }

    pub fn notify(&mut self, s: impl Into<String>) {
        self.notice = Some((s.into(), Instant::now()));
    }

    /// Returns true if the screen should be redrawn.
    pub fn handle(&mut self, msg: Msg) -> bool {
        match msg {
            Msg::Local { sys, agents, codex } => {
                self.cpu_hist.push(sys.cpu_total as f64 / 100.0);
                self.mem_hist.push(if sys.mem_total > 0 { sys.mem_used as f64 / sys.mem_total as f64 } else { 0.0 });
                self.rx_hist.push(sys.net_rx_bps);
                self.tx_hist.push(sys.net_tx_bps);
                self.sys = *sys;
                self.have_sys = true;
                self.frame += 1;
                if let Some(mut a) = agents {
                    // Newest first; stable while sessions run.
                    a.sort_by(|x, y| y.started.cmp(&x.started).then(x.pid.cmp(&y.pid)));
                    self.agents = a;
                    self.agents_loaded = true;
                    if self.selected_index().is_none() {
                        self.selected = self.agents.first().map(|a| a.id.clone());
                        if self.agents.is_empty() {
                            self.detail = false;
                        }
                    }
                }
                if let Some(c) = codex {
                    self.codex = c;
                }
                if self.notice.as_ref().is_some_and(|(_, t)| t.elapsed().as_secs() >= 4) {
                    self.notice = None;
                }
                true
            }
            Msg::Usage(u) => {
                self.claude = u;
                true
            }
            Msg::Rex(r) => {
                self.rex = r;
                true
            }
            Msg::Input(ev) => self.input(ev),
        }
    }

    fn input(&mut self, ev: Event) -> bool {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                self.key(k);
                true
            }
            Event::Mouse(m) => match m.kind {
                MouseEventKind::Down(MouseButton::Left) => {
                    let pos = Position::new(m.column, m.row);
                    let hit = self.hits.iter().rev().find(|(r, _)| r.contains(pos)).map(|(_, h)| *h);
                    if let Some(h) = hit {
                        self.click(h);
                    } else if self.detail || self.help {
                        // Tap outside a popup closes it.
                        self.detail = false;
                        self.help = false;
                    }
                    true
                }
                MouseEventKind::ScrollDown => {
                    self.move_sel(1);
                    true
                }
                MouseEventKind::ScrollUp => {
                    self.move_sel(-1);
                    true
                }
                _ => false,
            },
            Event::Resize(..) => true,
            _ => false,
        }
    }

    fn click(&mut self, h: Hit) {
        match h {
            Hit::Tab(p) => {
                self.page = p;
                self.detail = false;
            }
            Hit::Agent(i) => {
                if let Some(a) = self.agents.get(i) {
                    if self.selected.as_ref() == Some(&a.id) {
                        self.detail = true;
                    } else {
                        self.selected = Some(a.id.clone());
                    }
                }
            }
            Hit::Jump => self.jump(),
            Hit::Close => {
                self.detail = false;
                self.help = false;
            }
            Hit::Layout => self.cycle_layout(),
            Hit::Help => self.help = !self.help,
            Hit::Absorb => {}
        }
    }

    fn key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Char('c') if ctrl => self.quit = true,
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Esc => {
                if self.detail || self.help {
                    self.detail = false;
                    self.help = false;
                } else if self.compact_now && self.page != Page::Overview {
                    self.page = Page::Overview;
                }
            }
            KeyCode::Down | KeyCode::Char('j') => self.move_sel(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_sel(-1),
            KeyCode::PageDown => self.move_sel(5),
            KeyCode::PageUp => self.move_sel(-5),
            KeyCode::Home => self.move_sel(-10_000),
            KeyCode::End => self.move_sel(10_000),
            KeyCode::Enter => {
                if self.detail {
                    self.jump();
                } else if self.selected.is_some() {
                    self.detail = true;
                }
            }
            KeyCode::Char('i') | KeyCode::Char(' ') => self.detail = !self.detail && self.selected.is_some(),
            KeyCode::Char('o') => self.jump(),
            KeyCode::Char('r') => {
                let _ = self.refresh_usage.send(());
                self.notify("refreshing plan usage…");
            }
            KeyCode::Char('m') => self.cycle_layout(),
            KeyCode::Char('b') => self.braille = !self.braille,
            KeyCode::Char('?') | KeyCode::Char('h') => self.help = !self.help,
            KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => self.cycle_page(1),
            KeyCode::BackTab | KeyCode::Left => self.cycle_page(-1),
            KeyCode::Char(c @ '1'..='4') => self.page = Page::ALL[(c as u8 - b'1') as usize],
            _ => {}
        }
    }

    fn cycle_page(&mut self, d: i32) {
        let i = Page::ALL.iter().position(|p| *p == self.page).unwrap_or(0) as i32;
        self.page = Page::ALL[(i + d).rem_euclid(4) as usize];
        self.detail = false;
    }

    fn cycle_layout(&mut self) {
        self.pref = match self.pref {
            LayoutPref::Auto => LayoutPref::Compact,
            LayoutPref::Compact => LayoutPref::Wide,
            LayoutPref::Wide => LayoutPref::Auto,
        };
        self.notify(format!("layout: {:?}", self.pref).to_lowercase());
    }

    fn move_sel(&mut self, d: i64) {
        if self.agents.is_empty() {
            return;
        }
        let cur = self.selected_index().unwrap_or(0) as i64;
        let n = (cur + d).clamp(0, self.agents.len() as i64 - 1) as usize;
        self.selected = Some(self.agents[n].id.clone());
    }

    fn jump(&mut self) {
        let Some(a) = self.selected_agent() else { return };
        let name = a.name.clone();
        let Some(block) = a.rex_block.clone() else {
            self.notify(format!("{name} is not running inside Rex"));
            return;
        };
        let Some((sid, wid)) = self.rex.locate(&block).cloned() else {
            self.notify("Rex pane not found (yet)");
            return;
        };
        if self.demo {
            self.detail = false;
            self.notify(format!("demo: would open {name} in Rex"));
            return;
        }
        match rex::jump(&self.rex, &sid, Some(&wid)) {
            Ok(client) => {
                self.detail = false;
                self.notify(format!("opened {name} on {client}"));
            }
            Err(e) => self.notify(format!("rex: {e}")),
        }
    }
}
