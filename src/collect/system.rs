//! CPU, memory, network, disk and process sampling.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use sysinfo::{Components, CpuRefreshKind, DiskRefreshKind, Disks, MemoryRefreshKind, System};
#[cfg(not(target_os = "linux"))]
use sysinfo::{Networks, ProcessRefreshKind, ProcessesToUpdate, UpdateKind};

use crate::model::{DiskInfo, SystemSnapshot, TopProc};

#[derive(Clone, Debug)]
pub struct ProcInfo {
    pub ppid: u32,
    pub name: Arc<str>,
    pub cmd: Arc<[String]>,
    pub cpu: f32,
    pub mem: u64,
    /// Start time, seconds since the epoch.
    pub start: u64,
}

/// Process table with a children index, for agent detection and per-tree totals.
#[derive(Default)]
pub struct ProcIndex {
    pub procs: HashMap<u32, ProcInfo>,
    children: HashMap<u32, Vec<u32>>,
}

impl ProcIndex {
    pub fn get(&self, pid: u32) -> Option<&ProcInfo> {
        self.procs.get(&pid)
    }

    /// CPU %, RSS and process count of `pid` and every descendant
    /// (an agent's shells, builds and tool subprocesses).
    pub fn tree(&self, pid: u32) -> (f32, u64, u32) {
        self.tree_excluding(pid, &HashSet::new())
    }

    /// Like `tree`, but stops at any pid in `others` (other than `pid`
    /// itself), so an agent started inside another agent is counted once.
    pub fn tree_excluding(&self, pid: u32, others: &HashSet<u32>) -> (f32, u64, u32) {
        let mut stack = vec![pid];
        let (mut cpu, mut mem, mut n) = (0.0, 0, 0);
        while let Some(p) = stack.pop() {
            if p != pid && others.contains(&p) {
                continue;
            }
            if let Some(i) = self.procs.get(&p) {
                cpu += i.cpu;
                mem += i.mem;
                n += 1;
            }
            if let Some(c) = self.children.get(&p) {
                stack.extend(c);
            }
            if n > 4096 {
                break;
            }
        }
        (cpu, mem, n)
    }
}

pub struct SystemCollector {
    sys: System,
    // Optional: some machines/containers can't enumerate these.
    #[cfg(not(target_os = "linux"))]
    nets: Option<Networks>,
    disks: Option<Disks>,
    comps: Option<Components>,
    last: Instant,
    ticks: u64,
    host: String,
    #[cfg(target_os = "linux")]
    scanner: super::procfs::ProcScanner,
    #[cfg(target_os = "linux")]
    net_prev: Option<(u64, u64)>,
}

/// One process, whichever backend read it.
pub struct RawProc {
    pub pid: u32,
    pub ppid: u32,
    pub name: Arc<str>,
    pub cmd: Arc<[String]>,
    pub cpu: f32,
    pub mem: u64,
    pub start: u64,
}

fn is_cpu_sensor(label: &str) -> bool {
    let l = label.to_ascii_lowercase();
    l.contains("package") || l.contains("tctl") || l.contains("tdie") || l.contains("cpu") || l.contains("coretemp")
}

impl SystemCollector {
    pub fn new() -> Self {
        let mut sys = System::new().expect("cannot read system information");
        sys.refresh_cpu_all();
        sys.refresh_memory();
        Self {
            sys,
            #[cfg(not(target_os = "linux"))]
            nets: Networks::new_with_refreshed_list().ok(),
            disks: Disks::new_with_refreshed_list_specifics(
                DiskRefreshKind::nothing().with_storage().with_io_usage(),
            )
            .ok(),
            comps: Components::new_with_refreshed_list().ok(),
            last: Instant::now(),
            ticks: 0,
            host: System::host_name().unwrap_or_else(|_| "localhost".into()),
            #[cfg(target_os = "linux")]
            scanner: super::procfs::ProcScanner::new(),
            #[cfg(target_os = "linux")]
            net_prev: None,
        }
    }

    #[cfg(target_os = "linux")]
    fn processes(&mut self, dt: f64) -> Vec<RawProc> {
        self.scanner
            .scan(dt)
            .into_iter()
            .map(|p| RawProc { pid: p.pid, ppid: p.ppid, name: p.name, cmd: p.cmd, cpu: p.cpu, mem: p.rss, start: p.start })
            .collect()
    }

