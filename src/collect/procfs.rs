//! Lean Linux /proc reader. sysinfo reads several files per process (~30µs
//! each); this reads one (`/proc/<pid>/stat`) and caches command lines.
//!
//! Each process's stat file stays open between scans and is re-read with
//! `pread`: one syscall instead of open + read + close and a path lookup.
//! A cached fd belongs to that exact process; once it exits reads fail, so a
//! reused pid is never mistaken for the old process.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::sync::Arc;

pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub name: Arc<str>,
    pub cmd: Arc<[String]>,
    /// % of one core since the previous scan.
    pub cpu: f32,
    pub rss: u64,
    /// Seconds since the epoch.
    pub start: u64,
}

struct Prev {
    ticks: u64,
    start_ticks: u64,
    name: Arc<str>,
    cmd: Arc<[String]>,
    /// The command line was read at least one scan after the process was
    /// first seen. A process caught between fork and exec still shows its
    /// parent's command line, so the first read is checked once more.
    cmd_settled: bool,
    file: Option<File>,
}

pub struct ProcScanner {
    prev: HashMap<u32, Prev>,
    hz: f64,
    page: u64,
    boot: u64,
    buf: Vec<u8>,
    path: Vec<u8>,
    /// Stat files we may keep open, well under RLIMIT_NOFILE.
    fd_budget: usize,
    open_fds: usize,
}

/// Room for cached stat fds: half the soft fd limit, leaving 256 spare.
/// Many distros default the soft limit to 1024; raise it toward the hard
/// limit first (as systemd recommends programs do) so most processes fit.
fn fd_budget() -> usize {
    let mut r = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: getrlimit only writes to the struct we pass.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) } != 0 {
        return 0;
    }
    let want: libc::rlim_t = 32_768;
    if r.rlim_cur < want && r.rlim_max > r.rlim_cur {
        let raised = libc::rlimit { rlim_cur: want.min(r.rlim_max), rlim_max: r.rlim_max };
        // SAFETY: setrlimit only reads the struct; lowering never happens here.
        if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raised) } == 0 {
            r.rlim_cur = raised.rlim_cur;
        }
    }
    (r.rlim_cur as usize / 2).saturating_sub(256).min(16_384)
}

impl ProcScanner {
    pub fn new() -> Self {
        // SAFETY: sysconf only reads configuration values.
        let (hz, page) = unsafe { (libc::sysconf(libc::_SC_CLK_TCK), libc::sysconf(libc::_SC_PAGESIZE)) };
        let boot = std::fs::read_to_string("/proc/stat")
            .ok()
            .and_then(|s| s.lines().find_map(|l| l.strip_prefix("btime ").and_then(|v| v.trim().parse().ok())))
            .unwrap_or(0);
        Self {
            prev: HashMap::new(),
            hz: if hz > 0 { hz as f64 } else { 100.0 },
            page: if page > 0 { page as u64 } else { 4096 },
            boot,
            buf: vec![0; 1024],
            path: Vec::with_capacity(32),
            fd_budget: fd_budget(),
            open_fds: 0,
        }
    }

    /// All processes (not threads), with CPU % over `dt` seconds.
    pub fn scan(&mut self, dt: f64) -> Vec<Proc> {
        let mut out = Vec::with_capacity(self.prev.len() + 16);
        let mut next = HashMap::with_capacity(self.prev.len() + 16);
        let Ok(rd) = std::fs::read_dir("/proc") else { return out };
        for e in rd.flatten() {
            let name = e.file_name();
            let Some(pid) = name.to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
            let old = self.prev.remove(&pid);
            let (old, mut file) = match old {
                Some(mut p) => {
                    let f = p.file.take();
                    (Some(p), f)
                }
                None => (None, None),
            };
            let mut n = file.as_ref().and_then(|f| f.read_at(&mut self.buf, 0).ok());
            if n.is_none() {
                if file.take().is_some() {
                    self.open_fds -= 1;
                }
                self.path.clear();
                let _ = write!(self.path, "/proc/{pid}/stat");
                let Ok(f) = File::open(OsStr::from_bytes(&self.path)) else { continue };
                n = f.read_at(&mut self.buf, 0).ok();
                if self.open_fds < self.fd_budget {
                    self.open_fds += 1;
                    file = Some(f);
                }
            }
            let parsed = n.and_then(|n| parse_stat(&self.buf[..n]));
            let Some(st) = parsed else {
                if file.take().is_some() {
                    self.open_fds -= 1;
                }
                continue; // exited
            };
            let ticks = st.utime + st.stime;
            let (cpu, name, cmd, cmd_settled) = match old {
                // Same process (pid not reused): reuse its name and command line,
                // re-reading the command line once, or after an exec renamed it.
                Some(p) if p.start_ticks == st.start => {
                    let d = ticks.saturating_sub(p.ticks) as f64 / self.hz;
                    let renamed = p.name.as_bytes() != st.comm;
                    let name = if renamed { lossy(st.comm) } else { p.name };
                    let cmd = if renamed || !p.cmd_settled { read_cmdline(pid) } else { p.cmd };
                    ((d / dt * 100.0) as f32, name, cmd, true)
                }
                _ => (0.0, lossy(st.comm), read_cmdline(pid), false),
            };
            out.push(Proc {
                pid,
                ppid: st.ppid,
                name: name.clone(),
                cmd: cmd.clone(),
                cpu,
                rss: st.rss_pages * self.page,
                start: self.boot + st.start / self.hz as u64,
            });
            next.insert(pid, Prev { ticks, start_ticks: st.start, name, cmd, cmd_settled, file });
        }
        // What is left in `prev` has exited; dropping it closes its fd.
        self.open_fds -= self.prev.values().filter(|p| p.file.is_some()).count();
        self.prev = next;
        out
    }
}

