//! Container-aware Linux cgroup v2 memory limits.
//!
//! Detected once when ``SamplerState`` is constructed: on bare-metal hosts (or
//! containers without a finite cgroup v2 memory cap below host RAM), ``detect``
//! returns ``None`` and zero syscalls happen on subsequent sampler ticks.
//! Inside a memory-limited container, each tick reads ``memory.current`` and
//! ``inactive_file`` from ``memory.stat`` so Vigil reports container-accurate
//! working-set capacity and utilisation (matching Docker / Kubernetes).

/// Active cgroup v2 memory cap below the host's physical RAM.
#[derive(Clone, Copy, Debug)]
pub struct CgroupMem {
    limit_bytes: u64,
}

impl CgroupMem {
    /// Checks once at startup whether this process runs under a finite Linux
    /// cgroup v2 memory cap smaller than ``host_total_bytes``.
    #[cfg(target_os = "linux")]
    pub fn detect(host_total_bytes: u64) -> Option<Self> {
        let raw_max = std::fs::read_to_string("/sys/fs/cgroup/memory.max").ok()?;
        let limit_bytes = parse_memory_max(&raw_max, host_total_bytes)?;
        // Verify current usage is readable before committing to cgroup reads.
        let raw_cur = std::fs::read_to_string("/sys/fs/cgroup/memory.current").ok()?;
        let _ = raw_cur.trim().parse::<u64>().ok()?;
        Some(Self { limit_bytes })
    }

    #[cfg(not(target_os = "linux"))]
    pub fn detect(_host_total_bytes: u64) -> Option<Self> {
        None
    }

    /// Reads current cgroup v2 ``(limit_bytes, available_bytes)``.
    #[cfg(target_os = "linux")]
    pub fn read(&self) -> Option<(u64, u64)> {
        let raw_cur = std::fs::read_to_string("/sys/fs/cgroup/memory.current").ok()?;
        let current = raw_cur.trim().parse::<u64>().ok()?;
        let inactive_file = std::fs::read_to_string("/sys/fs/cgroup/memory.stat")
            .ok()
            .and_then(|raw| parse_inactive_file(&raw))
            .unwrap_or(0);
        Some(compute_cgroup_memory(
            self.limit_bytes,
            current,
            inactive_file,
        ))
    }

    #[cfg(not(target_os = "linux"))]
    pub fn read(&self) -> Option<(u64, u64)> {
        let _ = self.limit_bytes;
        None
    }
}

/// Parses ``/sys/fs/cgroup/memory.max``. Returns ``Some(limit)`` only when the
/// limit is a finite positive byte count strictly below ``host_total_bytes``.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub(crate) fn parse_memory_max(raw: &str, host_total_bytes: u64) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("max") {
        return None;
    }
    let limit: u64 = trimmed.parse().ok()?;
    if limit == 0 || (host_total_bytes > 0 && limit >= host_total_bytes) {
        return None;
    }
    Some(limit)
}

/// Extracts ``inactive_file <bytes>`` from ``/sys/fs/cgroup/memory.stat`` so
/// reclaimable page cache is not miscounted as unavailable container memory.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub(crate) fn parse_inactive_file(raw: &str) -> Option<u64> {
    for line in raw.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() == Some("inactive_file") {
            return parts.next()?.parse().ok();
        }
    }
    None
}

/// Computes ``(total_bytes, available_bytes)`` from cgroup v2 readings using
/// working-set semantics (``used = current - inactive_file`` clamped to
/// ``limit``).
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub(crate) fn compute_cgroup_memory(
    limit_bytes: u64,
    current_bytes: u64,
    inactive_file_bytes: u64,
) -> (u64, u64) {
    let used = current_bytes
        .saturating_sub(inactive_file_bytes)
        .min(limit_bytes);
    let available = limit_bytes.saturating_sub(used);
    (limit_bytes, available)
}

#[cfg(test)]
mod tests {
    use super::{compute_cgroup_memory, parse_inactive_file, parse_memory_max};

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn memory_max_ignores_unlimited_and_host_sized_caps() {
        assert_eq!(parse_memory_max("max\n", 16 * GIB), None);
        assert_eq!(parse_memory_max("0", 16 * GIB), None);
        assert_eq!(parse_memory_max(&format!("{}", 16 * GIB), 16 * GIB), None);
        assert_eq!(parse_memory_max(&format!("{}", 32 * GIB), 16 * GIB), None);
        assert_eq!(
            parse_memory_max(&format!("{}\n", 2 * GIB), 16 * GIB),
            Some(2 * GIB)
        );
    }

    #[test]
    fn inactive_file_and_working_set_available_compute_cleanly() {
        let stat =
            "anon 536870912\nfile 268435456\ninactive_file 134217728\nactive_file 134217728\n";
        let inactive = parse_inactive_file(stat).unwrap();
        assert_eq!(inactive, 134_217_728);

        // 2 GiB limit, 1 GiB current, 128 MiB inactive_file -> 896 MiB used, 1152 MiB available.
        let (total, avail) = compute_cgroup_memory(2 * GIB, GIB, inactive);
        assert_eq!(total, 2 * GIB);
        assert_eq!(avail, 2 * GIB - (GIB - inactive));

        // Overshoot clamps cleanly without underflow.
        let (total, avail) = compute_cgroup_memory(GIB, 2 * GIB, 0);
        assert_eq!((total, avail), (GIB, 0));
    }
}
