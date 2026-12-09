//! rc-monitor: a btop-style terminal monitor for system resources, running
//! Claude Code / Codex agent sessions, and their plan limits.

mod app;
mod collect;
mod demo;
mod fmt;
mod model;
mod svg;
mod ui;

use std::io::Write;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::Result;

use app::{App, LayoutPref};
use collect::Msg;

const HELP: &str = "\
rc-monitor — system, agent sessions and Claude/Codex plan limits

USAGE: rc-monitor [OPTIONS]
       rc-monitor update        install the latest release over this binary

OPTIONS:
  -i, --interval <SECS>     refresh interval for system/agents (default 1)
  -u, --usage-interval <S>  Claude plan usage poll interval (default 120, min 30)
      --no-usage            don't call the Claude usage endpoint
  -c, --compact             force the phone layout
  -w, --wide                force the desktop layout
      --blocks              block graphs instead of braille (for fonts without braille)
      --no-mouse            don't capture mouse/touch input
      --page <NAME>         start on overview|agents|limits|system (compact layout)
      --demo                show made-up data (try it out, or take screenshots)
      --dump                print one snapshot as text and exit
      --preview <COLSxROWS> render one frame as plain text at that size and exit
      --svg <FILE>          with --preview: write the frame as an SVG image
  -h, --help                show this help
  -V, --version             show version

KEYS: ↑↓ select · ⏎ details · o open in Rex · r refresh · m layout · b graphs · ? help · q quit
";

struct Args {
    interval: f64,
    usage_interval: u64,
    usage: bool,
    pref: LayoutPref,
    braille: bool,
    mouse: bool,
    dump: bool,
    preview: Option<(u16, u16)>,
    svg: Option<String>,
    demo: bool,
    page: app::Page,
}

fn parse_args() -> Result<Args> {
    let mut a = Args {
        interval: 1.0,
        usage_interval: 120,
        usage: true,
        pref: LayoutPref::Auto,
        braille: true,
        mouse: true,
        dump: false,
        preview: None,
        svg: None,
        demo: false,
        page: app::Page::Overview,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "update" | "--update" => std::process::exit(update()),
            "-i" | "--interval" => a.interval = it.next().ok_or_else(|| anyhow::anyhow!("--interval needs a value"))?.parse()?,
            "-u" | "--usage-interval" => {
                a.usage_interval = it.next().ok_or_else(|| anyhow::anyhow!("--usage-interval needs a value"))?.parse()?
            }
            "--no-usage" => a.usage = false,
            "-c" | "--compact" => a.pref = LayoutPref::Compact,
            "-w" | "--wide" => a.pref = LayoutPref::Wide,
            "--blocks" => a.braille = false,
            "--no-mouse" => a.mouse = false,
            "--dump" => a.dump = true,
            "--demo" => a.demo = true,
            "--svg" => a.svg = Some(it.next().ok_or_else(|| anyhow::anyhow!("--svg needs a file name"))?),
            "--preview" => {
                let v = it.next().ok_or_else(|| anyhow::anyhow!("--preview needs COLSxROWS"))?;
                let (c, r) = v.split_once('x').ok_or_else(|| anyhow::anyhow!("--preview needs COLSxROWS, e.g. 48x36"))?;
                a.preview = Some((c.parse()?, r.parse()?));
            }
            "--page" => {
                let v = it.next().ok_or_else(|| anyhow::anyhow!("--page needs a name"))?;
                a.page = app::Page::ALL
                    .into_iter()
                    .find(|p| p.title().eq_ignore_ascii_case(&v))
                    .ok_or_else(|| anyhow::anyhow!("unknown page {v}"))?;
            }
            "-h" | "--help" => {
                print!("{HELP}");
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("rc-monitor {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            other => anyhow::bail!("unknown option {other} (see --help)"),
        }
    }
    a.interval = a.interval.clamp(0.25, 60.0);
    a.usage_interval = a.usage_interval.max(30);
    Ok(a)
}

fn main() -> Result<()> {
    let args = parse_args()?;
    let cfg = collect::Config {
        interval: Duration::from_secs_f64(args.interval),
        usage_interval: Duration::from_secs(args.usage_interval),
        usage: args.usage,
    };
    if args.dump {
        return dump(&cfg);
    }
    if let Some(size) = args.preview {
        return preview(&cfg, &args, size);
    }

    let (tx, rx) = mpsc::channel::<Msg>();
    let (refresh_tx, refresh_rx) = mpsc::channel::<()>();
    if args.demo {
        demo::spawn(tx.clone(), cfg.interval);
    } else {
        collect::spawn_local(tx.clone(), &cfg);
        collect::spawn_usage(tx.clone(), refresh_rx, &cfg);
        if collect::rex::in_rex() || which("rex") {
            collect::spawn_rex(tx.clone());
        }
    }

    let mut terminal = ratatui::init();
    if args.mouse {
        // Clicks and wheel only (no motion reporting), in SGR encoding.
        let mut out = std::io::stdout();
        let _ = out.write_all(b"\x1b[?1000h\x1b[?1006h");
        let _ = out.flush();
    }
    collect::spawn_input(tx.clone());
    drop(tx);

    let mut app = App::new(args.pref, args.braille, refresh_tx);
    app.page = args.page;
    app.demo = args.demo;
    let result = (|| -> Result<()> {
        terminal.draw(|f| ui::draw(f, &mut app))?;
        while let Ok(msg) = rx.recv() {
            let mut dirty = app.handle(msg);
            // Coalesce bursts (e.g. key repeat) into one frame.
            while let Ok(m) = rx.try_recv() {
                dirty |= app.handle(m);
            }
            if app.quit {
                break;
            }
            if dirty {
                terminal.draw(|f| ui::draw(f, &mut app))?;
            }
        }
        Ok(())
    })();

    if args.mouse {
        let mut out = std::io::stdout();
        let _ = out.write_all(b"\x1b[?1006l\x1b[?1000l");
        let _ = out.flush();
    }
    ratatui::restore();
    result
}

/// Re-run install.sh from the repo, installing the latest release over this
/// binary. GITHUB_TOKEN is used if set (for a private fork).
fn update() -> i32 {
    const REPO: &str = "jonathanrico/rc-monitor";
    // Install where this command was found, not where a symlink points.
    let argv0 = std::env::args().next().unwrap_or_default();
    let here = if argv0.contains('/') {
        std::path::PathBuf::from(&argv0)
    } else {
        std::env::var_os("PATH")
            .and_then(|p| std::env::split_paths(&p).map(|d| d.join(&argv0)).find(|f| f.is_file()))
            .unwrap_or_else(|| std::env::current_exe().unwrap_or_default())
    };
    let dir = here.parent().map(|d| d.to_path_buf()).unwrap_or_default();
    let repo = std::env::var("RC_MONITOR_REPO").unwrap_or_else(|_| REPO.into());
    let fetch = if std::env::var_os("GITHUB_TOKEN").or_else(|| std::env::var_os("GH_TOKEN")).is_some() {
        format!(
            "curl -fsSL -H \"Authorization: Bearer ${{GITHUB_TOKEN:-$GH_TOKEN}}\" \
             -H 'Accept: application/vnd.github.raw' https://api.github.com/repos/{repo}/contents/install.sh"
        )
    } else {
        format!("curl -fsSL https://raw.githubusercontent.com/{repo}/main/install.sh")
    };
    println!("rc-monitor {}: updating {}", env!("CARGO_PKG_VERSION"), dir.join("rc-monitor").display());
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("s=$({fetch}) || exit 1; printf '%s\\n' \"$s\" | sh"))
        .env("RC_MONITOR_BIN_DIR", &dir)
        .status();
    match status {
        Ok(s) if s.success() => 0,
        Ok(_) => {
            eprintln!("rc-monitor: update failed");
            1
        }
        Err(e) => {
            eprintln!("rc-monitor: could not run sh: {e}");
            1
        }
    }
}

