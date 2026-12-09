//! Lean Linux /proc reader. sysinfo reads several files per process (~30µs
//! each); this reads one (`/proc/<pid>/stat`) and caches command lines, which
//! makes the per-second process scan several times cheaper.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;

pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub cmd: Vec<String>,
    /// % of one core since the previous scan.
    pub cpu: f32,
    pub rss: u64,
    /// Seconds since the epoch.
    pub start: u64,
}

struct Prev {
    ticks: u64,
    start_ticks: u64,
    cmd: Vec<String>,
}

pub struct ProcScanner {
    prev: HashMap<u32, Prev>,
    hz: f64,
    page: u64,
    boot: u64,
    buf: Vec<u8>,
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
            buf: Vec::with_capacity(1024),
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
            self.buf.clear();
            let ok = File::open(format!("/proc/{pid}/stat")).and_then(|mut f| f.read_to_end(&mut self.buf)).is_ok();
            if !ok {
                continue; // exited
            }
            let Some(st) = parse_stat(&self.buf) else { continue };
            let ticks = st.utime + st.stime;
            let (cpu, cmd) = match self.prev.remove(&pid) {
                // Same process (pid not reused): reuse its command line.
                Some(p) if p.start_ticks == st.start => {
                    let d = ticks.saturating_sub(p.ticks) as f64 / self.hz;
                    ((d / dt * 100.0) as f32, p.cmd)
                }
                _ => (0.0, read_cmdline(pid)),
            };
            out.push(Proc {
                pid,
                ppid: st.ppid,
                name: st.comm,
                cmd: cmd.clone(),
                cpu,
                rss: st.rss_pages * self.page,
                start: self.boot + st.start / self.hz as u64,
            });
            next.insert(pid, Prev { ticks, start_ticks: st.start, cmd });
        }
        self.prev = next;
        out
    }
}

struct Stat {
    comm: String,
    ppid: u32,
    utime: u64,
    stime: u64,
    start: u64,
    rss_pages: u64,
}

/// `pid (comm) state ppid … utime stime … starttime vsize rss …`
/// comm may contain spaces and parentheses, so split at the last ')'.
fn parse_stat(b: &[u8]) -> Option<Stat> {
    let open = memchr::memchr(b'(', b)?;
    let close = memchr::memrchr(b')', b)?;
    let comm = String::from_utf8_lossy(b.get(open + 1..close)?).to_string();
    let rest = std::str::from_utf8(b.get(close + 2..)?).ok()?;
    let f: Vec<&str> = rest.split_ascii_whitespace().take(22).collect();
    // f[0] is field 3 (state); field N is f[N - 3].
    let n = |i: usize| f.get(i).and_then(|v| v.parse::<u64>().ok());
    Some(Stat {
        comm,
        ppid: n(1)? as u32,
        utime: n(11)?,
        stime: n(12)?,
        start: n(19)?,
        rss_pages: n(21)?,
    })
}

fn read_cmdline(pid: u32) -> Vec<String> {
    let Ok(b) = std::fs::read(format!("/proc/{pid}/cmdline")) else { return vec![] };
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
        assert_eq!(st.comm, "Web Content (x)");
        assert_eq!(st.ppid, 1000);
        assert_eq!(st.utime, 250);
        assert_eq!(st.stime, 50);
        assert_eq!(st.start, 987654);
        assert_eq!(st.rss_pages, 2560);
    }
}