    #[cfg(not(target_os = "linux"))]
    fn processes(&mut self, _dt: f64) -> Vec<RawProc> {
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            // Without tasks: sysinfo otherwise walks every thread.
            ProcessRefreshKind::nothing()
                .without_tasks()
                .with_cpu()
                .with_memory()
                .with_cmd(UpdateKind::OnlyIfNotSet),
        );
        self.sys
            .processes()
            .iter()
            .filter(|(_, p)| p.thread_kind().is_none())
            .map(|(pid, p)| RawProc {
                pid: pid.as_u32(),
                ppid: p.parent().map(|x| x.as_u32()).unwrap_or(0),
                name: Arc::from(p.name().to_string_lossy().as_ref()),
                cmd: p.cmd().iter().take(4).map(|s| s.to_string_lossy().to_string()).collect(),
                cpu: p.cpu_usage(),
                mem: p.memory(),
                start: p.start_time(),
            })
            .collect()
    }

    /// Bytes received/sent since the previous call.
    #[cfg(target_os = "linux")]
    fn net_delta(&mut self) -> (u64, u64) {
        let Some(now) = super::procfs::net_totals() else { return (0, 0) };
        let d = match self.net_prev {
            Some((r, t)) => (now.0.saturating_sub(r), now.1.saturating_sub(t)),
            None => (0, 0),
        };
        self.net_prev = Some(now);
        d
    }

    #[cfg(not(target_os = "linux"))]
    fn net_delta(&mut self) -> (u64, u64) {
        let Some(n) = self.nets.as_mut() else { return (0, 0) };
        n.refresh(true);
        n.iter()
            .filter(|(name, _)| !super::procfs_skip_iface(&name.to_string_lossy()))
            .fold((0, 0), |(r, t), (_, d)| (r + d.received(), t + d.transmitted()))
    }

    pub fn sample(&mut self) -> (SystemSnapshot, ProcIndex) {
        let dt = self.last.elapsed().as_secs_f64().max(0.001);
        self.last = Instant::now();
        self.ticks += 1;

        self.sys.refresh_cpu_specifics(CpuRefreshKind::nothing().with_usage());
        if self.ticks % 5 == 1 {
            self.sys.refresh_cpu_specifics(CpuRefreshKind::nothing().with_frequency());
        }
        self.sys.refresh_memory_specifics(MemoryRefreshKind::everything());
        let raw = self.processes(dt);
        let (rx, tx) = self.net_delta();
        if let Some(d) = self.disks.as_mut() {
            if self.ticks % 30 == 1 {
                d.refresh_specifics(true, DiskRefreshKind::nothing().with_storage().with_io_usage());
            } else {
                d.refresh_specifics(false, DiskRefreshKind::nothing().with_io_usage());
            }
        }
        // Reading every hwmon sensor is slow (~9ms); refresh only CPU ones.
        if self.ticks % 5 == 1 {
            if let Some(c) = self.comps.as_mut() {
                for comp in c.iter_mut().filter(|c| is_cpu_sensor(c.label())) {
                    comp.refresh();
                }
            }
        }

        let cpus = self.sys.cpus();
        let cpu_cores: Vec<f32> = cpus.iter().map(|c| c.usage()).collect();
        let cpu_freq_mhz = cpus.iter().map(|c| c.frequency()).max().unwrap_or(0);
        let cpu_brand = cpus.first().map(|c| c.brand().trim().to_string()).unwrap_or_default();


        // I/O is per device; several mounts of one btrfs device would count it twice.
        let (mut rd, mut wr) = (0u64, 0u64);
        let mut seen_dev = Vec::new();
        let mut disks = Vec::new();
        for d in self.disks.iter().flat_map(|d| d.iter()) {
            let dev = d.name().to_string_lossy().to_string();
            if !seen_dev.contains(&dev) {
                let u = d.usage();
                rd += u.read_bytes;
                wr += u.written_bytes;
                seen_dev.push(dev.clone());
            }
            let mount = d.mount_point().to_string_lossy().to_string();
            let fs = d.file_system().to_string_lossy();
            if d.total_space() == 0 || fs == "squashfs" || fs == "overlay" || mount.starts_with("/boot") || mount.starts_with("/snap") || mount.starts_with("/var/lib") {
                continue;
            }
            if disks.iter().any(|x: &DiskInfo| x.total == d.total_space() && x.used == d.total_space() - d.available_space()) {
                continue; // same filesystem mounted twice (btrfs subvolumes)
            }
            disks.push(DiskInfo {
                mount,
                used: d.total_space().saturating_sub(d.available_space()),
                total: d.total_space(),
            });
        }
        disks.sort_by_key(|d| d.mount.len());
        disks.truncate(4);

        let cpu_temp = self
            .comps
            .iter()
            .flat_map(|c| c.iter())
            .filter(|c| is_cpu_sensor(c.label()))
            .filter_map(|c| c.temperature())
            .filter(|t| t.is_finite() && *t > 0.0)
            .fold(None, |a: Option<f32>, t| Some(a.map_or(t, |a| a.max(t))));

        let nprocs = raw.len();
        // Only the busiest few get a display name.
        let mut order: Vec<usize> = (0..raw.len()).collect();
        let k = order.len().min(8);
        if k > 0 {
            order.select_nth_unstable_by(k - 1, |&a, &b| raw[b].cpu.total_cmp(&raw[a].cpu));
        }
        order.truncate(k);
        order.sort_by(|&a, &b| raw[b].cpu.total_cmp(&raw[a].cpu));
        let top = order
            .into_iter()
            .map(|i| {
                let p = &raw[i];
                // Some apps rename their main thread ("MainThread"), and Linux
                // truncates names to 15 chars; the executable name reads better.
                let name = match p.cmd.first() {
                    Some(c0) if &*p.name == "MainThread" || p.name.len() >= 15 => std::path::Path::new(c0)
                        .file_name()
                        .map(|f| f.to_string_lossy().to_string())
                        .unwrap_or_else(|| p.name.to_string()),
                    _ => p.name.to_string(),
                };
                TopProc { name, cpu: p.cpu, mem: p.mem }
            })
            .collect();

        let mut idx = ProcIndex { procs: HashMap::with_capacity(nprocs), children: HashMap::with_capacity(nprocs / 2) };
        for p in raw {
            idx.children.entry(p.ppid).or_default().push(p.pid);
            idx.procs.insert(
                p.pid,
                ProcInfo { ppid: p.ppid, name: p.name, cmd: p.cmd, cpu: p.cpu, mem: p.mem, start: p.start },
            );
        }

        let l = System::load_average().unwrap_or(sysinfo::LoadAvg { one: 0.0, five: 0.0, fifteen: 0.0 });
        let snap = SystemSnapshot {
            host: self.host.clone(),
            uptime: System::uptime().unwrap_or(0),
            load: [l.one, l.five, l.fifteen],
            cpu_total: self.sys.global_cpu_usage(),
            cpu_cores,
            cpu_freq_mhz,
            cpu_temp,
            cpu_brand,
            mem_total: self.sys.total_memory(),
            mem_used: self.sys.used_memory(),
            swap_total: self.sys.total_swap(),
            swap_used: self.sys.used_swap(),
            net_rx_bps: rx as f64 / dt,
            net_tx_bps: tx as f64 / dt,
            disk_read_bps: rd as f64 / dt,
            disk_write_bps: wr as f64 / dt,
            disks,
            top,
            nprocs,
        };
        (snap, idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(ppid: u32, cpu: f32) -> ProcInfo {
        ProcInfo { ppid, name: Arc::from("x"), cmd: Arc::from([]), cpu, mem: 100, start: 0 }
    }

    #[test]
    fn nested_agent_is_counted_once() {
        // 10 (outer agent) -> 11 (shell) -> 12 (inner agent) -> 13 (build)
        let mut idx = ProcIndex::default();
        for (pid, ppid, cpu) in [(10, 1, 1.0), (11, 10, 0.0), (12, 11, 5.0), (13, 12, 300.0)] {
            idx.procs.insert(pid, proc(ppid, cpu));
            idx.children.entry(ppid).or_default().push(pid);
        }
        let roots: HashSet<u32> = [10, 12].into();
        assert_eq!(idx.tree(10), (306.0, 400, 4));
        assert_eq!(idx.tree_excluding(10, &roots), (1.0, 200, 2));
        assert_eq!(idx.tree_excluding(12, &roots), (305.0, 200, 2));
    }
}
