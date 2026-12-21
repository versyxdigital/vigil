use sysinfo::System;

use crate::snapshot::Mem;

use super::smbios::Modules;
use super::{bytes_to_gib, round1};

/// ``modules`` is what the firmware says is fitted, read when the
/// sampler's state was built. When ``cgroup_override`` is ``Some((total,
/// available))``, Vigil reports the container's cgroup v2 memory cap and
/// working-set availability instead of the host's full physical RAM.
pub fn collect(sys: &System, modules: &Modules, cgroup_override: Option<(u64, u64)>) -> Mem {
    // sysinfo's `available_memory` is the analogue of psutil's `available`:
    // memory that can be handed to a process without swapping. Using it as
    // the basis for `free` and `used` keeps `used + free == total` — the
    // raw `free_memory` (``MemFree`` on Linux) leaves out reclaimable
    // cache, so it and `used` wouldn't add up to `total`.
    let (total, available) =
        cgroup_override.unwrap_or_else(|| (sys.total_memory(), sys.available_memory()));
    let used = total.saturating_sub(available);
    let percent = if total > 0 {
        round1(used as f64 / total as f64 * 100.0)
    } else {
        0.0
    };

    // ``sys.refresh_memory()`` already reads swap / pagefile totals alongside
    // physical RAM — zero extra syscalls.
    let (swap_total, swap_used, swap_percent) = swap_stats(sys.total_swap(), sys.used_swap());

    Mem {
        total: bytes_to_gib(total),
        used: bytes_to_gib(used),
        free: bytes_to_gib(available),
        percent,
        kind: modules.kind.clone(),
        manufacturer: modules.manufacturer.clone(),
        speed_mts: modules.speed_mts,
        slots_used: modules.slots_used,
        slots_total: modules.slots_total,
        swap_total,
        swap_used,
        swap_percent,
    }
}

fn swap_stats(total: u64, used: u64) -> (f64, f64, f64) {
    if total == 0 {
        return (0.0, 0.0, 0.0);
    }
    let clamped = used.min(total);
    let percent = round1(clamped as f64 / total as f64 * 100.0);
    (bytes_to_gib(total), bytes_to_gib(clamped), percent)
}

#[cfg(test)]
mod tests {
    use super::swap_stats;

    #[test]
    fn swap_stats_convert_to_gib_and_clamp_percentage() {
        const GIB: u64 = 1024 * 1024 * 1024;
        assert_eq!(swap_stats(0, 0), (0.0, 0.0, 0.0));
        assert_eq!(swap_stats(8 * GIB, 2 * GIB), (8.0, 2.0, 25.0));
        assert_eq!(swap_stats(4 * GIB, 5 * GIB), (4.0, 4.0, 100.0));
    }
}
