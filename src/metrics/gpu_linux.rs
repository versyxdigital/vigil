//! Graphics cards on Linux: DRM sysfs (``/sys/class/drm/card*/device``)
//! for AMD (``amdgpu``) and Intel (``i915`` / ``xe``) merged with the
//! optional NVIDIA NVML reader (``gpu_nvidia_linux.rs``), plus per-process
//! GPU utilisation via DRM ``fdinfo`` (AMD/Intel) and NVML (NVIDIA).
//!
//! DRM sysfs reads (all world-readable, zero root required):
//! - AMD (``amdgpu``): ``gpu_busy_percent``, ``mem_info_vram_total`` /
//!   ``mem_info_vram_used``, and ``hwmon`` temperature, power and fan RPM.
//! - Intel (``i915`` / ``xe``): GT idle residency deltas
//!   (``gt/gt*/rc6_residency_ms``, legacy ``power/rc6_residency_ms``, or
//!   ``device/tile*/gt*/gtidle/idle_residency_ms``), discrete VRAM
//!   (``mem_info_vram_*`` / ``lmem_*_bytes`` /
//!   ``tile*/physical_vram_size_bytes``), and ``hwmon`` temperature,
//!   power (``power1_*`` or ``energy1_input`` deltas) and fan RPM.
//! - Every DRM card respects ``device/power/runtime_status == "suspended"``
//!   so sleeping discrete laptop GPUs are never woken.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use super::gpu::memory;
use super::gpu_nvidia_linux;
use crate::snapshot::Gpu;

#[cfg(target_os = "linux")]
const CARDS: &str = "/sys/class/drm";
#[cfg(target_os = "linux")]
const PROC_ROOT: &str = "/proc";
/// Where distributions keep the list of what each PCI device is called.
const PCI_IDS: [&str; 2] = ["/usr/share/hwdata/pci.ids", "/usr/share/misc/pci.ids"];
const VENDOR_INTEL: u16 = 0x8086;

/// How a discovered Linux DRM card reports utilisation.
#[derive(Clone, Debug, PartialEq, Eq)]
enum DrmCardKind {
    /// Exposes ``device/gpu_busy_percent`` directly (e.g. ``amdgpu``).
    BusyPercent,
    /// Intel ``i915`` or ``xe`` exposing one or more cumulative idle-residency
    /// millisecond counters (``rc6_residency_ms`` or ``gtidle/idle_residency_ms``).
    IntelIdleResidency(Vec<PathBuf>),
    /// Intel ``i915`` or ``xe`` with driver telemetry (``hwmon``, ``lmem``, or
    /// frequency sysfs) but no idle-residency counter (for example RC6 disabled);
    /// falls back to aggregated DRM ``fdinfo`` utilisation when available.
    IntelFallback,
}

#[derive(Clone, Debug)]
struct IdleBaseline {
    at: Instant,
    /// Cumulative idle residency in milliseconds per GT residency path.
    residency_ms: HashMap<PathBuf, u64>,
}

#[derive(Clone, Copy, Debug)]
struct EnergyBaseline {
    at: Instant,
    energy_uj: u64,
}

pub struct Reader {
    cards: PathBuf,
    proc_root: PathBuf,
    /// Cached device names keyed by sysfs device path so ``pci.ids`` is
    /// searched at most once per card.
    named: HashMap<PathBuf, String>,
    /// Cached static total VRAM per card device path.
    vram_total: HashMap<PathBuf, u64>,
    /// Cached normalised PCI bus ID (e.g. ``0000:00:02.0``) per device path.
    pci_ids: HashMap<PathBuf, Option<String>>,
    /// Previous GT idle-residency counters per Intel card path.
    intel_idle_prev: HashMap<PathBuf, IdleBaseline>,
    /// Previous ``hwmon`` ``energy1_input`` readings per sensor file path.
    energy_prev: HashMap<PathBuf, EnergyBaseline>,
    /// Per-process DRM ``fdinfo`` tracker (only scanned on slow process ticks
    /// for awake DRM nodes).
    fdinfo: FdinfoTracker,
    /// Optional NVIDIA NVML background reader (dormant on non-NVIDIA hosts).
    #[cfg(target_os = "linux")]
    nvidia: Option<gpu_nvidia_linux::Reader>,
}

impl Reader {
    #[cfg(target_os = "linux")]
    pub fn new() -> Self {
        Self {
            cards: PathBuf::from(CARDS),
            proc_root: PathBuf::from(PROC_ROOT),
            named: HashMap::new(),
            vram_total: HashMap::new(),
            pci_ids: HashMap::new(),
            intel_idle_prev: HashMap::new(),
            energy_prev: HashMap::new(),
            fdinfo: FdinfoTracker::default(),
            nvidia: Some(gpu_nvidia_linux::Reader::start()),
        }
    }

    #[cfg(test)]
    fn over(cards: &Path) -> Self {
        Self::over_with_proc(cards, &cards.join("proc"))
    }

    #[cfg(test)]
    fn over_with_proc(cards: &Path, proc_root: &Path) -> Self {
        Self {
            cards: cards.to_path_buf(),
            proc_root: proc_root.to_path_buf(),
            named: HashMap::new(),
            vram_total: HashMap::new(),
            pci_ids: HashMap::new(),
            intel_idle_prev: HashMap::new(),
            energy_prev: HashMap::new(),
            fdinfo: FdinfoTracker::default(),
            #[cfg(target_os = "linux")]
            nvidia: None,
        }
    }

    /// Every readable graphics card on Linux (DRM sysfs + optional NVML),
    /// ordered by total video memory descending, then card number ascending.
    pub fn read_all(&mut self) -> Vec<Gpu> {
        self.read_all_at(Instant::now())
    }

    fn read_all_at(&mut self, now: Instant) -> Vec<Gpu> {
        let mut entries: Vec<(u64, u32, Gpu)> = Vec::new();

        if let Ok(rd) = fs::read_dir(&self.cards) {
            let drm_cards: Vec<(u32, PathBuf, PathBuf, DrmCardKind)> = rd
                .flatten()
                .filter_map(|entry| {
                    let card_name = entry.file_name().to_string_lossy().into_owned();
                    let card = card_number(&card_name)?;
                    let card_dir = entry.path();
                    let device = card_dir.join("device");
                    let kind = classify_drm_card(&card_dir, &device)?;
                    Some((card, card_dir, device, kind))
                })
                .collect();

            for (card, card_dir, device, kind) in drm_cards {
                let name = self
                    .named
                    .entry(device.clone())
                    .or_insert_with(|| name_of(&device))
                    .clone();
                let total = *self
                    .vram_total
                    .entry(device.clone())
                    .or_insert_with(|| read_vram_total(&device));

                // A card the kernel has powered down (a laptop's second one) is
                // left asleep: reading its figures would wake it. Clear any
                // residency/energy/fallback deltas so waking later re-seeds cleanly.
                let asleep = is_runtime_suspended(&device);
                let gpu = if asleep {
                    self.intel_idle_prev.remove(&card_dir);
                    clear_energy_under(&mut self.energy_prev, &device);
                    if let Some(Some(bus_id)) = self.pci_ids.get(&device) {
                        self.fdinfo.clear_card_usage(bus_id);
                    }
                    Gpu {
                        name,
                        usage: 0.0,
                        temp: 0.0,
                        mem: memory(total, 0),
                        power_watts: None,
                        fan_rpm: None,
                    }
                } else {
                    let usage = match &kind {
                        DrmCardKind::BusyPercent => {
                            let Some(busy) = number(&device.join("gpu_busy_percent")) else {
                                continue;
                            };
                            busy.min(100) as f64
                        }
                        DrmCardKind::IntelIdleResidency(paths) => {
                            self.sample_intel_idle_usage(&card_dir, paths, now)
                        }
                        DrmCardKind::IntelFallback => {
                            let pdev = self
                                .pci_ids
                                .entry(device.clone())
                                .or_insert_with(|| pci_bus_id_of(&device))
                                .as_deref();
                            pdev.and_then(|id| self.fdinfo.last_card_usage(id))
                                .unwrap_or(0.0)
                        }
                    };
                    let (temp, power_watts, fan_rpm) =
                        hwmon_sensors(&device, now, &mut self.energy_prev);
                    let used = read_vram_used(&device);
                    Gpu {
                        name,
                        usage,
                        temp: temp.unwrap_or(0.0),
                        mem: memory(total, used),
                        power_watts,
                        fan_rpm,
                    }
                };
                entries.push((total, card, gpu));
            }
        }

        #[cfg(target_os = "linux")]
        if let Some(nvidia) = &self.nvidia {
            for (idx, gpu) in nvidia.read_all().into_iter().enumerate() {
                let approx_bytes = (gpu.mem.total * (1024.0_f64.powi(3))) as u64;
                entries.push((approx_bytes, u32::MAX / 2 + idx as u32, gpu));
            }
        }

        entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        entries.into_iter().map(|(_, _, gpu)| gpu).collect()
    }

