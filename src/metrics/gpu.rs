//! The graphics cards: how busy each is, its memory and its temperature.
//!
//! - Windows reads the counters behind Task Manager's GPU figures, which
//!   cover every make of card (``gpu_windows.rs``).
//! - Linux reads what the kernel's own graphics drivers publish under
//!   ``/sys/class/drm`` for AMD (``amdgpu``) and Intel (``i915`` / ``xe``)
//!   alongside per-process DRM ``fdinfo`` telemetry (``gpu_linux.rs``), and
//!   dynamically loads ``libnvidia-ml.so.1`` on a background thread for
//!   NVIDIA cards and per-process NVML utilisation (``gpu_nvidia_linux.rs``).
//! - macOS reads ``IOAccelerator`` (``AGXAccelerator`` on Apple Silicon,
//!   AMD/Intel accelerators on Intel Macs) alongside optional dynamic
//!   ``libIOReport.dylib`` power/residency and ``IOHIDEventSystemClient`` GPU
//!   temperature sensors (``gpu_macos.rs``).
//! - Anywhere else, and on a machine with no card these can read, there
//!   is no reading and the payload's ``gpu`` is ``null``.
//!
//! Nothing here needs admin rights, a compile-time vendor SDK, or a driver
//! of our own.

#[cfg(any(windows, target_os = "linux"))]
use std::collections::HashMap;

use crate::snapshot::Gpu;
#[cfg(any(windows, target_os = "linux", target_os = "macos", test))]
use crate::snapshot::GpuMemory;

pub struct Reader {
    #[cfg(windows)]
    windows: super::gpu_windows::Reader,
    #[cfg(target_os = "linux")]
    linux: super::gpu_linux::Reader,
    #[cfg(target_os = "macos")]
    macos: super::gpu_macos::Reader,
}

impl Reader {
    pub fn start() -> Self {
        Self {
            #[cfg(windows)]
            windows: super::gpu_windows::Reader::start(),
            #[cfg(target_os = "linux")]
            linux: super::gpu_linux::Reader::new(),
            #[cfg(target_os = "macos")]
            macos: super::gpu_macos::Reader::new(),
        }
    }

    /// Every readable graphics card, primary (most memory) first.
    pub fn read_all(&mut self) -> Vec<Gpu> {
        #[cfg(windows)]
        return self.windows.read_all();
        #[cfg(target_os = "linux")]
        return self.linux.read_all();
        #[cfg(target_os = "macos")]
        return self.macos.read_all();
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        Vec::new()
    }

    /// How busy each process keeps the graphics cards, in percent, by
    /// pid. ``None`` where that can't be told apart by process.
    #[cfg(windows)]
    pub fn by_process(&mut self, _pids: &[u32]) -> Option<HashMap<u32, f64>> {
        self.windows.by_process()
    }

    /// How busy each process keeps the graphics cards on Linux, in percent,
    /// combining DRM ``fdinfo`` (AMD/Intel) and NVML (NVIDIA). Called only
    /// on the slow process-scan cadence so dormant throttling is preserved.
    #[cfg(target_os = "linux")]
    pub fn by_process(&mut self, pids: &[u32]) -> Option<HashMap<u32, f64>> {
        self.linux.by_process(pids)
    }
}

/// Video memory, from bytes, in the units the machine's own memory is
/// reported in.
#[cfg(any(windows, target_os = "linux", target_os = "macos", test))]
pub(super) fn memory(total: u64, used: u64) -> GpuMemory {
    let used = if total > 0 { used.min(total) } else { used };
    GpuMemory {
        total: super::bytes_to_gib(total),
        used: super::bytes_to_gib(used),
        free: super::bytes_to_gib(total.saturating_sub(used)),
        percent: if total > 0 {
            super::round1(used as f64 / total as f64 * 100.0)
        } else {
            0.0
        },
    }
}

#[cfg(test)]
mod tests {
    use super::memory;

    #[test]
    fn memory_is_in_gib_and_adds_up() {
        let gib = 1024 * 1024 * 1024;
        let mem = memory(8 * gib, 2 * gib);
        assert_eq!(
            (mem.total, mem.used, mem.free, mem.percent),
            (8.0, 2.0, 6.0, 25.0)
        );
        // A counter a little over the card's size doesn't read as 104%.
        assert_eq!(memory(8 * gib, 9 * gib).percent, 100.0);
        // A card that doesn't say its size has no share in use.
        assert_eq!(memory(0, gib).percent, 0.0);
    }
}
