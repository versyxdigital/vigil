use std::collections::{BTreeSet, HashMap};
use std::sync::OnceLock;

use sysinfo::{Pid, System, Users};

use crate::snapshot::{Process, ProcessCpu};

use super::round2;

#[derive(Default)]
struct Aggregated {
    mem_mb: f64,
    cpu_pct: f64,
    gpu_pct: f64,
    pids: Vec<u32>,
    usernames: BTreeSet<String>,
}

#[derive(Default)]
struct AggregatedCpu {
    cpu_pct: f64,
    /// Representative pid: the group member using the most CPU.
    pid: u32,
    pid_cpu: f64,
    usernames: BTreeSet<String>,
    /// Every member, for the group's memory.
    members: Aggregated,
}

/// Entries the top-N lists never show. On Windows sysinfo reports pid 0,
/// "System Idle Process", whose CPU% is the idle time of every core; left
/// in, it tops ``processes_by_cpu`` on any machine that isn't saturated.
fn skip_process(pid: Pid, proc_: &sysinfo::Process) -> bool {
    // sysinfo can list kernel tasks (threads) on Linux. psutil counts only
    // main processes, so threads here would (a) double-count RSS for any
    // multi-threaded program and (b) pollute the top-N with thread names
    // like "tokio-runtime-w" or "DelayedTaskSche". Skip them.
    if proc_.thread_kind().is_some() {
        return true;
    }
    cfg!(windows) && pid.as_u32() == 0
}

fn username_of(proc_: &sysinfo::Process, users: &Users) -> Option<String> {
    proc_
        .user_id()
        .and_then(|uid| users.get_user_by_id(uid))
        .map(|u| u.name().to_string())
        .filter(|n| !n.is_empty())
}