    /// How busy each process keeps Linux graphics cards, in percent, by PID,
    /// combining DRM ``fdinfo`` (AMD/Intel) and NVML (NVIDIA). Called only on
    /// the slow process-scan cadence so dormant scan throttling is preserved.
    #[cfg(target_os = "linux")]
    pub fn by_process(&mut self, pids: &[u32]) -> Option<HashMap<u32, f64>> {
        self.by_process_at(pids, Instant::now())
    }

    fn by_process_at(&mut self, pids: &[u32], now: Instant) -> Option<HashMap<u32, f64>> {
        // Re-check awake DRM nodes fresh on each slow scan (before ``read_all``
        // runs on the same tick) so a discrete GPU that just entered runtime
        // suspend is never opened via ``/proc/<pid>/fdinfo``.
        let awake_dri_nodes = discover_awake_dri_nodes(&self.cards);
        let drm = if !awake_dri_nodes.is_empty() {
            self.fdinfo
                .sample(&self.proc_root, pids, &awake_dri_nodes, now)
        } else {
            self.fdinfo.clear_baseline();
            self.fdinfo.supported.then(HashMap::new)
        };
        #[cfg(target_os = "linux")]
        let nvml = self.nvidia.as_ref().and_then(|n| n.by_process());
        #[cfg(not(target_os = "linux"))]
        let nvml = None;
        merge_by_process(drm, nvml)
    }

    /// Computes busy% for an Intel ``i915`` / ``xe`` card from cumulative GT
    /// idle-residency millisecond deltas, returning the busiest GT (clamped to
    /// ``0.0..=100.0``) or ``0.0`` on the initial baseline reading. Preserves
    /// the previous baseline if all sysfs reads transiently fail on a tick.
    fn sample_intel_idle_usage(
        &mut self,
        card_dir: &Path,
        residency_paths: &[PathBuf],
        now: Instant,
    ) -> f64 {
        let mut current = HashMap::with_capacity(residency_paths.len());
        for path in residency_paths {
            if let Some(ms) = number(path) {
                current.insert(path.clone(), ms);
            }
        }
        if current.is_empty() {
            return 0.0;
        }
        let prev = self.intel_idle_prev.insert(
            card_dir.to_path_buf(),
            IdleBaseline {
                at: now,
                residency_ms: current.clone(),
            },
        );
        let Some(prev) = prev else {
            return 0.0;
        };
        let elapsed_ms = now.duration_since(prev.at).as_secs_f64() * 1000.0;
        idle_residency_busy_percent(&prev.residency_ms, &current, elapsed_ms)
    }

    /// The card with the most memory, of those that say how busy they are.
    #[cfg(test)]
    pub fn read(&mut self) -> Option<Gpu> {
        self.read_all().into_iter().next()
    }
}

/// Discovers the set of ``/dev/dri/<node>`` basenames (``card*`` and
/// ``renderD*``) belonging to awake readable DRM cards without reading
/// power-sensitive sysfs counters.
fn discover_awake_dri_nodes(cards_root: &Path) -> HashSet<String> {
    let mut awake_nodes = HashSet::new();
    let mut awake_bus_ids = HashSet::new();
    let mut awake_dev_paths = HashSet::new();

    if let Ok(rd) = fs::read_dir(cards_root) {
        for entry in rd.flatten() {
            let card_name = entry.file_name().to_string_lossy().into_owned();
            if card_number(&card_name).is_none() {
                continue;
            }
            let card_dir = entry.path();
            let device = card_dir.join("device");
            if classify_drm_card(&card_dir, &device).is_none() || is_runtime_suspended(&device) {
                continue;
            }
            awake_nodes.insert(card_name);
            collect_device_drm_nodes(&device, &mut awake_nodes);
            if let Some(bus_id) = pci_bus_id_of(&device) {
                awake_bus_ids.insert(bus_id);
            }
            if let Ok(real_dev) = fs::canonicalize(&device) {
                awake_dev_paths.insert(real_dev);
            }
        }
    }

    if !awake_nodes.is_empty() {
        collect_matching_render_nodes(
            cards_root,
            &awake_bus_ids,
            &awake_dev_paths,
            &mut awake_nodes,
        );
    }
    awake_nodes
}

/// Adds ``card*`` and ``renderD*`` node names listed under ``device/drm/``
/// for an already-verified awake card.
fn collect_device_drm_nodes(device: &Path, into: &mut HashSet<String>) {
    let Ok(rd) = fs::read_dir(device.join("drm")) else {
        return;
    };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if card_number(&name).is_some() || is_render_node_name(&name) {
            into.insert(name);
        }
    }
}

/// Adds top-level ``renderD*`` entries under ``cards_root`` whose PCI device
/// matches an awake readable DRM card and is not runtime-suspended.
fn collect_matching_render_nodes(
    cards_root: &Path,
    awake_bus_ids: &HashSet<String>,
    awake_dev_paths: &HashSet<PathBuf>,
    into: &mut HashSet<String>,
) {
    let Ok(rd) = fs::read_dir(cards_root) else {
        return;
    };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_render_node_name(&name) || into.contains(&name) {
            continue;
        }
        let device = entry.path().join("device");
        if is_runtime_suspended(&device) {
            continue;
        }
        let matches_bus = pci_bus_id_of(&device).is_some_and(|id| awake_bus_ids.contains(&id));
        let matches_path =
            fs::canonicalize(&device).is_ok_and(|real| awake_dev_paths.contains(&real));
        if matches_bus || matches_path {
            into.insert(name);
        }
    }
}

fn is_render_node_name(name: &str) -> bool {
    name.strip_prefix("renderD")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn is_runtime_suspended(device: &Path) -> bool {
    fs::read_to_string(device.join("power/runtime_status"))
        .is_ok_and(|status| status.trim() == "suspended")
}

/// Inspects sysfs directory entries (using path existence only, never reading
/// power-sensitive counters) to decide whether a DRM card is readable.
fn classify_drm_card(card_dir: &Path, device: &Path) -> Option<DrmCardKind> {
    if device.join("gpu_busy_percent").exists() {
        return Some(DrmCardKind::BusyPercent);
    }
    if read_pci_hex_id(device, "vendor") != Some(VENDOR_INTEL) {
        return None;
    }
    let residency_paths = find_intel_idle_residency_paths(card_dir, device);
    if !residency_paths.is_empty() {
        return Some(DrmCardKind::IntelIdleResidency(residency_paths));
    }
    if has_intel_fallback_telemetry(card_dir, device) {
        return Some(DrmCardKind::IntelFallback);
    }
    None
}

/// Discovers Intel GT idle-residency sysfs files across ``i915``
/// (``gt/gt*/rc6_residency_ms`` or legacy ``power/rc6_residency_ms``) and
/// ``xe`` (``device/tile*/gt*/gtidle/idle_residency_ms``). Uses ``exists()``
/// only so runtime-suspended cards are never woken.
fn find_intel_idle_residency_paths(card_dir: &Path, device: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();

    // i915 multi-GT layout: cardN/gt/gt0/rc6_residency_ms
    if let Ok(entries) = fs::read_dir(card_dir.join("gt")) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with("gt") {
                let candidate = entry.path().join("rc6_residency_ms");
                if candidate.exists() {
                    paths.push(candidate);
                }
            }
        }
    }

    // xe multi-tile/multi-GT layout: cardN/device/tile0/gt0/gtidle/idle_residency_ms
    if let Ok(tiles) = fs::read_dir(device) {
        for tile in tiles.flatten() {
            if !tile.file_name().to_string_lossy().starts_with("tile") {
                continue;
            }
            if let Ok(gts) = fs::read_dir(tile.path()) {
                for gt in gts.flatten() {
                    if gt.file_name().to_string_lossy().starts_with("gt") {
                        let candidate = gt.path().join("gtidle/idle_residency_ms");
                        if candidate.exists() {
                            paths.push(candidate);
                        }
                    }
                }
            }
        }
    }

    // i915 legacy single-GT layout: cardN/power/rc6_residency_ms
    if paths.is_empty() {
        let legacy = card_dir.join("power/rc6_residency_ms");
        if legacy.exists() {
            paths.push(legacy);
        }
    }

    paths.sort();
    paths
}

/// Returns ``true`` when an Intel card lacks idle-residency counters (e.g.
/// RC6 disabled) but still exposes genuine ``i915`` / ``xe`` telemetry files
/// (discrete VRAM, ``hwmon`` sensors, or GT frequency sysfs). Keeps bare
/// vendor-only stubs ignored.
fn has_intel_fallback_telemetry(card_dir: &Path, device: &Path) -> bool {
    if device.join("mem_info_vram_total").exists()
        || device.join("lmem_total_bytes").exists()
        || has_xe_tile_vram(device)
        || card_dir.join("gt_act_freq_mhz").exists()
        || card_dir.join("gt/gt0/rps_act_freq_mhz").exists()
        || device.join("tile0/gt0/freq0/act_freq").exists()
    {
        return true;
    }
    if let Ok(hwmons) = fs::read_dir(device.join("hwmon")) {
        for hw in hwmons.flatten() {
            let dir = hw.path();
            if dir.join("temp1_input").exists()
                || dir.join("power1_average").exists()
                || dir.join("power1_input").exists()
                || dir.join("energy1_input").exists()
                || dir.join("fan1_input").exists()
            {
                return true;
            }
        }
    }
    false
}