fn lossy(b: &[u8]) -> Arc<str> {
    Arc::from(String::from_utf8_lossy(b).as_ref())
}

struct Stat<'a> {
    comm: &'a [u8],
    ppid: u32,
    utime: u64,
    stime: u64,
    start: u64,
    rss_pages: u64,
}

/// `pid (comm) state ppid … utime stime … starttime vsize rss …`
/// comm may contain spaces and parentheses, so split at the last ')'.
fn parse_stat(b: &[u8]) -> Option<Stat<'_>> {
    let open = memchr::memchr(b'(', b)?;
    let close = memchr::memrchr(b')', b)?;
    let comm = b.get(open + 1..close)?;
    let rest = std::str::from_utf8(b.get(close + 2..)?).ok()?;
    // Field N of stat(5) is index N - 3 here (index 0 is the state).
    let (mut ppid, mut utime, mut stime, mut start, mut rss) = (None, None, None, None, None);
    for (i, v) in rest.split_ascii_whitespace().enumerate().take(22) {
        match i {
            1 => ppid = v.parse::<u32>().ok(),
            11 => utime = v.parse().ok(),
            12 => stime = v.parse().ok(),
            19 => start = v.parse().ok(),
            21 => rss = v.parse().ok(),
            _ => {}
        }
    }
    Some(Stat { comm, ppid: ppid?, utime: utime?, stime: stime?, start: start?, rss_pages: rss? })
}

fn read_cmdline(pid: u32) -> Arc<[String]> {
    let Ok(b) = std::fs::read(format!("/proc/{pid}/cmdline")) else { return Arc::from([]) };
    b.split(|&c| c == 0)
        .filter(|s| !s.is_empty())
        .take(4)
        .map(|s| String::from_utf8_lossy(s).to_string())
        .collect()
}

/// Total received/transmitted bytes over physical-ish interfaces.
pub fn net_totals() -> Option<(u64, u64)> {
    let s = std::fs::read_to_string("/proc/net/dev").ok()?;
    let (mut rx, mut tx) = (0, 0);
    for line in s.lines().skip(2) {
        let (name, rest) = line.split_once(':')?;
        let name = name.trim();
        if skip_iface(name) {
            continue;
        }
        let v: Vec<u64> = rest.split_ascii_whitespace().filter_map(|x| x.parse().ok()).collect();
        if v.len() >= 9 {
            rx += v[0];
            tx += v[8];
        }
    }
    Some((rx, tx))
}

pub fn skip_iface(name: &str) -> bool {
    name == "lo" || name.starts_with("lo0") || name.starts_with("docker") || name.starts_with("veth") || name.starts_with("br-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stat_with_odd_comm() {
        let s = b"1234 (Web Content (x)) S 1000 1234 1234 0 -1 4194560 100 0 0 0 250 50 0 0 20 0 30 0 987654 1000000 2560 18446744073709551615";
        let st = parse_stat(s).unwrap();
        assert_eq!(st.comm, b"Web Content (x)");
        assert_eq!(st.ppid, 1000);
        assert_eq!(st.utime, 250);
        assert_eq!(st.stime, 50);
        assert_eq!(st.start, 987654);
        assert_eq!(st.rss_pages, 2560);
    }

    #[test]
    fn cached_fds_track_processes() {
        let mut s = ProcScanner::new();
        let a = s.scan(1.0);
        let b = s.scan(1.0);
        assert!(!a.is_empty() && b.len() + 50 > a.len());
        assert!(b.iter().any(|p| p.pid == std::process::id()));
        assert!(s.open_fds <= s.fd_budget && s.open_fds > 0);
    }
}