#[cfg(any(target_os = "linux", test))]
fn parse_pss_kb(raw: &str) -> Option<u64> {
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("Pss:") {
            let val = rest.split_whitespace().next()?;
            return val.parse::<u64>().ok();
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn read_pss_kb(pid: u32) -> Option<u64> {
    // /proc/<pid>/smaps_rollup is the cheap PSS source — the kernel
    // pre-aggregates the per-mapping smaps into one rollup entry. Reading
    // requires root or same-uid; AccessDenied surfaces here as ``None`` so
    // the caller falls back to RSS for that process individually.
    let raw = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok()?;
    parse_pss_kb(&raw)
}

#[cfg(not(target_os = "linux"))]
fn read_pss_kb(_pid: u32) -> Option<u64> {
    None
}

static PSS_SUPPORTED: OnceLock<bool> = OnceLock::new();

#[cfg(any(target_os = "linux", test))]
fn detect_pss_with(
    own_pid: u32,
    candidates: &[u32],
    read_pss: impl Fn(u32) -> Option<u64>,
    pid_exists: impl Fn(u32) -> bool,
) -> bool {
    // Sort foreign userland PIDs ascending so the probe sees the same first
    // candidate psutil does (psutil iterates /proc in listdir order, which on
    // Linux is pid-ascending).
    let mut pids: Vec<u32> = candidates
        .iter()
        .copied()
        .filter(|&id| id != own_pid)
        .collect();
    pids.sort_unstable();

    for p in pids {
        // First foreign process whose smaps_rollup is readable proves PSS
        // is available; first one whose isn't proves the opposite.
        // ``None`` here covers both EACCES (which is the load-bearing
        // signal) and ENOENT (process exited mid-probe — try the next).
        match read_pss(p) {
            Some(_) => return true,
            None => {
                // Distinguish "doesn't exist" from "denied" via a fresh
                // existence check; if the directory is still there but
                // we couldn't read smaps_rollup, that's denied.
                if pid_exists(p) {
                    return false;
                }
                // Process raced away — keep looking.
                continue;
            }
        }
    }
    false
}

#[cfg(target_os = "linux")]
fn detect_pss(sys: &System) -> bool {
    let own_pid = std::process::id();
    // Skipping kernel threads prevents a kernel thread (whose smaps_rollup is
    // empty even for root, for instance PID 2 when Vigil runs as PID 1 in a
    // container) from making us cache RSS forever.
    let pids: Vec<u32> = sys
        .processes()
        .iter()
        .filter_map(|(pid, proc_)| (!skip_process(*pid, proc_)).then_some(pid.as_u32()))
        .collect();
    detect_pss_with(own_pid, &pids, read_pss_kb, |p| {
        std::path::Path::new(&format!("/proc/{p}")).exists()
    })
}

#[cfg(not(target_os = "linux"))]
fn detect_pss(_sys: &System) -> bool {
    false
}

pub fn pss_supported(sys: &System) -> bool {
    *PSS_SUPPORTED.get_or_init(|| detect_pss(sys))
}

pub fn process_metric_label(sys: &System) -> &'static str {
    if pss_supported(sys) { "pss" } else { "rss" }
}

/// PSS sum for a process group in MB, falling back per-pid to the
/// process's RSS (from sysinfo's already-cached value) when smaps_rollup
/// is denied or the process exited mid-tick.
fn group_pss_mb(sys: &System, agg: &Aggregated) -> f64 {
    let mut sum_bytes: u64 = 0;
    for &pid in &agg.pids {
        let bytes = match read_pss_kb(pid) {
            Some(kb) => kb.saturating_mul(1024),
            None => sys
                .process(Pid::from_u32(pid))
                .map(|p| p.memory())
                .unwrap_or(0),
        };
        sum_bytes = sum_bytes.saturating_add(bytes);
    }
    sum_bytes as f64 / (1024.0 * 1024.0)
}

/// How busy each process keeps the graphics card, in percent, by pid;
/// ``None`` where that can't be told apart by process, which leaves
/// ``gpu`` out of every entry.
pub type GpuByProcess = Option<HashMap<u32, f64>>;

/// A group's share of the graphics card: its members' added up. They
/// can share an engine, so the sum is held to the whole card.
fn group_gpu(gpu: &GpuByProcess, pct: f64) -> Option<f64> {
    gpu.as_ref().map(|_| round2(pct.min(100.0)))
}

fn gpu_of(gpu: &GpuByProcess, pid: u32) -> f64 {
    gpu.as_ref()
        .and_then(|by_pid| by_pid.get(&pid))
        .copied()
        .unwrap_or(0.0)
}

/// Streaming top-N by PSS. Walks RSS-descending ``entries``, keeping the
/// top ``top_n`` by PSS seen so far (sorted desc), and stops once the next
/// candidate's RSS no longer exceeds the smallest PSS in the running top-N.
/// Because RSS is monotone descending and PSS <= RSS, no later entry can
/// break into the top-N.
fn rank_top_pss(
    entries: Vec<(String, Aggregated)>,
    top_n: usize,
    group_pss: impl Fn(&Aggregated) -> f64,
) -> Vec<(String, Aggregated)> {
    let mut top: Vec<(String, Aggregated)> = Vec::with_capacity(top_n + 1);
    for (name, mut agg) in entries {
        if top.len() == top_n && agg.mem_mb <= top[top_n - 1].1.mem_mb {
            break;
        }
        agg.mem_mb = group_pss(&agg);
        top.push((name, agg));
        top.sort_by(|a, b| {
            by_mem(
                (a.1.mem_mb, a.1.cpu_pct, &a.0),
                (b.1.mem_mb, b.1.cpu_pct, &b.0),
            )
        });
        if top.len() > top_n {
            top.pop();
        }
    }
    top
}

pub fn collect_top(sys: &System, users: &Users, gpu: &GpuByProcess) -> Vec<Process> {
    // First pass: aggregate by name using RSS only. PSS would require a
    // /proc/<pid>/smaps_rollup syscall per process — hundreds per slow tick
    // on a busy host. PSS ≤ RSS, which lets the second pass skip most of
    // them via the streaming bound below.
    let mut by_name: HashMap<String, Aggregated> = HashMap::new();

    for (pid, proc_) in sys.processes() {
        if skip_process(*pid, proc_) {
            continue;
        }

        let name = display_name(proc_);
        let mem_mb = proc_.memory() as f64 / (1024.0 * 1024.0);

        let entry = by_name.entry(name).or_default();
        entry.mem_mb += mem_mb;
        entry.cpu_pct += proc_.cpu_usage() as f64;
        entry.gpu_pct += gpu_of(gpu, pid.as_u32());
        entry.pids.push(pid.as_u32());
        if let Some(username) = username_of(proc_, users) {
            entry.usernames.insert(username);
        }
    }

    let mut entries: Vec<(String, Aggregated)> = by_name.into_iter().collect();
    entries.sort_by(|a, b| {
        by_mem(
            (a.1.mem_mb, a.1.cpu_pct, &a.0),
            (b.1.mem_mb, b.1.cpu_pct, &b.0),
        )
    });

    const TOP_N: usize = 10;

    let final_entries: Vec<(String, Aggregated)> = if !entries.is_empty() && pss_supported(sys) {
        rank_top_pss(entries, TOP_N, |agg| group_pss_mb(sys, agg))
    } else {
        entries.truncate(TOP_N);
        entries
    };

    final_entries
        .into_iter()
        .map(|(name, agg)| {
            // Lowest pid in the group: usually the parent of a forking
            // server, and stable from scan to scan (HashMap order isn't).
            let pid = agg.pids.iter().min().copied().unwrap_or(0);
            let member_pids = select_member_pids(pid, &agg.pids);
            Process {
                pid,
                name,
                username: agg.usernames.into_iter().collect::<Vec<_>>().join(", "),
                mem: round2(agg.mem_mb),
                cpu: round2(agg.cpu_pct),
                gpu: group_gpu(gpu, agg.gpu_pct),
                count: (agg.pids.len() > 1).then_some(agg.pids.len() as u32),
                member_pids,
            }
        })
        .collect()
}

/// Resolve a process display name. Matches psutil: returns the kernel
/// ``comm`` field as-is (sysinfo's ``Process::name()``), so multi-threaded
/// runtimes that overwrite it via ``PR_SET_NAME`` keep showing the same
/// label across both implementations. We rely on the thread-filter above
/// to drop the actual thread tasks; what's left is the process leader,
/// whose comm is normally the binary name.
fn display_name(proc_: &sysinfo::Process) -> String {
    let name = proc_.name().to_string_lossy();
    if name.is_empty() {
        "unknown".to_string()
    } else {
        name.into_owned()
    }
}

pub fn refresh_kind() -> sysinfo::ProcessRefreshKind {
    // Only the bits we surface: memory, CPU, and user. Skipping exe,
    // cmdline, etc. saves the per-process overhead sysinfo would
    // otherwise pay. CPU% needs two refreshes spaced in time to produce a
    // non-zero value; the sampler's 5-tick cadence provides that window.
    sysinfo::ProcessRefreshKind::nothing()
        .with_memory()
        .with_cpu()
        .with_user(sysinfo::UpdateKind::OnlyIfNotSet)
}

/// Top-N processes by CPU%, aggregated by display name. Mirrors the
/// shape of ``collect_top`` but sorts on summed CPU instead of memory.
/// sysinfo's per-process CPU% is computed from utime/stime deltas
/// between consecutive refreshes — with the sampler scanning every 5
/// ticks (5 s at the default 1 s tick), values reflect that window, not
/// instantaneous load. The streaming bound used for PSS doesn't apply
/// here: CPU% has no cheap upper bound, so we sort the full set and
/// truncate.
pub fn collect_top_cpu(sys: &System, users: &Users, gpu: &GpuByProcess) -> Vec<ProcessCpu> {
    let mut by_name: HashMap<String, AggregatedCpu> = HashMap::new();

    for (pid, proc_) in sys.processes() {
        if skip_process(*pid, proc_) {
            continue;
        }

        let pid_u: u32 = pid.as_u32();
        let name = display_name(proc_);
        let cpu_pct = proc_.cpu_usage() as f64;

        let entry = by_name.entry(name).or_default();
        entry.cpu_pct += cpu_pct;
        entry.members.mem_mb += proc_.memory() as f64 / (1024.0 * 1024.0);
        entry.members.gpu_pct += gpu_of(gpu, pid_u);
        entry.members.pids.push(pid_u);
        // Keep a single representative pid per name group — the
        // highest-CPU one, the process actually driving the load. (Vigil's
        // own pages use it only as a row's key. Ties keep the lower pid so
        // an idle group doesn't flip between members from scan to scan.)
        if entry.pid == 0
            || cpu_pct > entry.pid_cpu
            || (cpu_pct == entry.pid_cpu && pid_u < entry.pid)
        {
            entry.pid = pid_u;
            entry.pid_cpu = cpu_pct;
        }
        if let Some(username) = username_of(proc_, users) {
            entry.usernames.insert(username);
        }
    }

    let mut entries: Vec<(String, AggregatedCpu)> = by_name.into_iter().collect();
    entries.sort_by(|a, b| {
        by_cpu(
            (a.1.cpu_pct, a.1.members.mem_mb, &a.0),
            (b.1.cpu_pct, b.1.members.mem_mb, &b.0),
        )
    });

    const TOP_N: usize = 10;
    entries.truncate(TOP_N);

    // Memory for the ten that made it, by the accounting ``collect_top``
    // uses, so a process in both lists shows one figure. Where that is PSS
    // it costs a read per member, which is why it waits until here.
    let pss = !entries.is_empty() && pss_supported(sys);

    entries
        .into_iter()
        .map(|(name, agg)| {
            let member_pids = select_member_pids(agg.pid, &agg.members.pids);
            ProcessCpu {
                pid: agg.pid,
                name,
                username: agg.usernames.into_iter().collect::<Vec<_>>().join(", "),
                cpu: round2(agg.cpu_pct),
                gpu: group_gpu(gpu, agg.members.gpu_pct),
                mem: round2(if pss {
                    group_pss_mb(sys, &agg.members)
                } else {
                    agg.members.mem_mb
                }),
                count: (agg.members.pids.len() > 1).then_some(agg.members.pids.len() as u32),
                member_pids,
            }
        })
        .collect()
}

/// Top-N processes by their share of the graphics card, aggregated by
/// display name the way ``collect_top`` does. Few programs use the card
/// at all, so the rest of the ten are the busiest on the processor.
/// Empty where the card's use can't be told apart by process.
pub fn collect_top_gpu(sys: &System, users: &Users, gpu: &GpuByProcess) -> Vec<Process> {
    if gpu.is_none() {
        return Vec::new();
    }

    let mut by_name: HashMap<String, Aggregated> = HashMap::new();

    for (pid, proc_) in sys.processes() {
        if skip_process(*pid, proc_) {
            continue;
        }

        let entry = by_name.entry(display_name(proc_)).or_default();
        entry.mem_mb += proc_.memory() as f64 / (1024.0 * 1024.0);
        entry.cpu_pct += proc_.cpu_usage() as f64;
        entry.gpu_pct += gpu_of(gpu, pid.as_u32());
        entry.pids.push(pid.as_u32());
        if let Some(username) = username_of(proc_, users) {
            entry.usernames.insert(username);
        }
    }

    let mut entries: Vec<(String, Aggregated)> = by_name.into_iter().collect();
    entries.sort_by(|a, b| {
        by_gpu(
            (a.1.gpu_pct, a.1.cpu_pct, &a.0),
            (b.1.gpu_pct, b.1.cpu_pct, &b.0),
        )
    });

    const TOP_N: usize = 10;
    entries.truncate(TOP_N);

    // Memory by the accounting the other two lists use.
    let pss = !entries.is_empty() && pss_supported(sys);

    entries
        .into_iter()
        .map(|(name, agg)| {
            let pid = agg.pids.iter().min().copied().unwrap_or(0);
            let member_pids = select_member_pids(pid, &agg.pids);
            Process {
                pid,
                mem: round2(if pss {
                    group_pss_mb(sys, &agg)
                } else {
                    agg.mem_mb
                }),
                cpu: round2(agg.cpu_pct),
                gpu: group_gpu(gpu, agg.gpu_pct),
                count: (agg.pids.len() > 1).then_some(agg.pids.len() as u32),
                member_pids,
                username: agg.usernames.into_iter().collect::<Vec<_>>().join(", "),
                name,
            }
        })
        .collect()
}

/// Maximum number of member PIDs kept on a process group for native desktop
/// inspection (representative PID first, then lowest remaining PIDs).
const MAX_MEMBER_PIDS: usize = 5;

/// Builds a deterministic, deduplicated list of up to ``MAX_MEMBER_PIDS``
/// non-zero member PIDs with ``representative`` placed first (when present)
/// followed by the remaining PIDs in ascending order.
fn select_member_pids(representative: u32, pids: &[u32]) -> Vec<u32> {
    let mut sorted: Vec<u32> = pids.iter().copied().filter(|&p| p != 0).collect();
    sorted.sort_unstable();
    sorted.dedup();
    let mut out = Vec::with_capacity(sorted.len().min(MAX_MEMBER_PIDS));
    if representative != 0 && sorted.contains(&representative) {
        out.push(representative);
    }
    for pid in sorted {
        if out.len() >= MAX_MEMBER_PIDS {
            break;
        }
        if !out.contains(&pid) {
            out.push(pid);
        }
    }
    out
}

fn finite(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

/// The order of the list by memory: largest memory first, then busiest on
/// the processor, then by name so ties keep their places from scan to scan.
fn by_mem(a: (f64, f64, &str), b: (f64, f64, &str)) -> std::cmp::Ordering {
    finite(b.0)
        .total_cmp(&finite(a.0))
        .then_with(|| finite(b.1).total_cmp(&finite(a.1)))
        .then_with(|| a.2.cmp(b.2))
}

/// The order of the list by CPU: busiest on the processor first, then
/// largest memory, then by name so idle groups don't shuffle across scans.
fn by_cpu(a: (f64, f64, &str), b: (f64, f64, &str)) -> std::cmp::Ordering {
    finite(b.0)
        .total_cmp(&finite(a.0))
        .then_with(|| finite(b.1).total_cmp(&finite(a.1)))
        .then_with(|| a.2.cmp(b.2))
}

/// The order of the list by graphics card: most of the card first, as
/// the figure is shown (two decimals, held to 100), then most of the
/// processor, then by name so that equals keep their places from scan
/// to scan. Each side is its card share, its CPU% and its name.
fn by_gpu(a: (f64, f64, &str), b: (f64, f64, &str)) -> std::cmp::Ordering {
    let shown = |pct: f64| round2(finite(pct).min(100.0));
    shown(b.0)
        .total_cmp(&shown(a.0))
        .then_with(|| finite(b.1).total_cmp(&finite(a.1)))
        .then_with(|| a.2.cmp(b.2))
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;

    use sysinfo::{Pid, ProcessesToUpdate, System, Users};

    use super::{
        Aggregated, by_cpu, by_gpu, by_mem, collect_top, collect_top_cpu, collect_top_gpu,
        detect_pss, detect_pss_with, display_name, parse_pss_kb, process_metric_label,
        rank_top_pss, refresh_kind, select_member_pids,
    };

    #[test]
    fn select_member_pids_puts_representative_first_sorts_and_caps() {
        // Representative PID stays first even when higher than sibling PIDs.
        assert_eq!(
            select_member_pids(400, &[900, 100, 400, 200, 300, 500, 100, 0]),
            vec![400, 100, 200, 300, 500]
        );
        // Single-instance group preserves its one PID.
        assert_eq!(select_member_pids(42, &[42]), vec![42]);
        // Zero-only or empty input yields an empty list.
        assert!(select_member_pids(0, &[0]).is_empty());
        assert!(select_member_pids(0, &[]).is_empty());
    }

    #[test]
    fn memory_and_cpu_lists_break_ties_deterministically() {
        let mut by_m = [
            (100.0, 2.0, "zeta"),
            (100.0, 2.0, "alpha"),
            (100.0, 8.0, "busy"),
            (250.0, 0.0, "big"),
        ];
        by_m.sort_by(|a, b| by_mem(*a, *b));
        let names: Vec<&str> = by_m.iter().map(|g| g.2).collect();
        assert_eq!(names, ["big", "busy", "alpha", "zeta"]);

        let mut by_c = [
            (0.0, 50.0, "zeta"),
            (0.0, 50.0, "alpha"),
            (0.0, 400.0, "chrome"),
            (12.5, 10.0, "rustc"),
        ];
        by_c.sort_by(|a, b| by_cpu(*a, *b));
        let names: Vec<&str> = by_c.iter().map(|g| g.2).collect();
        assert_eq!(names, ["rustc", "chrome", "alpha", "zeta"]);
    }

    #[test]
    fn the_list_by_gpu_falls_back_to_cpu_and_then_the_name() {
        let mut groups = [
            (0.0, 3.0, "explorer.exe"),
            (41.5, 2.0, "game.exe"),
            (0.0, 80.0, "cargo.exe"),
            (7.25, 300.0, "chrome.exe"),
            (0.0, 3.0, "discord.exe"),
            // Two that fill the card are told apart by the processor.
            (240.0, 1.0, "miner.exe"),
            (100.0, 9.0, "render.exe"),
        ];
        groups.sort_by(|a, b| by_gpu(*a, *b));
        let names: Vec<&str> = groups.iter().map(|group| group.2).collect();
        assert_eq!(
            names,
            [
                "render.exe",
                "miner.exe",
                "game.exe",
                "chrome.exe",
                "cargo.exe",
                "discord.exe",
                "explorer.exe",
            ]
        );
    }

    #[test]
    fn parse_pss_kb_extracts_value_and_handles_missing_or_corrupt_lines() {
        let sample = "\
55c9c2000000-7ffd00000000 ---p 00000000 00:00 0          [rollup]
Rss:               12400 kB
Pss:                6144 kB
Pss_Anon:           4096 kB
";
        assert_eq!(parse_pss_kb(sample), Some(6144));
        assert_eq!(parse_pss_kb("Pss:\t0 kB\n"), Some(0));
        assert_eq!(parse_pss_kb("Rss: 120 kB\n"), None);
        assert_eq!(parse_pss_kb("Pss: not-a-number kB\n"), None);
        assert_eq!(parse_pss_kb(""), None);
    }

    #[test]
    fn detect_pss_with_probes_ascending_skips_own_and_exited_and_stops_on_denied() {
        // Skips own_pid and vanished PID (5), then succeeds on first readable PID (10).
        let probed = RefCell::new(Vec::new());
        let supported = detect_pss_with(
            3,
            &[20, 3, 10, 5],
            |pid| {
                probed.borrow_mut().push(pid);
                (pid == 10).then_some(2048)
            },
            |pid| pid != 5,
        );
        assert!(supported);
        assert_eq!(*probed.borrow(), vec![5, 10]);

        // Stops at the first existing denied PID without probing later candidates.
        let probed = RefCell::new(Vec::new());
        let supported = detect_pss_with(
            1,
            &[30, 12, 1, 8],
            |pid| {
                probed.borrow_mut().push(pid);
                (pid == 30).then_some(4096)
            },
            |pid| pid >= 8,
        );
        assert!(!supported);
        assert_eq!(*probed.borrow(), vec![8]);

        // Empty or self-only lists report false.
        assert!(!detect_pss_with(42, &[], |_| Some(1), |_| true));
        assert!(!detect_pss_with(42, &[42], |_| Some(1), |_| true));
    }

    #[test]
    fn rank_top_pss_stops_at_rss_bound_and_reorders_shared_memory_groups() {
        let make = |name: &str, rss: f64, pid: u32| {
            (
                name.to_string(),
                Aggregated {
                    mem_mb: rss,
                    cpu_pct: 1.0,
                    gpu_pct: 0.0,
                    pids: vec![pid],
                    usernames: Default::default(),
                },
            )
        };
        // Entries sorted by RSS descending. Group #1 has huge RSS (500) but
        // heavily shared pages (PSS 50); group #4 has RSS 120 / PSS 110 so it
        // breaks into top-3; groups #5..#6 have RSS <= 110 (the 3rd-place PSS)
        // and must not even be probed.
        let entries = vec![
            make("shared-giant", 500.0, 1),
            make("steady-a", 300.0, 2),
            make("steady-b", 200.0, 3),
            make("compact-c", 120.0, 4),
            make("tail-d", 100.0, 5),
            make("tail-e", 40.0, 6),
        ];
        let pss_by_pid = HashMap::from([
            (1u32, 50.0),
            (2, 250.0),
            (3, 180.0),
            (4, 110.0),
            (5, 100.0),
            (6, 40.0),
        ]);
        let probes = Cell::new(0usize);
        let top = rank_top_pss(entries, 3, |agg| {
            probes.set(probes.get() + 1);
            pss_by_pid[&agg.pids[0]]
        });
        let names: Vec<&str> = top.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["steady-a", "steady-b", "compact-c"]);
        assert_eq!(
            probes.get(),
            4,
            "entries with RSS <= smallest PSS in top-3 must be skipped"
        );
    }

    #[test]
    fn collectors_return_empty_on_unpopulated_system() {
        let sys = System::new().unwrap();
        let users = Users::new().unwrap();
        assert!(collect_top(&sys, &users, &None).is_empty());
        assert!(collect_top_cpu(&sys, &users, &None).is_empty());
        assert!(collect_top_gpu(&sys, &users, &None).is_empty());
        assert!(collect_top_gpu(&sys, &users, &Some(HashMap::new())).is_empty());
    }

    #[test]
    fn direct_collectors_and_detect_pss_work_on_real_system() {
        let mut sys = System::new().unwrap();
        sys.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh_kind());
        let users = Users::new_with_refreshed_list().unwrap();

        let own_pid = std::process::id();
        let own_name = sys
            .process(Pid::from_u32(own_pid))
            .map(display_name)
            .expect("current test process must be visible in sysinfo");

        let pss_direct = detect_pss(&sys);
        let label = process_metric_label(&sys);
        #[cfg(not(target_os = "linux"))]
        {
            assert!(!pss_direct);
            assert_eq!(label, "rss");
        }
        #[cfg(target_os = "linux")]
        {
            let _ = pss_direct;
            assert_eq!(
                label,
                if super::pss_supported(&sys) {
                    "pss"
                } else {
                    "rss"
                }
            );
        }

        let by_mem_list = collect_top(&sys, &users, &None);
        assert!(!by_mem_list.is_empty());
        assert!(by_mem_list.len() <= 10);
        // Primary memory key is preserved monotonically across ``round2``
        // (exact unrounded tie-breaks are verified deterministically in
        // ``memory_and_cpu_lists_break_ties_deterministically``).
        for pair in by_mem_list.windows(2) {
            assert!(pair[0].mem >= pair[1].mem);
        }
        for proc_ in &by_mem_list {
            assert!(!proc_.name.is_empty());
            assert!(proc_.gpu.is_none());
            if cfg!(windows) {
                assert_ne!(proc_.pid, 0);
            }
            if proc_.pid != 0 {
                assert!(!proc_.member_pids.is_empty());
                assert!(proc_.member_pids.len() <= 5);
                assert_eq!(proc_.member_pids[0], proc_.pid);
            }
            if let Some(count) = proc_.count {
                assert!(count >= 2);
            }
        }

        let by_cpu_list = collect_top_cpu(&sys, &users, &None);
        assert!(!by_cpu_list.is_empty());
        assert!(by_cpu_list.len() <= 10);
        for pair in by_cpu_list.windows(2) {
            assert!(pair[0].cpu >= pair[1].cpu);
        }
        for proc_ in &by_cpu_list {
            assert!(!proc_.name.is_empty());
            assert!(proc_.gpu.is_none());
            if cfg!(windows) {
                assert_ne!(proc_.pid, 0);
            }
            if proc_.pid != 0 {
                assert_eq!(proc_.member_pids[0], proc_.pid);
            }
        }

        // Without per-process GPU data, collect_top_gpu stays empty.
        assert!(collect_top_gpu(&sys, &users, &None).is_empty());

        // With synthetic GPU data pinning our own PID at 87.5%, collect_top_gpu
        // places our process group first and populates gpu across all lists.
        let gpu_map = Some(HashMap::from([(own_pid, 87.5)]));
        let top_gpu = collect_top_gpu(&sys, &users, &gpu_map);
        assert!(!top_gpu.is_empty());
        assert!(top_gpu.len() <= 10);
        assert_eq!(top_gpu[0].name, own_name);
        assert_eq!(top_gpu[0].gpu, Some(87.5));
        for pair in top_gpu.windows(2) {
            let a_gpu = pair[0].gpu.unwrap_or(0.0);
            let b_gpu = pair[1].gpu.unwrap_or(0.0);
            assert!(a_gpu >= b_gpu);
            if a_gpu == b_gpu {
                assert!(pair[0].cpu >= pair[1].cpu);
            }
        }

        let mem_with_gpu = collect_top(&sys, &users, &gpu_map);
        assert!(mem_with_gpu.iter().all(|p| p.gpu.is_some()));
        let cpu_with_gpu = collect_top_cpu(&sys, &users, &gpu_map);
        assert!(cpu_with_gpu.iter().all(|p| p.gpu.is_some()));

        // Values exceeding 100% (shared engines) clamp cleanly to 100.0%.
        let clamped_map = Some(HashMap::from([(own_pid, 145.0)]));
        let top_gpu_clamped = collect_top_gpu(&sys, &users, &clamped_map);
        assert_eq!(top_gpu_clamped[0].name, own_name);
        assert_eq!(top_gpu_clamped[0].gpu, Some(100.0));
    }
}