/// Checks for mainline Linux ``xe`` discrete VRAM files under
/// ``device/tile*/{,memory/}physical_vram_size_bytes`` via ``exists()`` only.
fn has_xe_tile_vram(device: &Path) -> bool {
    let Ok(entries) = fs::read_dir(device) else {
        return false;
    };
    entries.flatten().any(|entry| {
        if !entry.file_name().to_string_lossy().starts_with("tile") {
            return false;
        }
        let tile = entry.path();
        tile.join("physical_vram_size_bytes").exists()
            || tile.join("memory/physical_vram_size_bytes").exists()
    })
}

/// Sums discrete VRAM bytes published by mainline Linux ``xe`` across all
/// tiles (``tile*/physical_vram_size_bytes`` or
/// ``tile*/memory/physical_vram_size_bytes``).
fn read_xe_tile_vram_total(device: &Path) -> Option<u64> {
    let entries = fs::read_dir(device).ok()?;
    let mut sum = 0u64;
    let mut found = false;
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with("tile") {
            continue;
        }
        let tile = entry.path();
        let bytes = number(&tile.join("physical_vram_size_bytes"))
            .or_else(|| number(&tile.join("memory/physical_vram_size_bytes")));
        if let Some(b) = bytes {
            sum = sum.saturating_add(b);
            found = true;
        }
    }
    found.then_some(sum)
}

/// Computes the busiest GT's utilisation percentage from cumulative idle
/// residency millisecond deltas across ``elapsed_ms``. Counters that reset
/// (``cur < prev``) contribute nothing; returns ``0.0`` if no GT has a valid
/// pair or ``elapsed_ms`` is non-positive.
fn idle_residency_busy_percent(
    prev: &HashMap<PathBuf, u64>,
    now: &HashMap<PathBuf, u64>,
    elapsed_ms: f64,
) -> f64 {
    if !elapsed_ms.is_finite() || elapsed_ms <= 0.0 {
        return 0.0;
    }
    let mut max_busy = 0.0_f64;
    for (path, &cur_ms) in now {
        let Some(&old_ms) = prev.get(path) else {
            continue;
        };
        if cur_ms < old_ms {
            continue;
        }
        let delta_idle = (cur_ms - old_ms) as f64;
        let idle_share = (delta_idle / elapsed_ms).clamp(0.0, 1.0);
        let busy = super::round1(((1.0 - idle_share) * 100.0).clamp(0.0, 100.0));
        max_busy = max_busy.max(busy);
    }
    max_busy
}

fn read_vram_total(device: &Path) -> u64 {
    number(&device.join("mem_info_vram_total"))
        .or_else(|| number(&device.join("lmem_total_bytes")))
        .or_else(|| read_xe_tile_vram_total(device))
        .unwrap_or(0)
}

fn read_vram_used(device: &Path) -> u64 {
    number(&device.join("mem_info_vram_used"))
        .or_else(|| number(&device.join("lmem_used_bytes")))
        .unwrap_or(0)
}

fn clear_energy_under(energy_prev: &mut HashMap<PathBuf, EnergyBaseline>, device: &Path) {
    energy_prev.retain(|path, _| !path.starts_with(device));
}

/// Extracts the normalised PCI bus ID (``0000:00:02.0``) for a DRM ``device``
/// directory from ``uevent`` (``PCI_SLOT_NAME=...``) or its canonical directory
/// name.
fn pci_bus_id_of(device: &Path) -> Option<String> {
    if let Ok(uevent) = fs::read_to_string(device.join("uevent")) {
        for line in uevent.lines() {
            if let Some(slot) = line.strip_prefix("PCI_SLOT_NAME=")
                && let Some(norm) = gpu_nvidia_linux::normalise_pci_bus_id(slot)
            {
                return Some(norm);
            }
        }
    }
    let real = fs::canonicalize(device).ok()?;
    let base = real.file_name()?.to_string_lossy();
    gpu_nvidia_linux::normalise_pci_bus_id(&base)
}

/// The number of a card: 0 for ``card0``, and none for ``card0-DP-1``
/// (one of its outputs) or ``renderD128``.
fn card_number(name: &str) -> Option<u32> {
    name.strip_prefix("card")
        .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))?
        .parse()
        .ok()
}

fn number(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn read_pci_hex_id(device: &Path, file: &str) -> Option<u16> {
    let text = fs::read_to_string(device.join(file)).ok()?;
    u16::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok()
}

/// Reads the card's temperature (°C), power draw (W) and cooling fan (RPM)
/// from a single scan of its ``hwmon`` directory. Scans ``temp*_input`` in
/// deterministic name order, prefers ``power1_average`` / ``power1_input``
/// (µW) and falls back to ``energy1_input`` (µJ delta, common on Intel
/// ``i915`` / ``xe``).
fn hwmon_sensors(
    device: &Path,
    now: Instant,
    energy_prev: &mut HashMap<PathBuf, EnergyBaseline>,
) -> (Option<f64>, Option<f64>, Option<u32>) {
    let Ok(sensors) = fs::read_dir(device.join("hwmon")) else {
        return (None, None, None);
    };
    let mut hwmon_dirs: Vec<PathBuf> = sensors.flatten().map(|e| e.path()).collect();
    hwmon_dirs.sort();

    let mut temps = Vec::new();
    let mut power_watts = None;
    let mut fan_rpm = None;
    let mut energy_file: Option<(PathBuf, u64)> = None;

    for dir in hwmon_dirs {
        if let Ok(files) = fs::read_dir(&dir) {
            let mut temp_paths: Vec<PathBuf> = files
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name();
                    let s = name.to_string_lossy();
                    (s.starts_with("temp") && s.ends_with("_input")).then(|| e.path())
                })
                .collect();
            temp_paths.sort();
            for path in temp_paths {
                if let Some(milli) = number(&path) {
                    temps.push(milli);
                }
            }
        }
        if power_watts.is_none() {
            power_watts = number(&dir.join("power1_average"))
                .or_else(|| number(&dir.join("power1_input")))
                .and_then(plausible_power_uw);
        }
        if power_watts.is_none() && energy_file.is_none() {
            let path = dir.join("energy1_input");
            if let Some(uj) = number(&path) {
                energy_file = Some((path, uj));
            }
        }
        if fan_rpm.is_none() {
            fan_rpm = number(&dir.join("fan1_input")).and_then(plausible_fan_rpm);
        }
    }

    if power_watts.is_none()
        && let Some((path, cur_uj)) = energy_file
    {
        let prev = energy_prev.insert(
            path,
            EnergyBaseline {
                at: now,
                energy_uj: cur_uj,
            },
        );
        if let Some(prev) = prev {
            let elapsed_secs = now.duration_since(prev.at).as_secs_f64();
            power_watts = energy_delta_watts(prev.energy_uj, cur_uj, elapsed_secs);
        }
    }

    (first_plausible(temps), power_watts, fan_rpm)
}

fn plausible_power_uw(microwatts: u64) -> Option<f64> {
    plausible_power_w(microwatts as f64 / 1_000_000.0)
}

fn plausible_power_w(watts: f64) -> Option<f64> {
    if !watts.is_finite() {
        return None;
    }
    let rounded = super::round1(watts);
    (0.5..=2000.0).contains(&rounded).then_some(rounded)
}

/// Converts a delta of cumulative ``hwmon`` ``energy1_input`` microjoules over
/// ``elapsed_secs`` into plausible watts.
fn energy_delta_watts(prev_uj: u64, cur_uj: u64, elapsed_secs: f64) -> Option<f64> {
    if cur_uj < prev_uj || !elapsed_secs.is_finite() || elapsed_secs <= 0.0 {
        return None;
    }
    let delta_uj = (cur_uj - prev_uj) as f64;
    plausible_power_w(delta_uj / 1_000_000.0 / elapsed_secs)
}

fn plausible_fan_rpm(rpm: u64) -> Option<u32> {
    let rpm = u32::try_from(rpm).ok()?;
    (1..=20_000).contains(&rpm).then_some(rpm)
}

/// The first of some readings, in thousandths of a °C, that a card could
/// really be at, in °C. A sensor that reads 0, or hundreds of degrees,
/// is passed over for the next, not taken and then thrown away.
fn first_plausible(readings: impl IntoIterator<Item = u64>) -> Option<f64> {
    readings
        .into_iter()
        .map(|milli| super::round1(milli as f64 / 1000.0))
        .find(|celsius| (5.0..=125.0).contains(celsius))
}