fn which(bin: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
        .unwrap_or(false)
}

/// Collect for a moment, render one frame off-screen, print it as text.
fn preview(cfg: &collect::Config, args: &Args, (w, h): (u16, u16)) -> Result<()> {
    let (refresh_tx, _keep) = mpsc::channel();
    let mut app = App::new(args.pref, args.braille, refresh_tx);
    app.page = args.page;
    app.demo = args.demo;
    if args.demo {
        let mut d = demo::Demo::new();
        for _ in 0..240 {
            let sys = d.system();
            app.handle(Msg::Local { sys: Box::new(sys), agents: None, codex: None });
        }
        let sys = d.system();
        app.handle(Msg::Local { sys: Box::new(sys), agents: Some(d.agents()), codex: Some(d.codex()) });
        app.handle(Msg::Usage(d.claude()));
        app.handle(Msg::Rex(d.rex()));
        return render_preview(&mut app, args, (w, h));
    }
    let mut sys = collect::system::SystemCollector::new();
    let mut claude = collect::claude::ClaudeCollector::new();
    let mut codex = collect::codex::CodexCollector::new();
    sys.sample();
    for i in 0..16 {
        std::thread::sleep(Duration::from_millis(120));
        let (s, procs) = sys.sample();
        let (agents, limits) = if i == 15 {
            let mut a = claude.scan(&procs);
            let (c, l) = codex.scan(&procs);
            a.extend(c);
            (Some(a), Some(l))
        } else {
            (None, None)
        };
        app.handle(Msg::Local { sys: Box::new(s), agents, codex: limits });
    }
    if which("rex") {
        app.handle(Msg::Rex(collect::rex::collect()));
    }
    let usage = if cfg.usage {
        collect::usage::UsageClient::new().fetch(cfg.usage_interval).0
    } else {
        model::ClaudeUsage { status: model::FetchStatus::Disabled, ..Default::default() }
    };
    app.handle(Msg::Usage(usage));
    render_preview(&mut app, args, (w, h))
}

