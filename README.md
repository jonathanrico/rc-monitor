# rc-monitor

A btop-style terminal monitor for an AI-agent workstation:

![rc-monitor's desktop layout: CPU, memory, network and disk panels, Claude and Codex plan limits, and a table of running agent sessions](docs/screenshots/wide.png)

- **System**: CPU (history graph and per-core), memory, swap, network, disk I/O and space, top processes.
- **Agent sessions**: every running Claude Code and Codex session, with model, busy/idle state, context-window fill, tokens in and out, turns, CPU and memory of the agent's whole process tree, and the Rex session it runs in.
- **Claude plan limits**: 5-hour, weekly, and per-model weekly usage, with reset countdowns, a pace marker, and limit resets (`/limit-reset`) when the server reports them.
- **Codex plan limits**: the 5-hour and weekly windows, credits balance, and plan.

On a phone-sized terminal, or when the Rex iPhone app is watching, it switches to a single-column, tap-friendly layout:

![rc-monitor's phone layout: the Overview page, an agent's details with an Open in Rex button, and the System page](docs/screenshots/phone.png)

<sub>Screenshots show `--demo` data. Regenerate them with `scripts/screenshots.sh`.</sub>

## Install

No Rust needed. This one line installs the prebuilt binary to `~/.local/bin`:

```sh
curl -fsSL https://raw.githubusercontent.com/jonathanrico/rc-monitor/main/install.sh | sh
```

To update later, run `rc-monitor update`, or the install line again. Prebuilt binaries cover Linux (x86_64 and ARM, static, so any distribution) and macOS (Apple Silicon and Intel). The installer checks each download against its SHA-256 checksum.

Options: set `RC_MONITOR_BIN_DIR` to install somewhere else, or `RC_MONITOR_VERSION=v0.1.0` to pin a version. Prefer to read the script first? Download `install.sh`, look it over, then run `sh install.sh`.

From source (needs a recent stable Rust): `cargo install --git https://github.com/jonathanrico/rc-monitor`. Or download a tarball from [Releases](https://github.com/jonathanrico/rc-monitor/releases).

### Releasing

Bump `version` in `Cargo.toml`, commit, then `git tag v<version> && git push origin v<version>`. The `release` workflow builds the binaries and attaches them to the GitHub release.

## Use

```sh
rc-monitor                 # auto layout
rc-monitor --compact       # force the phone layout
rc-monitor --page limits   # start on a page (compact layout)
rc-monitor --demo          # made-up data: try it without any agents running
rc-monitor --dump          # one text snapshot, for scripts
rc-monitor --preview 46x40 # render one frame as text at a given size
```

To keep it ready for the phone, give it a Rex tab: `rex window new monitor -- rc-monitor`.

| Key | Action |
| --- | --- |
| `↑` `↓` / `j` `k`, wheel, swipe | select an agent |
| `⏎`, or tap the selected agent | agent details |
| `o`, or **Open in Rex** in details | switch the Rex app to that agent's session and tab |
| `tab` `←` `→` `1`–`4`, or tap a tab | change page (compact layout) |
| `r` | refresh Claude plan usage now |
| `m` | layout: auto → compact → wide |
| `b` | braille or block graphs (block graphs for fonts without braille) |
| `?` | help |
| `q` | quit |

Options: `--interval SECS` (default 1), `--usage-interval SECS` (default 120, minimum 30), `--no-usage`, `--blocks`, `--no-mouse`.

## Where the data comes from

| Panel | Source |
| --- | --- |
| Claude sessions | `~/.claude/sessions/<pid>.json` (live sessions), plus the transcript in `~/.claude/projects/…/<session>.jsonl` for model and tokens. Each transcript is read once, then only new lines. |
| Codex sessions | running `codex` processes, and the rollout files in `~/.codex/sessions/…` that Codex, or its app-server daemon, has open. |
| Claude plan limits | `GET https://api.anthropic.com/api/oauth/usage?cedar_ember=1`, the endpoint Claude Code's `/usage` reads. It uses the OAuth token from `~/.claude/.credentials.json` (or the macOS keychain). The token is only read, never refreshed or written, so Claude Code stays in charge of the login. |
| Limit resets | the `cedar_ember` block of that same response. If the server declines to report resets to this client, the panel says so and points to `/limit-reset`. |
| Codex plan limits | the newest `rate_limits` snapshot Codex wrote to its session logs, shown with its age ("as of 8m ago"). |
| Rex | `rex events --all --json` (one long-lived stream) triggers refreshes of `rex client ls`, `session.list`, and `block ls` when an app or the layout changes. |

`CLAUDE_CONFIG_DIR` and `CODEX_HOME` are respected.

## Performance

About 1–2% of one core when idle at a 1-second refresh, and about 25 MB RSS. Inside Rex there is also one idle `rex events` helper process.

- **Event-driven UI**: it sleeps until data or input arrives and redraws only changed cells.
- **Lean process scan on Linux**: one read of `/proc/<pid>/stat` per process, command lines cached, and no per-thread scanning. That takes about 7ms for 600 processes, against about 19ms for sysinfo.
- **Network**: read from `/proc/net/dev`. Temperature reads only the CPU sensors, every 5 seconds.
- **Collectors on background threads**: disk, network and Rex work never blocks drawing.

## Platform notes

Built and tested on Linux (Fedora). It compiles for macOS using sysinfo, and there the credentials come from the keychain. On macOS, mapping a process to its Rex pane and finding Codex's open rollout files both need `/proc`, so they are Linux-only.

## License

[MIT](LICENSE)