/// What the card is called: its maker, and its model where the system
/// has the list that says.
fn name_of(device: &Path) -> String {
    let (Some(vendor), Some(model)) = (
        read_pci_hex_id(device, "vendor"),
        read_pci_hex_id(device, "device"),
    ) else {
        return "Graphics card".to_string();
    };
    let listed = PCI_IDS
        .iter()
        .find_map(|path| fs::read_to_string(path).ok())
        .and_then(|ids| model_in(&ids, vendor, model));
    name_from(vendor, listed.as_deref())
}

fn name_from(vendor: u16, model: Option<&str>) -> String {
    let maker = match vendor {
        0x1002 => "AMD",
        0x10de => "NVIDIA",
        VENDOR_INTEL => "Intel",
        _ => "",
    };
    match (maker, model) {
        ("", None) => "Graphics card".to_string(),
        ("", Some(model)) => model.to_string(),
        (maker, None) => format!("{maker} graphics"),
        (maker, Some(model)) => {
            let trimmed = model.trim();
            if trimmed
                .get(..maker.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(maker))
                && trimmed
                    .as_bytes()
                    .get(maker.len())
                    .is_none_or(|b| b.is_ascii_whitespace())
            {
                trimmed.to_string()
            } else {
                format!("{maker} {trimmed}")
            }
        }
    }
}

/// Looks a device up in ``pci.ids``: makers start a line with their id,
/// and their devices follow, each on a line indented by one tab. The
/// marketing name is the part in square brackets, where there is one:
/// "Navi 21 [Radeon RX 6800/6800 XT / 6900 XT]".
fn model_in(ids: &str, vendor: u16, model: u16) -> Option<String> {
    let vendor = format!("{vendor:04x}  ");
    let model = format!("\t{model:04x}  ");
    let line = ids
        .lines()
        .skip_while(|line| !line.starts_with(&vendor))
        .skip(1)
        .take_while(|line| line.starts_with('\t') || line.starts_with('#'))
        .find(|line| line.starts_with(&model))?;
    let described = line[model.len()..].trim();
    let name = match (described.find('['), described.rfind(']')) {
        (Some(open), Some(close)) if open < close => &described[open + 1..close],
        _ => described,
    };
    (!name.is_empty()).then(|| name.to_string())
}

// ─── Linux DRM fdinfo per-process GPU utilisation ─────────────────────────

/// Parsed engine counters from one ``/proc/<pid>/fdinfo/<fd>`` file belonging
/// to a DRM device (``amdgpu``, ``i915``, or ``xe``).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct FdinfoClient {
    pdev: String,
    client_id: String,
    /// ``drm-engine-<name>: <N> ns`` cumulative execution nanoseconds.
    engine_ns: HashMap<String, u64>,
    /// ``drm-cycles-<name>`` and ``drm-total-cycles-<name>`` (``xe``).
    engine_cycles: HashMap<String, (u64, u64)>,
    /// Optional ``drm-engine-capacity-<name>: <M>`` (>= 1, defaults to 1).
    engine_capacity: HashMap<String, u64>,
}