fn render_preview(app: &mut App, args: &Args, (w, h): (u16, u16)) -> Result<()> {
    use ratatui::{backend::TestBackend, Terminal};
    // Exit quietly when piped into `head` and the like.
    #[cfg(unix)]
    // SAFETY: single-threaded here; nothing else is writing to stdout.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    if std::env::var_os("RC_PREVIEW_DETAIL").is_some() {
        app.detail = true;
    }
    if std::env::var_os("RC_PREVIEW_HELP").is_some() {
        app.help = true;
    }
    let mut term = Terminal::new(TestBackend::new(w, h))?;
    term.draw(|f| ui::draw(f, app))?;
    let buf = term.backend().buffer();
    if let Some(path) = &args.svg {
        std::fs::write(path, svg::render(buf, "rc-monitor"))?;
        return Ok(());
    }
    for y in 0..h {
        let mut line = String::new();
        for x in 0..w {
            line.push_str(buf[(x, y)].symbol());
        }
        println!("{}", line.trim_end());
    }
    Ok(())
}

/// One-shot text snapshot, for scripts and for checking what the collectors see.
fn dump(cfg: &collect::Config) -> Result<()> {
    // Exit quietly when piped into `head` and the like, as Unix tools do.
    #[cfg(unix)]
    // SAFETY: called before any other threads start writing to stdout.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let mut sys = collect::system::SystemCollector::new();
    sys.sample();
    std::thread::sleep(Duration::from_millis(500));
    let (s, procs) = sys.sample();
    let mut claude = collect::claude::ClaudeCollector::new();
    let mut codex = collect::codex::CodexCollector::new();
    let mut agents = claude.scan(&procs);
    let (cx, limits) = codex.scan(&procs);
    agents.extend(cx);
    let rex = if which("rex") { collect::rex::collect() } else { Default::default() };
    let now = chrono::Utc::now();

    println!("host {}  up {}  load {:.2} {:.2} {:.2}", s.host, fmt::dur(s.uptime as i64), s.load[0], s.load[1], s.load[2]);
    println!(
        "cpu {:.1}% ({} cores)  mem {}/{}  swap {}/{}  net ↓{} ↑{}",
        s.cpu_total,
        s.cpu_cores.len(),
        fmt::bytes(s.mem_used),
        fmt::bytes(s.mem_total),
        fmt::bytes(s.swap_used),
        fmt::bytes(s.swap_total),
        fmt::rate(s.net_rx_bps),
        fmt::rate(s.net_tx_bps)
    );
    println!("\nagents ({}):", agents.len());
    for a in &agents {
        let rex_s = a
            .rex_block
            .as_ref()
            .and_then(|b| rex.locate(b))
            .and_then(|(sid, _)| rex.session_label(sid))
            .unwrap_or("-");
        println!(
            "  {:<7} {:<22} {:<6} {:<12} ctx {:>3.0}% ({}/{})  in {} out {}  turns {:<4} cpu {:>4.0}% mem {:<6} rex {:<14} {}",
            a.kind.label(),
            fmt::truncate(&a.name, 22),
            a.status,
            a.model.as_deref().map(fmt::model).unwrap_or_else(|| "-".into()),
            a.ctx_ratio() * 100.0,
            fmt::tokens(a.ctx_tokens),
            fmt::tokens(a.ctx_window),
            fmt::tokens(a.usage.read_total()),
            fmt::tokens(a.usage.output),
            a.turns,
            a.cpu,
            fmt::bytes(a.mem),
            rex_s,
            fmt::path(&a.cwd, 50)
        );
    }

    if cfg.usage {
        let mut c = collect::usage::UsageClient::new();
        let (u, _) = c.fetch(cfg.usage_interval);
        println!("\nclaude plan: {}  ({:?})", u.plan.as_deref().unwrap_or("?"), u.status);
        for l in &u.limits {
            println!("  {:<14} {:>5.1}%  resets in {}", l.label, l.percent, fmt::until(l.resets_at, now));
        }
        println!("  resets: {:?}", u.resets);
        if let Some(e) = u.extra {
            println!("  {e}");
        }
    }
    if limits.found {
        println!("\ncodex plan: {}  as of {}", limits.plan.as_deref().unwrap_or("?"), fmt::ago_phrase(limits.as_of, now));
        for l in &limits.limits {
            println!("  {:<14} {:>5.1}%  resets in {}", l.label, l.percent, fmt::until(l.resets_at, now));
        }
        println!("  credits: {}", limits.credits.as_deref().unwrap_or("-"));
    } else {
        println!("\ncodex: no rate-limit data in {}", collect::codex::home().join("sessions").display());
    }
    if rex.available {
        let viewers: Vec<String> = rex.viewers().map(|c| format!("{} ({})", c.label, c.platform)).collect();
        println!("\nrex: {} sessions; viewing this session: {}", rex.sessions.len(), if viewers.is_empty() { "-".into() } else { viewers.join(", ") });
    }
    Ok(())
}