/// Parses one DRM ``fdinfo`` text body into an ``FdinfoClient``, returning
/// ``None`` if the file does not describe a DRM client with engine counters.
fn parse_fdinfo(raw: &str) -> Option<FdinfoClient> {
    let mut client = FdinfoClient::default();
    let mut cycles: HashMap<String, u64> = HashMap::new();
    let mut total_cycles: HashMap<String, u64> = HashMap::new();

    for line in raw.lines() {
        let Some((key, val)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim();
        if key == "drm-pdev" {
            client.pdev = gpu_nvidia_linux::normalise_pci_bus_id(val)
                .unwrap_or_else(|| val.to_ascii_lowercase());
        } else if key == "drm-client-id" {
            client.client_id = val.to_string();
        } else if let Some(engine) = key.strip_prefix("drm-engine-capacity-") {
            if !engine.is_empty()
                && let Ok(cap) = val.parse::<u64>()
                && cap >= 1
            {
                client.engine_capacity.insert(engine.to_string(), cap);
            }
        } else if let Some(engine) = key.strip_prefix("drm-engine-") {
            if !engine.is_empty()
                && let Some(ns) = parse_fdinfo_time_ns(val)
            {
                client.engine_ns.insert(engine.to_string(), ns);
            }
        } else if let Some(engine) = key.strip_prefix("drm-cycles-") {
            if !engine.is_empty()
                && let Ok(c) = val.parse::<u64>()
            {
                cycles.insert(engine.to_string(), c);
            }
        } else if let Some(engine) = key.strip_prefix("drm-total-cycles-")
            && !engine.is_empty()
            && let Ok(t) = val.parse::<u64>()
        {
            total_cycles.insert(engine.to_string(), t);
        }
    }

    for (engine, total) in total_cycles {
        if let Some(&busy) = cycles.get(&engine) {
            client.engine_cycles.insert(engine, (busy, total));
        }
    }

    let has_ns = !client.engine_ns.is_empty();
    let has_cycles = client.engine_cycles.values().any(|&(_, total)| total > 0);
    (has_ns || has_cycles).then_some(client)
}

/// Parses a ``drm-engine-<name>`` duration value such as ``"123456789 ns"``
/// (or ``us`` / ``ms``) into nanoseconds.
fn parse_fdinfo_time_ns(val: &str) -> Option<u64> {
    let mut parts = val.split_whitespace();
    let num = parts.next()?.parse::<u64>().ok()?;
    let unit = parts.next().unwrap_or("ns");
    match unit {
        "ns" => Some(num),
        "us" | "µs" => Some(num.saturating_mul(1_000)),
        "ms" => Some(num.saturating_mul(1_000_000)),
        _ => None,
    }
}

/// Deduplicated client key within one scan: ``(pid, pdev, client_id)``.
type ClientKey = (u32, String, String);

#[derive(Clone, Debug)]
struct FdinfoSnapshot {
    at: Instant,
    clients: HashMap<ClientKey, FdinfoClient>,
}

/// Computes per-PID and per-PCI-device busiest-engine utilisation percentages
/// between two DRM ``fdinfo`` snapshots ``elapsed_secs`` apart.
fn compute_fdinfo_deltas(
    prev: &HashMap<ClientKey, FdinfoClient>,
    now: &HashMap<ClientKey, FdinfoClient>,
    elapsed_secs: f64,
) -> (HashMap<u32, f64>, HashMap<String, f64>) {
    if !elapsed_secs.is_finite() || elapsed_secs <= 0.0 {
        return (HashMap::new(), HashMap::new());
    }
    let elapsed_ns = elapsed_secs * 1_000_000_000.0;

    // Sum per-engine shares across distinct client IDs belonging to the same
    // PID on the same GPU, and across all PIDs on the same GPU.
    let mut pid_gpu_engine: HashMap<(u32, String, String), f64> = HashMap::new();
    let mut gpu_engine: HashMap<(String, String), f64> = HashMap::new();

    for (key, cur) in now {
        let Some(old) = prev.get(key) else {
            continue;
        };
        let (pid, pdev, _) = key;

        for (engine, &cur_ns) in &cur.engine_ns {
            if cur.engine_cycles.contains_key(engine) {
                continue;
            }
            let Some(&old_ns) = old.engine_ns.get(engine) else {
                continue;
            };
            if cur_ns < old_ns {
                continue;
            }
            let cap = cur.engine_capacity.get(engine).copied().unwrap_or(1).max(1) as f64;
            let pct = ((cur_ns - old_ns) as f64 / (elapsed_ns * cap)) * 100.0;
            if pct.is_finite() && pct > 0.0 {
                *pid_gpu_engine
                    .entry((*pid, pdev.clone(), engine.clone()))
                    .or_default() += pct;
                *gpu_engine
                    .entry((pdev.clone(), engine.clone()))
                    .or_default() += pct;
            }
        }

        for (engine, &(cur_c, cur_t)) in &cur.engine_cycles {
            let Some(&(old_c, old_t)) = old.engine_cycles.get(engine) else {
                continue;
            };
            if cur_c < old_c || cur_t <= old_t {
                continue;
            }
            let cap = cur.engine_capacity.get(engine).copied().unwrap_or(1).max(1) as f64;
            let pct = ((cur_c - old_c) as f64 / ((cur_t - old_t) as f64 * cap)) * 100.0;
            if pct.is_finite() && pct > 0.0 {
                *pid_gpu_engine
                    .entry((*pid, pdev.clone(), engine.clone()))
                    .or_default() += pct;
                *gpu_engine
                    .entry((pdev.clone(), engine.clone()))
                    .or_default() += pct;
            }
        }
    }

    let mut by_pid: HashMap<u32, f64> = HashMap::new();
    for ((pid, _, _), pct) in pid_gpu_engine {
        let clamped = super::round2(pct.min(100.0));
        if clamped > 0.0 {
            by_pid
                .entry(pid)
                .and_modify(|best| *best = best.max(clamped))
                .or_insert(clamped);
        }
    }

    let mut by_pdev: HashMap<String, f64> = HashMap::new();
    for ((pdev, _), pct) in gpu_engine {
        if pdev.is_empty() {
            continue;
        }
        let clamped = super::round1(pct.min(100.0));
        by_pdev
            .entry(pdev)
            .and_modify(|best| *best = best.max(clamped))
            .or_insert(clamped);
    }

    (by_pid, by_pdev)
}

/// Tracks previous ``/proc/<pid>/fdinfo`` DRM client counters across slow
/// process scans.
#[derive(Default)]
struct FdinfoTracker {
    prev: Option<FdinfoSnapshot>,
    /// Sticky once at least one DRM ``fdinfo`` engine line has been observed
    /// on this host so idle periods return ``Some(empty)`` rather than hiding
    /// the GPU column.
    supported: bool,
    /// Most recent per-PCI-device aggregate busy% (fallback for Intel cards
    /// without idle-residency sysfs).
    last_by_pdev: HashMap<String, f64>,
}

impl FdinfoTracker {
    fn clear_baseline(&mut self) {
        self.prev = None;
        self.last_by_pdev.clear();
    }

    fn clear_card_usage(&mut self, pdev: &str) {
        self.last_by_pdev.remove(pdev);
    }

    fn last_card_usage(&self, pdev: &str) -> Option<f64> {
        self.last_by_pdev.get(pdev).copied()
    }

    fn sample(
        &mut self,
        proc_root: &Path,
        pids: &[u32],
        awake_dri_nodes: &HashSet<String>,
        now: Instant,
    ) -> Option<HashMap<u32, f64>> {
        let clients = scan_proc_fdinfo(proc_root, pids, awake_dri_nodes);
        self.sample_clients(clients, now)
    }

    fn sample_clients(
        &mut self,
        clients: HashMap<ClientKey, FdinfoClient>,
        now: Instant,
    ) -> Option<HashMap<u32, f64>> {
        let was_supported = self.supported;
        if !clients.is_empty() {
            self.supported = true;
        }

        let prev = self.prev.replace(FdinfoSnapshot {
            at: now,
            clients: clients.clone(),
        });
        let Some(prev) = prev else {
            // Startup seed has no previous baseline yet; after a runtime-PM
            // wake-up, preserve ``Some(empty)`` so the UI GPU column does not
            // flicker off for one scan interval.
            return was_supported.then(HashMap::new);
        };

        let elapsed = now.duration_since(prev.at).as_secs_f64();
        let (by_pid, by_pdev) = compute_fdinfo_deltas(&prev.clients, &clients, elapsed);
        self.last_by_pdev = by_pdev;
        self.supported.then_some(by_pid)
    }
}

/// Scans ``proc_root/<pid>/fd`` for symlinks pointing to an awake node in
/// ``awake_dri_nodes`` (under ``/dev/dri/``) and parses matching
/// ``proc_root/<pid>/fdinfo/<fd>`` files, deduplicating shared
/// ``(pdev, client_id)`` descriptors within each PID.
fn scan_proc_fdinfo(
    proc_root: &Path,
    pids: &[u32],
    awake_dri_nodes: &HashSet<String>,
) -> HashMap<ClientKey, FdinfoClient> {
    let mut clients = HashMap::new();
    if awake_dri_nodes.is_empty() {
        return clients;
    }

    for &pid in pids {
        let pid_dir = proc_root.join(pid.to_string());
        let Ok(fds) = fs::read_dir(pid_dir.join("fd")) else {
            continue;
        };
        let mut seen_for_pid: HashSet<(String, String)> = HashSet::new();

        for fd_entry in fds.flatten() {
            let Ok(target) = fs::read_link(fd_entry.path()) else {
                continue;
            };
            let Some(node) = dri_node_name(&target) else {
                continue;
            };
            if !awake_dri_nodes.contains(node) {
                continue;
            }
            let fd_name = fd_entry.file_name();
            let Ok(raw) = fs::read_to_string(pid_dir.join("fdinfo").join(&fd_name)) else {
                continue;
            };
            let Some(client) = parse_fdinfo(&raw) else {
                continue;
            };
            let dedup_id = if client.client_id.is_empty() {
                format!("fd:{}", fd_name.to_string_lossy())
            } else {
                client.client_id.clone()
            };
            if seen_for_pid.insert((client.pdev.clone(), dedup_id.clone())) {
                clients.insert((pid, client.pdev.clone(), dedup_id), client);
            }
        }
    }

    clients
}

/// Extracts the bare DRM node name (e.g. ``"renderD128"`` or ``"card0"``) from
/// a ``/proc/<pid>/fd/<fd>`` symlink target under ``/dev/dri/``, stripping any
/// trailing ``" (deleted)"`` marker appended by the kernel.
fn dri_node_name(target: &Path) -> Option<&str> {
    let raw = target.to_str()?;
    let trimmed = raw.strip_suffix(" (deleted)").unwrap_or(raw);
    let node = trimmed.strip_prefix("/dev/dri/")?;
    (!node.is_empty() && !node.contains('/')).then_some(node)
}

/// Combines DRM ``fdinfo`` and NVML per-process GPU maps, keeping the busiest
/// figure when a process uses both an integrated/AMD GPU and an NVIDIA GPU.
fn merge_by_process(
    drm: Option<HashMap<u32, f64>>,
    nvml: Option<HashMap<u32, f64>>,
) -> Option<HashMap<u32, f64>> {
    match (drm, nvml) {
        (None, None) => None,
        (Some(map), None) | (None, Some(map)) => Some(map),
        (Some(mut a), Some(b)) => {
            for (pid, pct) in b {
                if !pct.is_finite() || pct <= 0.0 {
                    continue;
                }
                let clamped = pct.min(100.0);
                a.entry(pid)
                    .and_modify(|cur| *cur = cur.max(clamped))
                    .or_insert(clamped);
            }
            Some(a)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use super::{
        FdinfoClient, FdinfoTracker, Reader, card_number, compute_fdinfo_deltas,
        discover_awake_dri_nodes, dri_node_name, energy_delta_watts, first_plausible,
        idle_residency_busy_percent, merge_by_process, model_in, name_from, parse_fdinfo,
    };

    /// A made-up ``/sys/class/drm`` in the temporary folder, removed
    /// again when dropped.
    struct Cards(PathBuf);

    impl Cards {
        fn new(test: &str) -> Cards {
            let root =
                std::env::temp_dir().join(format!("vigil-gpu-{test}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Cards(root)
        }

        fn write(&self, file: &str, text: &str) {
            let path = self.0.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        /// A card that reports the way ``amdgpu`` does.
        fn card(&self, name: &str, busy: u32, total_gib: u64, used_gib: u64) {
            let gib = 1024 * 1024 * 1024;
            self.write(
                &format!("{name}/device/gpu_busy_percent"),
                &format!("{busy}\n"),
            );
            self.write(
                &format!("{name}/device/mem_info_vram_total"),
                &format!("{}\n", total_gib * gib),
            );
            self.write(
                &format!("{name}/device/mem_info_vram_used"),
                &format!("{}\n", used_gib * gib),
            );
            // An id no list of devices has, so the name doesn't depend
            // on what this machine has installed.
            self.write(&format!("{name}/device/vendor"), "0x1002\n");
            self.write(&format!("{name}/device/device"), "0xffff\n");
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Cards {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_whole_cards_are_cards() {
        assert_eq!(card_number("card0"), Some(0));
        assert_eq!(card_number("card12"), Some(12));
        assert_eq!(card_number("card0-DP-1"), None);
        assert_eq!(card_number("renderD128"), None);
        assert_eq!(card_number("card"), None);
        assert_eq!(card_number("card+1"), None);
        assert_eq!(card_number("version"), None);
    }

    #[test]
    fn reads_a_card_the_way_amdgpu_reports_it() {
        let cards = Cards::new("reads");
        cards.card("card0", 37, 16, 4);
        cards.write("card0/device/hwmon/hwmon3/temp1_input", "61500\n");
        cards.write("card0/device/hwmon/hwmon3/power1_average", "142600000\n");
        cards.write("card0/device/hwmon/hwmon3/fan1_input", "1450\n");
        // One of its outputs, which is not a card.
        cards.write("card0-DP-1/status", "connected\n");
        let gpu = Reader::over(cards.path()).read().expect("a card");
        assert_eq!(gpu.name, "AMD graphics");
        assert_eq!(gpu.usage, 37.0);
        assert_eq!(gpu.temp, 61.5);
        assert_eq!(gpu.power_watts, Some(142.6));
        assert_eq!(gpu.fan_rpm, Some(1450));
        assert_eq!(
            (gpu.mem.total, gpu.mem.used, gpu.mem.percent),
            (16.0, 4.0, 25.0)
        );
    }

    #[test]
    fn reads_intel_i915_and_xe_cards_via_idle_residency_and_hwmon_energy() {
        let cards = Cards::new("intel");
        let gib = 1024 * 1024 * 1024u64;
        // Intel i915 integrated GPU with multi-GT rc6_residency_ms and energy1_input.
        cards.write("card0/device/vendor", "0x8086\n");
        cards.write("card0/device/device", "0xffff\n");
        cards.write("card0/gt/gt0/rc6_residency_ms", "10000\n");
        cards.write("card0/gt/gt1/rc6_residency_ms", "20000\n");
        cards.write("card0/device/hwmon/hwmon0/temp1_input", "0\n");
        cards.write("card0/device/hwmon/hwmon0/temp2_input", "53200\n");
        cards.write("card0/device/hwmon/hwmon0/energy1_input", "100000000\n");

        // Intel Arc discrete GPU on xe driver with tile0/gt0/gtidle/idle_residency_ms & lmem.
        cards.write("card1/device/vendor", "0x8086\n");
        cards.write("card1/device/device", "0xfffe\n");
        cards.write("card1/device/lmem_total_bytes", &format!("{}\n", 8 * gib));
        cards.write("card1/device/lmem_used_bytes", &format!("{}\n", 2 * gib));
        cards.write("card1/device/tile0/gt0/gtidle/idle_residency_ms", "5000\n");
        cards.write("card1/device/hwmon/hwmon1/temp1_input", "64000\n");
        cards.write("card1/device/hwmon/hwmon1/fan1_input", "1800\n");

        let mut reader = Reader::over(cards.path());
        let t0 = Instant::now();
        let first = reader.read_all_at(t0);
        assert_eq!(first.len(), 2);
        // Discrete 8 GiB Arc sorts ahead of integrated 0 GiB card.
        assert_eq!(first[0].name, "Intel graphics");
        assert_eq!(first[0].usage, 0.0);
        assert_eq!(first[0].temp, 64.0);
        assert_eq!(first[0].fan_rpm, Some(1800));
        assert_eq!(
            (first[0].mem.total, first[0].mem.used, first[0].mem.percent),
            (8.0, 2.0, 25.0)
        );
        assert_eq!(first[1].usage, 0.0);
        assert_eq!(first[1].temp, 53.2);
        assert_eq!(first[1].power_watts, None);

        // Advance 1 second:
        // - card0 gt0 spent 900ms idle (10% busy), gt1 spent 400ms idle (60% busy) -> 60%
        // - card0 consumed 18.5 J -> 18.5 W
        // - card1 spent 250ms idle (75% busy)
        cards.write("card0/gt/gt0/rc6_residency_ms", "10900\n");
        cards.write("card0/gt/gt1/rc6_residency_ms", "20400\n");
        cards.write("card0/device/hwmon/hwmon0/energy1_input", "118500000\n");
        cards.write("card1/device/tile0/gt0/gtidle/idle_residency_ms", "5250\n");

        let second = reader.read_all_at(t0 + Duration::from_secs(1));
        assert_eq!(second[0].usage, 75.0);
        assert_eq!(second[1].usage, 60.0);
        assert_eq!(second[1].power_watts, Some(18.5));
    }

    #[test]
    fn suspended_intel_card_is_not_woken_and_reseeds_cleanly_on_wake() {
        let cards = Cards::new("intel-sleep");
        let gib = 1024 * 1024 * 1024u64;
        cards.write("card0/device/vendor", "0x8086\n");
        cards.write("card0/device/device", "0xffff\n");
        cards.write("card0/device/lmem_total_bytes", &format!("{}\n", 8 * gib));
        cards.write("card0/device/lmem_used_bytes", &format!("{}\n", 3 * gib));
        cards.write("card0/power/rc6_residency_ms", "1000\n");
        cards.write("card0/device/hwmon/hwmon0/temp1_input", "55000\n");

        let mut reader = Reader::over(cards.path());
        let t0 = Instant::now();
        let _ = reader.read_all_at(t0);

        // Card enters runtime suspend: telemetry reads are skipped and baseline clears.
        cards.write("card0/device/power/runtime_status", "suspended\n");
        let sleeping = reader.read_all_at(t0 + Duration::from_secs(1));
        assert_eq!(sleeping.len(), 1);
        assert_eq!(
            (
                sleeping[0].usage,
                sleeping[0].temp,
                sleeping[0].mem.total,
                sleeping[0].mem.used
            ),
            (0.0, 0.0, 8.0, 0.0)
        );

        // Card wakes back up: first awake tick re-seeds baseline cleanly (0% instead of bogus spike).
        cards.write("card0/device/power/runtime_status", "active\n");
        cards.write("card0/power/rc6_residency_ms", "1050\n");
        let woke = reader.read_all_at(t0 + Duration::from_secs(10));
        assert_eq!(woke[0].usage, 0.0);
        assert_eq!(woke[0].temp, 55.0);

        // Next tick computes genuine delta from the wake baseline.
        cards.write("card0/power/rc6_residency_ms", "1550\n");
        let active = reader.read_all_at(t0 + Duration::from_secs(11));
        assert_eq!(active[0].usage, 50.0);
    }

    #[test]
    fn the_card_with_the_most_memory_is_the_one_shown() {
        let cards = Cards::new("most");
        cards.card("card0", 5, 2, 1);
        cards.card("card1", 80, 12, 6);
        let all = Reader::over(cards.path()).read_all();
        assert_eq!(all.len(), 2);
        assert_eq!((all[0].usage, all[0].mem.total), (80.0, 12.0));
        assert_eq!((all[1].usage, all[1].mem.total), (5.0, 2.0));
        let gpu = Reader::over(cards.path()).read().expect("a card");
        assert_eq!((gpu.usage, gpu.mem.total), (80.0, 12.0));
    }

    #[test]
    fn of_two_cards_alike_the_lowest_numbered_is_shown() {
        let cards = Cards::new("tie");
        // card10 comes before card2 by name, not by number.
        cards.card("card10", 70, 8, 1);
        cards.card("card2", 20, 8, 1);
        let gpu = Reader::over(cards.path()).read().expect("a card");
        assert_eq!(gpu.usage, 20.0);
    }

    #[test]
    fn a_card_that_does_not_say_how_busy_it_is_is_no_reading() {
        let cards = Cards::new("silent");
        // A bare vendor-only stub without any driver telemetry produces no card.
        cards.write("card0/device/vendor", "0x8086\n");
        assert_eq!(Reader::over(cards.path()).read(), None);
        // And a machine with no cards at all, or no such folder.
        assert_eq!(Reader::over(&cards.path().join("none")).read(), None);
    }

    #[test]
    fn a_sleeping_card_is_not_woken() {
        let cards = Cards::new("asleep");
        cards.card("card1", 99, 8, 3);
        cards.write("card1/device/power/runtime_status", "suspended\n");
        let gpu = Reader::over(cards.path()).read().expect("a card");
        assert_eq!((gpu.usage, gpu.mem.used, gpu.mem.total), (0.0, 0.0, 8.0));
    }

    #[test]
    fn a_missing_temperature_is_none() {
        let cards = Cards::new("cold");
        cards.card("card0", 1, 8, 1);
        assert_eq!(Reader::over(cards.path()).read().unwrap().temp, 0.0);
    }

    #[test]
    fn the_first_plausible_reading_is_the_temperature() {
        // In the order given, which a folder's listing can't shuffle.
        assert_eq!(first_plausible([0, 254_000, 48_000]), Some(48.0));
        assert_eq!(first_plausible([48_000, 61_500]), Some(48.0));
        assert_eq!(first_plausible([0, 254_000]), None);
        assert_eq!(first_plausible([]), None);
        // Rounded to a tenth first, then held to 5 °C to 125 °C.
        assert_eq!(first_plausible([4_949, 125_100]), None);
        assert_eq!(first_plausible([4_950]), Some(5.0));
        assert_eq!(first_plausible([125_000]), Some(125.0));
    }

    #[test]
    fn a_sensor_that_reads_nonsense_is_passed_over() {
        let cards = Cards::new("sensors");
        cards.card("card0", 1, 8, 1);
        cards.write("card0/device/hwmon/hwmon0/temp1_input", "0\n");
        cards.write("card0/device/hwmon/hwmon1/temp1_input", "254000\n");
        cards.write("card0/device/hwmon/hwmon2/temp1_input", "48000\n");
        assert_eq!(Reader::over(cards.path()).read().unwrap().temp, 48.0);
        // And none that make sense is no temperature.
        cards.write("card0/device/hwmon/hwmon2/temp1_input", "0\n");
        assert_eq!(Reader::over(cards.path()).read().unwrap().temp, 0.0);
    }

    #[test]
    fn idle_residency_and_energy_delta_handle_resets_and_bounds() {
        let p0 = PathBuf::from("gt0");
        let prev = HashMap::from([(p0.clone(), 5000u64)]);
        // Counter reset (cur < prev) reports 0.0 cleanly.
        assert_eq!(
            idle_residency_busy_percent(&prev, &HashMap::from([(p0.clone(), 100)]), 1000.0),
            0.0
        );
        // Idle delta exceeding elapsed clamps cleanly to 0% busy.
        assert_eq!(
            idle_residency_busy_percent(&prev, &HashMap::from([(p0.clone(), 7000)]), 1000.0),
            0.0
        );
        // Zero idle delta over elapsed = 100% busy.
        assert_eq!(
            idle_residency_busy_percent(&prev, &HashMap::from([(p0, 5000)]), 1000.0),
            100.0
        );

        assert_eq!(energy_delta_watts(10_000_000, 5_000_000, 1.0), None);
        assert_eq!(energy_delta_watts(10_000_000, 10_200_000, 1.0), None);
        assert_eq!(energy_delta_watts(10_000_000, 25_400_000, 1.0), Some(15.4));
        assert_eq!(energy_delta_watts(10_000_000, 25_400_000, 0.0), None);
    }

    #[test]
    fn parses_amdgpu_i915_and_xe_fdinfo_and_computes_deltas() {
        let amd_t0 = "\
pos:\t0
flags:\t02100002
drm-driver:\tamdgpu
drm-client-id:\t19
drm-pdev:\t0000:03:00.0
drm-engine-gfx:\t1000000000 ns
drm-engine-enc:\t0 ns
";
        let amd_t1 = "\
drm-driver:\tamdgpu
drm-client-id:\t19
drm-pdev:\t0000:03:00.0
drm-engine-gfx:\t1600000000 ns
drm-engine-enc:\t250000000 ns
";
        let xe_t0 = "\
drm-driver:\txe
drm-client-id:\t4
drm-pdev:\t0000:00:02.0
drm-cycles-rcs:\t1000
drm-total-cycles-rcs:\t10000
drm-cycles-vcs:\t2000
drm-total-cycles-vcs:\t10000
drm-engine-capacity-vcs:\t2
";
        let xe_t1 = "\
drm-driver:\txe
drm-client-id:\t4
drm-pdev:\t0000:00:02.0
drm-cycles-rcs:\t1300
drm-total-cycles-rcs:\t11000
drm-cycles-vcs:\t3000
drm-total-cycles-vcs:\t11000
drm-engine-capacity-vcs:\t2
";

        let c_amd0 = parse_fdinfo(amd_t0).expect("amdgpu fdinfo");
        let c_amd1 = parse_fdinfo(amd_t1).expect("amdgpu fdinfo");
        let c_xe0 = parse_fdinfo(xe_t0).expect("xe fdinfo");
        let c_xe1 = parse_fdinfo(xe_t1).expect("xe fdinfo");
        assert_eq!(parse_fdinfo("pos:\t0\nflags:\t02000002\n"), None);

        let prev = HashMap::from([
            (
                (100u32, c_amd0.pdev.clone(), c_amd0.client_id.clone()),
                c_amd0,
            ),
            ((200u32, c_xe0.pdev.clone(), c_xe0.client_id.clone()), c_xe0),
        ]);
        let now = HashMap::from([
            (
                (100u32, c_amd1.pdev.clone(), c_amd1.client_id.clone()),
                c_amd1,
            ),
            ((200u32, c_xe1.pdev.clone(), c_xe1.client_id.clone()), c_xe1),
        ]);

        // 2 seconds elapsed:
        // - PID 100 on amdgpu: gfx delta = 600ms / 2000ms = 30.0%, enc = 12.5% -> 30.0%
        // - PID 200 on xe: rcs = 300/1000 = 30%, vcs = 1000/(1000*2) = 50% -> 50.0%
        let (by_pid, by_pdev) = compute_fdinfo_deltas(&prev, &now, 2.0);
        assert_eq!(by_pid.get(&100), Some(&30.0));
        assert_eq!(by_pid.get(&200), Some(&50.0));
        assert_eq!(by_pdev.get("0000:03:00.0"), Some(&30.0));
        assert_eq!(by_pdev.get("0000:00:02.0"), Some(&50.0));
    }

    #[test]
    fn fdinfo_counter_reset_and_merges_with_nvml_cleanly() {
        let mut c0 = FdinfoClient {
            pdev: "0000:00:02.0".into(),
            client_id: "1".into(),
            ..Default::default()
        };
        c0.engine_ns.insert("render".into(), 500_000_000);
        let mut c1 = c0.clone();
        c1.engine_ns.insert("render".into(), 100_000_000); // counter went backwards

        let prev = HashMap::from([((42u32, c0.pdev.clone(), c0.client_id.clone()), c0)]);
        let now = HashMap::from([((42u32, c1.pdev.clone(), c1.client_id.clone()), c1)]);
        let (by_pid, _) = compute_fdinfo_deltas(&prev, &now, 1.0);
        assert!(by_pid.is_empty());

        assert_eq!(merge_by_process(None, None), None);
        let merged = merge_by_process(
            Some(HashMap::from([(10, 22.5), (20, 40.0)])),
            Some(HashMap::from([(20, 75.0), (30, 120.0), (40, 0.0)])),
        )
        .unwrap();
        assert_eq!(merged.get(&10), Some(&22.5));
        assert_eq!(merged.get(&20), Some(&75.0));
        assert_eq!(merged.get(&30), Some(&100.0));
        assert_eq!(merged.get(&40), None);
    }

    #[test]
    fn reads_mainline_xe_tile_vram_and_intel_fallback_fdinfo_usage() {
        let cards = Cards::new("xe-vram-fallback");
        let gib = 1024 * 1024 * 1024u64;

        // Intel Arc card on mainline xe exposing tile0/physical_vram_size_bytes
        // and uevent PCI_SLOT_NAME without idle_residency_ms (RC6 disabled).
        cards.write("card0/device/vendor", "0x8086\n");
        cards.write("card0/device/device", "0xffff\n");
        cards.write("card0/device/uevent", "PCI_SLOT_NAME=0000:03:00.0\n");
        cards.write(
            "card0/device/tile0/physical_vram_size_bytes",
            &format!("{}\n", 12 * gib),
        );
        cards.write("card0/device/hwmon/hwmon0/temp1_input", "59000\n");

        let mut reader = Reader::over(cards.path());
        let t0 = Instant::now();
        let initial = reader.read_all_at(t0);
        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0].mem.total, 12.0);
        assert_eq!(initial[0].temp, 59.0);
        assert_eq!(initial[0].usage, 0.0);

        // Seed and advance fdinfo tracker for 0000:03:00.0: IntelFallback picks up usage.
        let mut c0 = FdinfoClient {
            pdev: "0000:03:00.0".into(),
            client_id: "7".into(),
            ..Default::default()
        };
        c0.engine_cycles.insert("rcs".into(), (1000, 10000));
        let mut c1 = c0.clone();
        c1.engine_cycles.insert("rcs".into(), (1450, 11000)); // 45% busy

        let k = (500u32, c0.pdev.clone(), c0.client_id.clone());
        assert_eq!(
            reader
                .fdinfo
                .sample_clients(HashMap::from([(k.clone(), c0)]), t0),
            None
        );
        let deltas = reader
            .fdinfo
            .sample_clients(HashMap::from([(k, c1)]), t0 + Duration::from_secs(1))
            .expect("fdinfo deltas");
        assert_eq!(deltas.get(&500), Some(&45.0));

        let next = reader.read_all_at(t0 + Duration::from_secs(2));
        assert_eq!(next[0].usage, 45.0);

        // Entering runtime suspend clears stale fallback fdinfo usage so a
        // subsequent wake-up before the next process scan reports 0% instead
        // of the pre-sleep figure.
        cards.write("card0/device/power/runtime_status", "suspended\n");
        let sleeping = reader.read_all_at(t0 + Duration::from_secs(3));
        assert_eq!(sleeping[0].usage, 0.0);
        cards.write("card0/device/power/runtime_status", "active\n");
        let woke = reader.read_all_at(t0 + Duration::from_secs(4));
        assert_eq!(woke[0].usage, 0.0);
    }

    #[test]
    fn compute_fdinfo_deltas_does_not_double_count_ns_and_cycles_on_same_engine() {
        let mut c0 = FdinfoClient {
            pdev: "0000:00:02.0".into(),
            client_id: "1".into(),
            ..Default::default()
        };
        c0.engine_ns.insert("rcs".into(), 1_000_000_000);
        c0.engine_cycles.insert("rcs".into(), (1000, 10000));
        let mut c1 = c0.clone();
        c1.engine_ns.insert("rcs".into(), 1_400_000_000);
        c1.engine_cycles.insert("rcs".into(), (1400, 11000));

        let prev = HashMap::from([((77u32, c0.pdev.clone(), c0.client_id.clone()), c0)]);
        let now = HashMap::from([((77u32, c1.pdev.clone(), c1.client_id.clone()), c1)]);
        let (by_pid, by_pdev) = compute_fdinfo_deltas(&prev, &now, 1.0);
        // Should report 40% once (cycles path), never 80%.
        assert_eq!(by_pid.get(&77), Some(&40.0));
        assert_eq!(by_pdev.get("0000:00:02.0"), Some(&40.0));
    }

    #[test]
    fn fdinfo_tracker_does_not_flicker_to_none_on_wake_after_sleep() {
        let mut tracker = FdinfoTracker::default();
        let t0 = Instant::now();
        let mut c0 = FdinfoClient {
            pdev: "0000:00:02.0".into(),
            client_id: "1".into(),
            ..Default::default()
        };
        c0.engine_ns.insert("render".into(), 100_000_000);
        let mut c1 = c0.clone();
        c1.engine_ns.insert("render".into(), 300_000_000);
        let k = (42u32, c0.pdev.clone(), c0.client_id.clone());

        // Startup seed returns None.
        assert_eq!(
            tracker.sample_clients(HashMap::from([(k.clone(), c0.clone())]), t0),
            None
        );
        // Second scan returns Some with delta.
        let active = tracker
            .sample_clients(
                HashMap::from([(k.clone(), c1.clone())]),
                t0 + Duration::from_secs(1),
            )
            .expect("active map");
        assert_eq!(active.get(&42), Some(&20.0));

        // All cards enter runtime suspend -> clear baseline; wake-up re-seeds
        // while still returning Some(empty) so the GPU column does not flicker.
        tracker.clear_baseline();
        assert_eq!(
            tracker.sample_clients(HashMap::from([(k, c1)]), t0 + Duration::from_secs(6)),
            Some(HashMap::new())
        );
    }

    #[test]
    fn hybrid_awake_dri_nodes_exclude_suspended_discrete_card_and_render_node() {
        let cards = Cards::new("hybrid-nodes");
        // Awake Intel iGPU: card0 + renderD128.
        cards.write("card0/device/vendor", "0x8086\n");
        cards.write("card0/device/uevent", "PCI_SLOT_NAME=0000:00:02.0\n");
        cards.write("card0/gt/gt0/rc6_residency_ms", "1000\n");
        cards.write("card0/device/drm/card0/dev", "226:0\n");
        cards.write("card0/device/drm/renderD128/dev", "226:128\n");
        cards.write("renderD128/device/uevent", "PCI_SLOT_NAME=0000:00:02.0\n");

        // Runtime-suspended discrete AMD GPU: card1 + renderD129.
        cards.card("card1", 0, 8, 0);
        cards.write("card1/device/uevent", "PCI_SLOT_NAME=0000:01:00.0\n");
        cards.write("card1/device/power/runtime_status", "suspended\n");
        cards.write("card1/device/drm/card1/dev", "226:1\n");
        cards.write("card1/device/drm/renderD129/dev", "226:129\n");
        cards.write("renderD129/device/uevent", "PCI_SLOT_NAME=0000:01:00.0\n");
        cards.write("renderD129/device/power/runtime_status", "suspended\n");

        let awake = discover_awake_dri_nodes(cards.path());
        assert!(awake.contains("card0"));
        assert!(awake.contains("renderD128"));
        assert!(!awake.contains("card1"));
        assert!(!awake.contains("renderD129"));

        assert_eq!(
            dri_node_name(Path::new("/dev/dri/renderD128")),
            Some("renderD128")
        );
        assert_eq!(
            dri_node_name(Path::new("/dev/dri/renderD128 (deleted)")),
            Some("renderD128")
        );
        assert_eq!(dri_node_name(Path::new("/dev/dri/by-path/pci")), None);
        assert_eq!(dri_node_name(Path::new("/dev/null")), None);
    }

    #[cfg(unix)]
    #[test]
    fn scan_proc_fdinfo_deduplicates_clients_and_skips_suspended_nodes() {
        use std::collections::HashSet;
        use std::os::unix::fs::symlink;

        let root = Cards::new("proc-scan");
        let proc_root = root.path().join("proc");
        fs::create_dir_all(proc_root.join("100/fd")).unwrap();
        fs::create_dir_all(proc_root.join("100/fdinfo")).unwrap();

        // Two duplicated fds pointing at the same awake renderD128 client_id=9.
        symlink("/dev/dri/renderD128", proc_root.join("100/fd/3")).unwrap();
        symlink("/dev/dri/renderD128", proc_root.join("100/fd/4")).unwrap();
        // One fd pointing at a suspended discrete GPU's renderD129 (must be skipped).
        symlink("/dev/dri/renderD129", proc_root.join("100/fd/5")).unwrap();
        // One unrelated fd.
        symlink("/dev/null", proc_root.join("100/fd/6")).unwrap();

        let igpu_fdinfo =
            "drm-pdev:\t0000:00:02.0\ndrm-client-id:\t9\ndrm-engine-render:\t500000000 ns\n";
        let dgpu_fdinfo =
            "drm-pdev:\t0000:01:00.0\ndrm-client-id:\t2\ndrm-engine-gfx:\t900000000 ns\n";
        fs::write(proc_root.join("100/fdinfo/3"), igpu_fdinfo).unwrap();
        fs::write(proc_root.join("100/fdinfo/4"), igpu_fdinfo).unwrap();
        fs::write(proc_root.join("100/fdinfo/5"), dgpu_fdinfo).unwrap();

        let awake = HashSet::from(["card0".to_string(), "renderD128".to_string()]);
        let clients = super::scan_proc_fdinfo(&proc_root, &[100], &awake);
        assert_eq!(clients.len(), 1);
        assert!(clients.contains_key(&(100, "0000:00:02.0".to_string(), "9".to_string())));
    }

    #[test]
    fn by_process_skips_proc_scan_when_all_drm_cards_are_suspended() {
        let cards = Cards::new("proc-skip");
        cards.card("card0", 40, 8, 2);
        cards.write("card0/device/power/runtime_status", "suspended\n");
        let mut reader = Reader::over_with_proc(cards.path(), &cards.path().join("proc"));
        let t0 = Instant::now();
        let _ = reader.read_all_at(t0);
        assert_eq!(reader.by_process_at(&[1234], t0), None);
        assert_eq!(
            reader.by_process_at(&[1234], t0 + Duration::from_secs(5)),
            None
        );
    }

    #[test]
    fn by_process_detects_newly_suspended_card_before_next_read_all() {
        let cards = Cards::new("proc-fresh-suspend");
        cards.card("card0", 40, 8, 2);
        cards.write("card0/device/power/runtime_status", "active\n");
        let mut reader = Reader::over_with_proc(cards.path(), &cards.path().join("proc"));
        let t0 = Instant::now();
        // Tick 0: card is active and fdinfo tracker has an established baseline.
        let _ = reader.read_all_at(t0);
        let mut c0 = FdinfoClient {
            pdev: "0000:01:00.0".into(),
            client_id: "5".into(),
            ..Default::default()
        };
        c0.engine_ns.insert("gfx".into(), 100_000_000);
        let k = (55u32, c0.pdev.clone(), c0.client_id.clone());
        let _ = reader.fdinfo.sample_clients(HashMap::from([(k, c0)]), t0);
        assert!(reader.fdinfo.prev.is_some());

        // Card enters runtime suspend *before* the next slow scan (which runs
        // before ``read_all`` in ``SamplerState::refresh``).
        cards.write("card0/device/power/runtime_status", "suspended\n");
        let res = reader.by_process_at(&[55], t0 + Duration::from_secs(5));
        // Fresh suspend check must clear the baseline (skipping /proc scan)
        // while keeping ``Some(empty)`` so the GPU column does not flicker.
        assert_eq!(res, Some(HashMap::new()));
        assert!(reader.fdinfo.prev.is_none());
    }

    const IDS: &str = "\
# a comment
1002  Advanced Micro Devices, Inc. [AMD/ATI]
\t73bf  Navi 21 [Radeon RX 6800/6800 XT / 6900 XT]
\t\t1002 0e3a  Radeon RX 6900 XT
\t7480  Navi 33
10de  NVIDIA Corporation
\t73bf  Not the one
";

    #[test]
    fn models_are_looked_up_under_their_maker() {
        assert_eq!(
            model_in(IDS, 0x1002, 0x73bf).as_deref(),
            Some("Radeon RX 6800/6800 XT / 6900 XT")
        );
        assert_eq!(model_in(IDS, 0x1002, 0x7480).as_deref(), Some("Navi 33"));
        assert_eq!(
            model_in(IDS, 0x10de, 0x73bf).as_deref(),
            Some("Not the one")
        );
        assert_eq!(model_in(IDS, 0x1002, 0x0001), None);
        assert_eq!(model_in(IDS, 0x8086, 0x73bf), None);
    }

    #[test]
    fn names_fall_back_to_the_maker() {
        assert_eq!(
            name_from(0x1002, Some("Radeon RX 6800")),
            "AMD Radeon RX 6800"
        );
        assert_eq!(name_from(0x1002, None), "AMD graphics");
        assert_eq!(name_from(0x8086, Some("Arc A770")), "Intel Arc A770");
        assert_eq!(
            name_from(0x8086, Some("Intel Arc Graphics")),
            "Intel Arc Graphics"
        );
        assert_eq!(name_from(0x8086, None), "Intel graphics");
        assert_eq!(name_from(0x1234, None), "Graphics card");
    }
}
