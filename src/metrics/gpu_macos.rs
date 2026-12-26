//! Graphics cards on macOS: unprivileged IOKit ``IOAccelerator``
//! (``AGXAccelerator`` on Apple Silicon, AMD/Intel accelerators on Intel Macs)
//! paired with optional dynamic ``libIOReport.dylib`` (Apple Silicon GPU power
//! and state-residency fallback) and ``IOHIDEventSystemClient`` (Apple Silicon
//! GPU die temperature sensors).
//!
//! Nothing here needs root privileges or link-time private frameworks:
//! ``libIOReport.dylib`` and ``IOHIDEventSystemClient`` symbols are resolved
//! dynamically via ``dlopen`` / ``dlsym`` and degrade cleanly on virtualised
//! hosts (such as CI runners) or unsupported hardware.

use super::gpu::memory;
use super::{round1, without_marks};
use crate::snapshot::Gpu;

/// Plausible GPU die temperature range in °C.
const PLAUSIBLE_TEMP_C: std::ops::RangeInclusive<f64> = 5.0..=125.0;
/// Plausible GPU package/board power draw in watts (0.1 W floor so idle Apple
/// Silicon GPUs drawing ~0.1–0.4 W report steadily without flickering off).
const PLAUSIBLE_POWER_W: std::ops::RangeInclusive<f64> = 0.1..=2000.0;
/// Scale factor for Intel macOS ``IOAccelerator`` ``"GPU Core Utilization"``
/// (reported in ``0..=1_000_000_000``, i.e. 10,000,000 per percentage point).
const GPU_CORE_UTIL_SCALE: f64 = 10_000_000.0;

/// Raw properties harvested from one macOS ``IOAccelerator`` registry entry.
#[derive(Clone, Debug, Default, PartialEq)]
struct RawMacGpuStats {
    model: Option<String>,
    io_class: Option<String>,
    device_util_pct: Option<f64>,
    gpu_core_util_raw: Option<f64>,
    renderer_util_pct: Option<f64>,
    tiler_util_pct: Option<f64>,
    temp_c: Option<f64>,
    vram_used_bytes: Option<u64>,
    vram_free_bytes: Option<u64>,
    vram_total_bytes: Option<u64>,
    in_use_sys_mem: Option<u64>,
    alloc_sys_mem: Option<u64>,
}

impl RawMacGpuStats {
    fn is_apple_silicon(&self) -> bool {
        self.io_class
            .as_deref()
            .is_some_and(|c| c.starts_with("AGXAccelerator"))
            || self
                .model
                .as_deref()
                .is_some_and(|m| m.trim().starts_with("Apple "))
    }
}

/// Cleans an ``IOAccelerator`` model or class name into a user-facing GPU label.
fn tidy_mac_gpu_name(model: Option<&str>, io_class: Option<&str>) -> String {
    if let Some(m) = model.map(without_marks).filter(|s| !s.is_empty()) {
        return m;
    }
    if let Some(class) = io_class.map(str::trim).filter(|s| !s.is_empty()) {
        if class.starts_with("AGXAccelerator") {
            return "Apple GPU".to_string();
        }
        let clean = without_marks(class);
        if !clean.is_empty() {
            return clean;
        }
    }
    "Graphics card".to_string()
}

fn plausible_temp_c(celsius: f64) -> Option<f64> {
    if !celsius.is_finite() {
        return None;
    }
    let rounded = round1(celsius);
    PLAUSIBLE_TEMP_C.contains(&rounded).then_some(rounded)
}

fn plausible_power_w(watts: f64) -> Option<f64> {
    if !watts.is_finite() {
        return None;
    }
    let rounded = round1(watts);
    PLAUSIBLE_POWER_W.contains(&rounded).then_some(rounded)
}

/// Decodes a ``CFData`` property carrying an ASCII/UTF-8 device model string
/// (common on PCIe Intel/AMD Macs) with trailing NUL bytes stripped.
fn decode_cf_data_string(bytes: &[u8]) -> Option<String> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let text = String::from_utf8_lossy(&bytes[..end]);
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Builds a ``Snapshot::Gpu`` from one ``IOAccelerator`` sample plus optional
/// ``IOReport`` / ``IOHID`` fallbacks. Returns ``None`` for dummy/virtual
/// accelerators exposing neither utilisation, memory, temperature, nor power.
fn build_mac_gpu(
    raw: &RawMacGpuStats,
    unified_total_bytes: u64,
    fallback_usage: Option<f64>,
    fallback_temp: Option<f64>,
    power_watts: Option<f64>,
) -> Option<Gpu> {
    let util_opt = raw
        .device_util_pct
        .or_else(|| raw.gpu_core_util_raw.map(|v| v / GPU_CORE_UTIL_SCALE))
        .or(raw.renderer_util_pct)
        .or(raw.tiler_util_pct)
        .or(fallback_usage)
        .filter(|u| u.is_finite())
        .map(|u| round1(u.clamp(0.0, 100.0)));

    let temp_opt = raw
        .temp_c
        .and_then(plausible_temp_c)
        .or_else(|| fallback_temp.and_then(plausible_temp_c));
    let power_opt = power_watts.and_then(plausible_power_w);

    // Discrete VRAM (AMD/Intel Macs) takes priority over unified memory.
    let (mem_total, mem_used, has_mem) = if raw.vram_total_bytes.is_some_and(|b| b > 0)
        || raw.vram_used_bytes.is_some()
        || raw.vram_free_bytes.is_some()
    {
        let used = raw.vram_used_bytes.unwrap_or(0);
        let free = raw.vram_free_bytes.unwrap_or(0);
        let total = raw
            .vram_total_bytes
            .filter(|&t| t > 0)
            .unwrap_or_else(|| used.saturating_add(free));
        (total, used, total > 0 || used > 0)
    } else if let Some(used) = raw.in_use_sys_mem.or(raw.alloc_sys_mem) {
        (
            unified_total_bytes,
            used,
            unified_total_bytes > 0 || used > 0,
        )
    } else {
        (0, 0, false)
    };

    if util_opt.is_none() && temp_opt.is_none() && power_opt.is_none() && !has_mem {
        return None;
    }

    Some(Gpu {
        name: tidy_mac_gpu_name(raw.model.as_deref(), raw.io_class.as_deref()),
        usage: util_opt.unwrap_or(0.0),
        temp: temp_opt.unwrap_or(0.0),
        mem: memory(mem_total, mem_used),
        power_watts: power_opt,
        fan_rpm: None,
    })
}

/// Classifies an Apple Silicon ``IOHID`` thermal sensor product name into
/// priority tiers: ``Some(0)`` for dedicated GPU die sensors (for example
/// ``"GPU MTR Temp Sensor1"`` or ``"gPMU"``) and ``Some(1)`` for shared SoC
/// die sensors (``"PMU tdie..."``) used only when no dedicated GPU sensor is
/// present.
fn gpu_thermal_sensor_tier(product: &str) -> Option<u8> {
    let lower = product.trim().to_ascii_lowercase();
    if lower.is_empty()
        || lower.contains("nand")
        || lower.contains("battery")
        || lower.contains("charger")
        || lower.contains("gas gauge")
    {
        return None;
    }
    if lower.contains("gpu") || lower.contains("gpmu") {
        return Some(0);
    }
    if lower.contains("pmu tdie") || lower.contains("soc mtr") {
        return Some(1);
    }
    None
}

/// Selects a single GPU die temperature (in °C, rounded to 0.1 °C) from
/// ``(sensor_name, celsius)`` pairs, averaging plausible dedicated GPU sensors
/// first and falling back to plausible SoC die sensors if none exist.
fn pick_gpu_temp<'a>(readings: impl IntoIterator<Item = (&'a str, f64)>) -> Option<f64> {
    let mut tier0_sum = 0.0_f64;
    let mut tier0_count = 0u32;
    let mut tier1_sum = 0.0_f64;
    let mut tier1_count = 0u32;

    for (name, celsius) in readings {
        let Some(tier) = gpu_thermal_sensor_tier(name) else {
            continue;
        };
        if !celsius.is_finite() || !PLAUSIBLE_TEMP_C.contains(&celsius) {
            continue;
        }
        if tier == 0 {
            tier0_sum += celsius;
            tier0_count += 1;
        } else {
            tier1_sum += celsius;
            tier1_count += 1;
        }
    }

    if tier0_count > 0 {
        return plausible_temp_c(tier0_sum / f64::from(tier0_count));
    }
    if tier1_count > 0 {
        return plausible_temp_c(tier1_sum / f64::from(tier1_count));
    }
    None
}

/// Converts an ``IOReport`` ``Energy Model`` channel delta (in ``nJ``, ``uJ``
/// / ``µJ``, ``mJ``, or ``J``) over ``elapsed_secs`` into plausible watts.
fn ioreport_energy_to_watts(raw_delta: i64, unit: &str, elapsed_secs: f64) -> Option<f64> {
    if raw_delta <= 0 || !elapsed_secs.is_finite() || elapsed_secs <= 0.0 {
        return None;
    }
    let scale = match unit.trim() {
        "nJ" => 1e-9,
        "uJ" | "\u{00b5}J" | "\u{03bc}J" => 1e-6,
        "mJ" => 1e-3,
        "J" => 1.0,
        _ => return None,
    };
    plausible_power_w(raw_delta as f64 * scale / elapsed_secs)
}

/// Computes active GPU residency percentage from ``IOReport`` state-residency
/// pairs ``(state_name, delta_ticks)``, treating ``OFF`` / ``IDLE`` / ``DOWN``
/// states as idle and all other states (such as ``P1``..``Pn``) as active.
fn ioreport_state_busy_percent(states: &[(&str, u64)]) -> Option<f64> {
    let mut active = 0u64;
    let mut total = 0u64;
    for &(name, ticks) in states {
        total = total.saturating_add(ticks);
        let upper = name.trim().to_ascii_uppercase();
        let is_idle = upper.is_empty() || upper == "OFF" || upper == "IDLE" || upper == "DOWN";
        if !is_idle {
            active = active.saturating_add(ticks);
        }
    }
    if total == 0 {
        return None;
    }
    Some(round1(
        (active as f64 / total as f64 * 100.0).clamp(0.0, 100.0),
    ))
}

fn is_gpu_energy_channel(group: &str, channel: &str) -> bool {
    group.trim().eq_ignore_ascii_case("Energy Model")
        && (channel.trim().eq_ignore_ascii_case("GPU Energy")
            || channel.trim().eq_ignore_ascii_case("GPU"))
}

fn is_gpu_perf_channel(group: &str, channel: &str) -> bool {
    group.trim().eq_ignore_ascii_case("GPU Stats") && channel.trim().eq_ignore_ascii_case("GPUPH")
}

#[cfg(target_os = "macos")]
pub struct Reader {
    io_report: Option<platform::IoReport>,
    io_report_tried: bool,
    hid_temp_checked: bool,
    hid_temp_supported: bool,
}

#[cfg(target_os = "macos")]
impl Reader {
    pub fn new() -> Self {
        Self {
            io_report: None,
            io_report_tried: false,
            hid_temp_checked: false,
            hid_temp_supported: false,
        }
    }

    /// Reads every macOS ``IOAccelerator`` card, sorted by total memory
    /// descending, enriching Apple Silicon cards with optional ``IOReport``
    /// power/residency and ``IOHID`` die temperature.
    pub fn read_all(&mut self) -> Vec<Gpu> {
        let raw_cards = platform::read_io_accelerators();
        if raw_cards.is_empty() {
            return Vec::new();
        }

        let unified_total = platform::unified_memory_bytes();
        let any_apple_silicon = raw_cards.iter().any(RawMacGpuStats::is_apple_silicon);
        let probe_soc_telemetry =
            any_apple_silicon || (cfg!(target_arch = "aarch64") && raw_cards.len() == 1);
        let needs_hid_temp = raw_cards
            .iter()
            .any(|c| c.temp_c.and_then(plausible_temp_c).is_none());

        if !self.io_report_tried && probe_soc_telemetry {
            self.io_report_tried = true;
            self.io_report = platform::IoReport::open();
        }
        let (ior_usage, ior_power) = self
            .io_report
            .as_mut()
            .map(|r| r.sample(std::time::Instant::now()))
            .unwrap_or((None, None));
        let hid_temp = if needs_hid_temp && probe_soc_telemetry {
            if !self.hid_temp_checked {
                self.hid_temp_checked = true;
                let first = platform::read_hid_gpu_temp();
                self.hid_temp_supported = first.is_some();
                first
            } else if self.hid_temp_supported {
                platform::read_hid_gpu_temp()
            } else {
                None
            }
        } else {
            None
        };

        let single_card = raw_cards.len() == 1;
        let mut entries: Vec<(u64, usize, Gpu)> = Vec::new();
        for (idx, raw) in raw_cards.iter().enumerate() {
            let attach_soc = probe_soc_telemetry && (single_card || raw.is_apple_silicon());
            let (fb_usage, fb_temp, fb_power) = if attach_soc {
                (ior_usage, hid_temp, ior_power)
            } else {
                (None, None, None)
            };
            if let Some(gpu) = build_mac_gpu(raw, unified_total, fb_usage, fb_temp, fb_power) {
                let sort_bytes = (gpu.mem.total * (1024.0_f64.powi(3))) as u64;
                entries.push((sort_bytes, idx, gpu));
            }
        }
        entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        entries.into_iter().map(|(_, _, g)| g).collect()
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::sync::OnceLock;
    use std::time::Instant;

    use super::{
        RawMacGpuStats, decode_cf_data_string, gpu_thermal_sensor_tier, ioreport_energy_to_watts,
        ioreport_state_busy_percent, is_gpu_energy_channel, is_gpu_perf_channel, pick_gpu_temp,
    };

    type CFTypeRef = *const c_void;
    type CFArrayRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFMutableDictionaryRef = *mut c_void;
    type CFStringRef = *const c_void;
    type CFNumberRef = *const c_void;
    type CFDataRef = *const c_void;
    type CFIndex = isize;
    type CFTypeID = usize;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_SINT32_TYPE: CFIndex = 3;
    const K_CF_NUMBER_SINT64_TYPE: CFIndex = 4;
    const K_CF_NUMBER_FLOAT64_TYPE: CFIndex = 6;
    const KERN_SUCCESS: c_int = 0;

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOServiceMatching(name: *const c_char) -> CFMutableDictionaryRef;
        fn IOServiceGetMatchingServices(
            main_port: u32,
            matching: CFDictionaryRef,
            existing: *mut u32,
        ) -> c_int;
        fn IOIteratorNext(iterator: u32) -> u32;
        fn IOObjectRelease(object: u32) -> c_int;
        fn IORegistryEntryCreateCFProperties(
            entry: u32,
            properties: *mut CFMutableDictionaryRef,
            allocator: CFTypeRef,
            options: u32,
        ) -> c_int;
        fn IORegistryEntryCreateCFProperty(
            entry: u32,
            key: CFStringRef,
            allocator: CFTypeRef,
            options: u32,
        ) -> CFTypeRef;
        fn IORegistryEntryGetParentEntry(
            entry: u32,
            plane: *const c_char,
            parent: *mut u32,
        ) -> c_int;
    }

    /// ABI-sized placeholders for CoreFoundation's static callback structs
    /// (6 pointer-sized fields for key callbacks, 5 for value callbacks).
    #[repr(C)]
    struct CFDictionaryKeyCallBacks {
        _opaque: [usize; 6],
    }
    #[repr(C)]
    struct CFDictionaryValueCallBacks {
        _opaque: [usize; 5],
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        #[link_name = "kCFTypeDictionaryKeyCallBacks"]
        static K_CF_TYPE_DICTIONARY_KEY_CALL_BACKS: CFDictionaryKeyCallBacks;
        #[link_name = "kCFTypeDictionaryValueCallBacks"]
        static K_CF_TYPE_DICTIONARY_VALUE_CALL_BACKS: CFDictionaryValueCallBacks;

        fn CFRelease(cf: CFTypeRef);
        fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
        fn CFStringGetTypeID() -> CFTypeID;
        fn CFNumberGetTypeID() -> CFTypeID;
        fn CFDictionaryGetTypeID() -> CFTypeID;
        fn CFArrayGetTypeID() -> CFTypeID;
        fn CFDataGetTypeID() -> CFTypeID;
        fn CFArrayGetCount(the_array: CFArrayRef) -> CFIndex;
        fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: CFIndex) -> CFTypeRef;
        fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: CFTypeRef) -> CFTypeRef;
        fn CFDictionaryCreate(
            allocator: CFTypeRef,
            keys: *const CFTypeRef,
            values: *const CFTypeRef,
            num_values: CFIndex,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFDictionaryRef;
        fn CFDictionaryCreateMutableCopy(
            allocator: CFTypeRef,
            capacity: CFIndex,
            the_dict: CFDictionaryRef,
        ) -> CFMutableDictionaryRef;
        fn CFStringCreateWithCString(
            alloc: CFTypeRef,
            c_str: *const c_char,
            encoding: u32,
        ) -> CFStringRef;
        fn CFStringGetCString(
            the_string: CFStringRef,
            buffer: *mut c_char,
            buffer_size: CFIndex,
            encoding: u32,
        ) -> u8;
        fn CFNumberCreate(
            allocator: CFTypeRef,
            the_type: CFIndex,
            value_ptr: *const c_void,
        ) -> CFNumberRef;
        fn CFNumberGetValue(number: CFNumberRef, the_type: CFIndex, value_ptr: *mut c_void) -> u8;
        fn CFDataGetLength(the_data: CFDataRef) -> CFIndex;
        fn CFDataGetBytePtr(the_data: CFDataRef) -> *const u8;
    }

    struct CfGuard(CFTypeRef);
    impl Drop for CfGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: ``self.0`` is an owned CoreFoundation object.
                unsafe { CFRelease(self.0) };
            }
        }
    }

    struct IoObjectGuard(u32);
    impl Drop for IoObjectGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                // SAFETY: ``self.0`` is an owned IOKit object handle.
                unsafe { IOObjectRelease(self.0) };
            }
        }
    }

    fn cf_str(s: &str) -> Option<CfGuard> {
        let cstr = CString::new(s).ok()?;
        // SAFETY: ``cstr`` is a valid NUL-terminated UTF-8 C string.
        let ptr = unsafe {
            CFStringCreateWithCString(std::ptr::null(), cstr.as_ptr(), K_CF_STRING_ENCODING_UTF8)
        };
        (!ptr.is_null()).then_some(CfGuard(ptr))
    }

    fn cf_to_string(val: CFTypeRef) -> Option<String> {
        if val.is_null() {
            return None;
        }
        // SAFETY: ``val`` is a non-null CoreFoundation object.
        let ty = unsafe { CFGetTypeID(val) };
        // SAFETY: ``CFStringGetTypeID`` has no preconditions.
        if ty == unsafe { CFStringGetTypeID() } {
            let mut buf = [0u8; 256];
            // SAFETY: ``val`` is verified to be a CFStringRef and ``buf`` is writable.
            let ok = unsafe {
                CFStringGetCString(
                    val,
                    buf.as_mut_ptr().cast::<c_char>(),
                    buf.len() as CFIndex,
                    K_CF_STRING_ENCODING_UTF8,
                )
            };
            if ok == 0 {
                return None;
            }
            // SAFETY: ``CFStringGetCString`` NUL-terminates on non-zero return.
            let cstr = unsafe { CStr::from_ptr(buf.as_ptr().cast::<c_char>()) };
            let text = cstr.to_string_lossy().trim().to_string();
            return (!text.is_empty()).then_some(text);
        }
        // SAFETY: ``CFDataGetTypeID`` has no preconditions.
        if ty == unsafe { CFDataGetTypeID() } {
            // SAFETY: ``val`` is verified to be a CFDataRef.
            let len = unsafe { CFDataGetLength(val) };
            if len <= 0 || len > 4096 {
                return None;
            }
            // SAFETY: ``val`` is verified to be a CFDataRef.
            let ptr = unsafe { CFDataGetBytePtr(val) };
            if ptr.is_null() {
                return None;
            }
            // SAFETY: ``ptr`` points to ``len`` readable bytes owned by ``val``.
            let slice = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
            return decode_cf_data_string(slice);
        }
        None
    }

    fn cf_to_i64(val: CFTypeRef) -> Option<i64> {
        if val.is_null() {
            return None;
        }
        // SAFETY: ``val`` is a non-null CoreFoundation object.
        if unsafe { CFGetTypeID(val) != CFNumberGetTypeID() } {
            return None;
        }
        let mut out: i64 = 0;
        // SAFETY: ``val`` is a CFNumberRef and ``out`` matches ``K_CF_NUMBER_SINT64_TYPE``.
        let ok = unsafe {
            CFNumberGetValue(
                val,
                K_CF_NUMBER_SINT64_TYPE,
                (&mut out as *mut i64).cast::<c_void>(),
            )
        };
        (ok != 0).then_some(out)
    }

    fn cf_to_f64(val: CFTypeRef) -> Option<f64> {
        if val.is_null() {
            return None;
        }
        // SAFETY: ``val`` is a non-null CoreFoundation object.
        if unsafe { CFGetTypeID(val) != CFNumberGetTypeID() } {
            return None;
        }
        let mut out: f64 = 0.0;
        // SAFETY: ``val`` is a CFNumberRef and ``out`` matches ``K_CF_NUMBER_FLOAT64_TYPE``.
        let ok = unsafe {
            CFNumberGetValue(
                val,
                K_CF_NUMBER_FLOAT64_TYPE,
                (&mut out as *mut f64).cast::<c_void>(),
            )
        };
        (ok != 0 && out.is_finite()).then_some(out)
    }

    fn dict_val(dict: CFDictionaryRef, key: &str) -> CFTypeRef {
        let Some(k) = cf_str(key) else {
            return std::ptr::null();
        };
        // SAFETY: ``dict`` is a valid CFDictionaryRef and ``k.0`` is a CFStringRef.
        unsafe { CFDictionaryGetValue(dict, k.0) }
    }

    fn dict_str(dict: CFDictionaryRef, key: &str) -> Option<String> {
        cf_to_string(dict_val(dict, key))
    }

    fn dict_u64(dict: CFDictionaryRef, key: &str) -> Option<u64> {
        cf_to_i64(dict_val(dict, key)).and_then(|v| u64::try_from(v).ok())
    }

    fn dict_f64(dict: CFDictionaryRef, key: &str) -> Option<f64> {
        cf_to_f64(dict_val(dict, key))
    }

    fn dict_subdict(dict: CFDictionaryRef, key: &str) -> Option<CFDictionaryRef> {
        let val = dict_val(dict, key);
        if val.is_null() {
            return None;
        }
        // SAFETY: ``val`` is a non-null CoreFoundation object.
        if unsafe { CFGetTypeID(val) != CFDictionaryGetTypeID() } {
            return None;
        }
        Some(val)
    }

    fn entry_prop_str(entry: u32, key: &str) -> Option<String> {
        let k = cf_str(key)?;
        // SAFETY: ``entry`` is a live IOKit registry entry and ``k.0`` is a CFStringRef.
        let val = unsafe { IORegistryEntryCreateCFProperty(entry, k.0, std::ptr::null(), 0) };
        if val.is_null() {
            return None;
        }
        let _guard = CfGuard(val);
        cf_to_string(val)
    }

    fn entry_prop_u64(entry: u32, key: &str) -> Option<u64> {
        let k = cf_str(key)?;
        // SAFETY: ``entry`` is a live IOKit registry entry and ``k.0`` is a CFStringRef.
        let val = unsafe { IORegistryEntryCreateCFProperty(entry, k.0, std::ptr::null(), 0) };
        if val.is_null() {
            return None;
        }
        let _guard = CfGuard(val);
        cf_to_i64(val).and_then(|v| u64::try_from(v).ok())
    }

    /// Reads total physical memory in bytes via ``sysctlbyname("hw.memsize")``,
    /// cached once per process for Apple Silicon unified-memory GPUs.
    pub fn unified_memory_bytes() -> u64 {
        static MEMSIZE: OnceLock<u64> = OnceLock::new();
        *MEMSIZE.get_or_init(|| {
            let mut mem: u64 = 0;
            let mut size = std::mem::size_of::<u64>();
            // SAFETY: ``"hw.memsize"`` is NUL-terminated and ``mem`` has length ``size``.
            let rc = unsafe {
                libc::sysctlbyname(
                    c"hw.memsize".as_ptr(),
                    (&mut mem as *mut u64).cast::<c_void>(),
                    &mut size,
                    std::ptr::null_mut(),
                    0,
                )
            };
            if rc == 0 { mem } else { 0 }
        })
    }

    /// Enumerates macOS ``IOAccelerator`` registry entries and harvests model,
    /// utilisation, temperature, and VRAM/unified-memory fields.
    pub fn read_io_accelerators() -> Vec<RawMacGpuStats> {
        // SAFETY: ``"IOAccelerator"`` is NUL-terminated; ``IOServiceGetMatchingServices``
        // consumes the returned dictionary reference on all outcomes.
        let matching = unsafe { IOServiceMatching(c"IOAccelerator".as_ptr()) };
        if matching.is_null() {
            return Vec::new();
        }
        let mut iter: u32 = 0;
        // SAFETY: ``matching`` is a valid owned matching dict consumed by this call,
        // and ``iter`` is a writable out-pointer.
        let rc = unsafe { IOServiceGetMatchingServices(0, matching.cast(), &mut iter) };
        if rc != KERN_SUCCESS || iter == 0 {
            return Vec::new();
        }
        let _iter_guard = IoObjectGuard(iter);

        let mut cards = Vec::new();
        loop {
            // SAFETY: ``iter`` is a live IOKit iterator; each non-zero service
            // is released by ``IoObjectGuard``.
            let service = unsafe { IOIteratorNext(iter) };
            if service == 0 {
                break;
            }
            let _service_guard = IoObjectGuard(service);

            let mut props_ptr: CFMutableDictionaryRef = std::ptr::null_mut();
            // SAFETY: ``service`` is a valid registry entry; ``props_ptr`` is
            // released via ``CfGuard`` on ``KERN_SUCCESS``.
            if unsafe {
                IORegistryEntryCreateCFProperties(service, &mut props_ptr, std::ptr::null(), 0)
            } != KERN_SUCCESS
                || props_ptr.is_null()
            {
                continue;
            }
            let _props_guard = CfGuard(props_ptr.cast());
            let props: CFDictionaryRef = props_ptr.cast();

            let mut model = dict_str(props, "model");
            let io_class = dict_str(props, "IOClass");
            let mut vram_total_bytes = dict_u64(props, "VRAM,totalMB")
                .map(|mb| mb.saturating_mul(1024 * 1024))
                .or_else(|| dict_u64(props, "VRAM,totalsize"));

            // Discrete Intel/AMD Macs often place ``model`` and ``VRAM,totalMB``
            // on the parent ``IOPCIDevice`` node.
            if model.is_none() || vram_total_bytes.is_none() {
                let mut parent: u32 = 0;
                // SAFETY: ``service`` is valid and ``"IOService"`` is NUL-terminated.
                if unsafe {
                    IORegistryEntryGetParentEntry(service, c"IOService".as_ptr(), &mut parent)
                } == KERN_SUCCESS
                    && parent != 0
                {
                    let _parent_guard = IoObjectGuard(parent);
                    if model.is_none() {
                        model = entry_prop_str(parent, "model");
                    }
                    if vram_total_bytes.is_none() {
                        vram_total_bytes = entry_prop_u64(parent, "VRAM,totalMB")
                            .map(|mb| mb.saturating_mul(1024 * 1024))
                            .or_else(|| entry_prop_u64(parent, "VRAM,totalsize"));
                    }
                }
            }

            let mut raw = RawMacGpuStats {
                model,
                io_class,
                vram_total_bytes,
                ..Default::default()
            };
            if let Some(perf) = dict_subdict(props, "PerformanceStatistics") {
                raw.device_util_pct = dict_f64(perf, "Device Utilization %");
                raw.gpu_core_util_raw = dict_f64(perf, "GPU Core Utilization");
                raw.renderer_util_pct = dict_f64(perf, "Renderer Utilization %");
                raw.tiler_util_pct = dict_f64(perf, "Tiler Utilization %");
                raw.temp_c = dict_f64(perf, "Temperature(C)");
                raw.vram_used_bytes = dict_u64(perf, "vramUsedBytes");
                raw.vram_free_bytes = dict_u64(perf, "vramFreeBytes");
                raw.in_use_sys_mem = dict_u64(perf, "In use system memory");
                raw.alloc_sys_mem = dict_u64(perf, "Alloc system memory");
            }
            cards.push(raw);
        }
        cards
    }

    struct HidFns {
        create_client: unsafe extern "C" fn(CFTypeRef) -> CFTypeRef,
        set_matching: unsafe extern "C" fn(CFTypeRef, CFDictionaryRef),
        copy_services: unsafe extern "C" fn(CFTypeRef) -> CFArrayRef,
        copy_property: unsafe extern "C" fn(CFTypeRef, CFStringRef) -> CFTypeRef,
        copy_event: unsafe extern "C" fn(CFTypeRef, i64, i32, i64) -> CFTypeRef,
        get_float_value: unsafe extern "C" fn(CFTypeRef, i32) -> f64,
    }

    fn load_hid_fns() -> Option<&'static HidFns> {
        static FNS: OnceLock<Option<HidFns>> = OnceLock::new();
        FNS.get_or_init(|| {
            let sym = |name: &CStr| -> Option<*mut c_void> {
                // SAFETY: ``RTLD_DEFAULT`` searches already-linked ``IOKit.framework``
                // using a static NUL-terminated symbol name.
                let ptr = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
                (!ptr.is_null()).then_some(ptr)
            };
            // SAFETY: each resolved symbol matches Apple's IOHIDEventSystem C ABI.
            unsafe {
                Some(HidFns {
                    create_client: std::mem::transmute::<
                        *mut c_void,
                        unsafe extern "C" fn(CFTypeRef) -> CFTypeRef,
                    >(sym(c"IOHIDEventSystemClientCreate")?),
                    set_matching: std::mem::transmute::<
                        *mut c_void,
                        unsafe extern "C" fn(CFTypeRef, CFDictionaryRef),
                    >(sym(c"IOHIDEventSystemClientSetMatching")?),
                    copy_services: std::mem::transmute::<
                        *mut c_void,
                        unsafe extern "C" fn(CFTypeRef) -> CFArrayRef,
                    >(sym(
                        c"IOHIDEventSystemClientCopyServices",
                    )?),
                    copy_property: std::mem::transmute::<
                        *mut c_void,
                        unsafe extern "C" fn(CFTypeRef, CFStringRef) -> CFTypeRef,
                    >(sym(c"IOHIDServiceClientCopyProperty")?),
                    copy_event: std::mem::transmute::<
                        *mut c_void,
                        unsafe extern "C" fn(CFTypeRef, i64, i32, i64) -> CFTypeRef,
                    >(sym(c"IOHIDServiceClientCopyEvent")?),
                    get_float_value: std::mem::transmute::<
                        *mut c_void,
                        unsafe extern "C" fn(CFTypeRef, i32) -> f64,
                    >(sym(c"IOHIDEventGetFloatValue")?),
                })
            }
        })
        .as_ref()
    }

    /// Reads Apple Silicon GPU die temperature (°C) from unprivileged
    /// ``IOHIDEventSystemClient`` thermal sensors (usage page ``0xff00``,
    /// usage ``0x0005``). Returns ``None`` on Intel Macs, VMs, or whenever
    /// symbols/sensors are absent.
    pub fn read_hid_gpu_temp() -> Option<f64> {
        const K_IOHID_EVENT_TYPE_TEMPERATURE: i64 = 15;
        const TEMP_FIELD: i32 = 15 << 16;

        let fns = load_hid_fns()?;
        // SAFETY: creating a temporary client released via ``CfGuard``.
        let client = unsafe { (fns.create_client)(std::ptr::null()) };
        if client.is_null() {
            return None;
        }
        let _client_guard = CfGuard(client);

        let k_page = cf_str("PrimaryUsagePage")?;
        let k_usage = cf_str("PrimaryUsage")?;
        let page_val: i32 = 0xff00;
        let usage_val: i32 = 0x0005;
        // SAFETY: ``page_val`` is a valid ``i32`` matching ``K_CF_NUMBER_SINT32_TYPE``.
        let v_page = unsafe {
            CFNumberCreate(
                std::ptr::null(),
                K_CF_NUMBER_SINT32_TYPE,
                (&page_val as *const i32).cast::<c_void>(),
            )
        };
        if v_page.is_null() {
            return None;
        }
        let _vp_guard = CfGuard(v_page);
        // SAFETY: ``usage_val`` is a valid ``i32`` matching ``K_CF_NUMBER_SINT32_TYPE``.
        let v_usage = unsafe {
            CFNumberCreate(
                std::ptr::null(),
                K_CF_NUMBER_SINT32_TYPE,
                (&usage_val as *const i32).cast::<c_void>(),
            )
        };
        if v_usage.is_null() {
            return None;
        }
        let _vu_guard = CfGuard(v_usage);

        let keys = [k_page.0, k_usage.0];
        let vals = [v_page, v_usage];
        // SAFETY: ``keys`` and ``vals`` hold 2 valid CFTypeRefs matching ``num_values = 2``,
        // and the callback statics have the exact CoreFoundation struct sizes.
        let matching = unsafe {
            CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                vals.as_ptr(),
                2,
                (&raw const K_CF_TYPE_DICTIONARY_KEY_CALL_BACKS).cast::<c_void>(),
                (&raw const K_CF_TYPE_DICTIONARY_VALUE_CALL_BACKS).cast::<c_void>(),
            )
        };
        if matching.is_null() {
            return None;
        }
        let _match_guard = CfGuard(matching);

        // SAFETY: ``client`` and ``matching`` are valid CF objects.
        unsafe { (fns.set_matching)(client, matching) };
        // SAFETY: ``client`` is a valid IOHIDEventSystemClientRef; returned array is owned.
        let services = unsafe { (fns.copy_services)(client) };
        if services.is_null() {
            return None;
        }
        let _services_guard = CfGuard(services);
        // SAFETY: ``services`` is a non-null CoreFoundation object.
        if unsafe { CFGetTypeID(services) != CFArrayGetTypeID() } {
            return None;
        }

        let k_product = cf_str("Product")?;
        // SAFETY: ``services`` was verified to be a CFArrayRef.
        let count = unsafe { CFArrayGetCount(services) };
        let mut readings: Vec<(String, f64)> = Vec::new();
        for idx in 0..count {
            // SAFETY: ``idx`` is in ``0..count``.
            let svc = unsafe { CFArrayGetValueAtIndex(services, idx) };
            if svc.is_null() {
                continue;
            }
            // SAFETY: ``CopyProperty`` returns an owned CF object released via ``CfGuard``.
            let prop = unsafe { (fns.copy_property)(svc, k_product.0) };
            if prop.is_null() {
                continue;
            }
            let _prop_guard = CfGuard(prop);
            let Some(name) = cf_to_string(prop) else {
                continue;
            };
            // Filter by sensor name before issuing ``CopyEvent`` IPCs so NAND,
            // battery, and chassis sensors are skipped at zero cost.
            if gpu_thermal_sensor_tier(&name).is_none() {
                continue;
            }
            // SAFETY: ``CopyEvent`` returns an owned CF object released via ``CfGuard``.
            let event = unsafe { (fns.copy_event)(svc, K_IOHID_EVENT_TYPE_TEMPERATURE, 0, 0) };
            if event.is_null() {
                continue;
            }
            let _event_guard = CfGuard(event);
            // SAFETY: ``event`` is a valid temperature IOHIDEventRef.
            let celsius = unsafe { (fns.get_float_value)(event, TEMP_FIELD) };
            readings.push((name, celsius));
        }

        pick_gpu_temp(readings.iter().map(|(n, t)| (n.as_str(), *t)))
    }

    type CopyChannelsFn =
        unsafe extern "C" fn(CFStringRef, CFStringRef, u64, u64, u64) -> CFMutableDictionaryRef;
    type MergeChannelsFn =
        unsafe extern "C" fn(CFMutableDictionaryRef, CFMutableDictionaryRef, CFTypeRef);
    type CreateSubscriptionFn = unsafe extern "C" fn(
        *const c_void,
        CFMutableDictionaryRef,
        *mut CFMutableDictionaryRef,
        u64,
        *const c_void,
    ) -> CFTypeRef;
    type CreateSamplesFn =
        unsafe extern "C" fn(CFTypeRef, CFMutableDictionaryRef, *const c_void) -> CFDictionaryRef;
    type CreateSamplesDeltaFn =
        unsafe extern "C" fn(CFDictionaryRef, CFDictionaryRef, *const c_void) -> CFDictionaryRef;
    type ChannelStrFn = unsafe extern "C" fn(CFDictionaryRef) -> CFStringRef;
    type SimpleIntFn = unsafe extern "C" fn(CFDictionaryRef, c_int) -> i64;
    type StateCountFn = unsafe extern "C" fn(CFDictionaryRef) -> c_int;
    type StateNameFn = unsafe extern "C" fn(CFDictionaryRef, c_int) -> CFStringRef;
    type StateResidencyFn = unsafe extern "C" fn(CFDictionaryRef, c_int) -> i64;

    /// Dynamic ``libIOReport.dylib`` subscription for Apple Silicon GPU power
    /// draw (``Energy Model``) and active residency fallback (``GPU Stats``).
    ///
    /// Owned exclusively by ``SamplerState`` and shuttled linearly across
    /// ``spawn_blocking`` ticks (never accessed concurrently).
    pub struct IoReport {
        prev: Option<(Instant, CfGuard)>,
        subbed_channels: CfGuard,
        subscription: CfGuard,
        lib: *mut c_void,
        create_samples: CreateSamplesFn,
        create_delta: CreateSamplesDeltaFn,
        channel_group: ChannelStrFn,
        channel_name: ChannelStrFn,
        channel_unit: ChannelStrFn,
        simple_int: SimpleIntFn,
        state_count: Option<StateCountFn>,
        state_name: Option<StateNameFn>,
        state_residency: Option<StateResidencyFn>,
    }

    // SAFETY: ``IoReport`` is owned exclusively by ``SamplerState`` and moved
    // linearly from one ``spawn_blocking`` invocation to the next; it is never
    // shared or accessed concurrently across threads.
    unsafe impl Send for IoReport {}

    impl Drop for IoReport {
        fn drop(&mut self) {
            // Release every CF object allocated by ``libIOReport.dylib`` BEFORE
            // unloading the library handle so custom CFType destructors remain mapped.
            self.prev = None;
            if !self.subbed_channels.0.is_null() {
                // SAFETY: owned CF object; cleared so ``CfGuard::drop`` is a no-op.
                unsafe { CFRelease(self.subbed_channels.0) };
                self.subbed_channels.0 = std::ptr::null();
            }
            if !self.subscription.0.is_null() {
                // SAFETY: owned IOReport subscription CF object.
                unsafe { CFRelease(self.subscription.0) };
                self.subscription.0 = std::ptr::null();
            }
            if !self.lib.is_null() {
                // SAFETY: ``self.lib`` came from ``dlopen`` in ``IoReport::open``.
                unsafe { libc::dlclose(self.lib) };
                self.lib = std::ptr::null_mut();
            }
        }
    }

    /// RAII guard for a ``dlopen`` handle during ``IoReport::open`` so ``dlclose``
    /// always runs *after* every local ``CfGuard`` on error paths.
    struct DlGuard(*mut c_void);

    impl DlGuard {
        fn disarm(mut self) -> *mut c_void {
            let ptr = self.0;
            self.0 = std::ptr::null_mut();
            ptr
        }
    }

    impl Drop for DlGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: ``self.0`` came from ``dlopen`` and all CF objects
                // allocated from this library have already been released.
                unsafe { libc::dlclose(self.0) };
            }
        }
    }

    impl IoReport {
        pub fn open() -> Option<Self> {
            // SAFETY: static NUL-terminated dylib path; closed on drop after
            // every local ``CfGuard`` unwinds.
            let lib = unsafe {
                libc::dlopen(
                    c"/usr/lib/libIOReport.dylib".as_ptr(),
                    libc::RTLD_LAZY | libc::RTLD_LOCAL,
                )
            };
            if lib.is_null() {
                return None;
            }
            let lib_guard = DlGuard(lib);

            let raw_sym = |name: &CStr| -> Option<*mut c_void> {
                // SAFETY: ``lib_guard.0`` is a valid dlopen handle and ``name`` is NUL-terminated.
                let ptr = unsafe { libc::dlsym(lib_guard.0, name.as_ptr()) };
                (!ptr.is_null()).then_some(ptr)
            };

            macro_rules! load_req {
                ($sym:expr, $ty:ty) => {{
                    let ptr = raw_sym($sym)?;
                    // SAFETY: symbol signature matches Apple's libIOReport C ABI.
                    unsafe { std::mem::transmute::<*mut c_void, $ty>(ptr) }
                }};
            }

            let copy_channels = load_req!(c"IOReportCopyChannelsInGroup", CopyChannelsFn);
            let merge_channels = load_req!(c"IOReportMergeChannels", MergeChannelsFn);
            let create_subscription =
                load_req!(c"IOReportCreateSubscription", CreateSubscriptionFn);
            let create_samples = load_req!(c"IOReportCreateSamples", CreateSamplesFn);
            let create_delta = load_req!(c"IOReportCreateSamplesDelta", CreateSamplesDeltaFn);
            let channel_group = load_req!(c"IOReportChannelGetGroup", ChannelStrFn);
            let channel_name = load_req!(c"IOReportChannelGetChannelName", ChannelStrFn);
            let channel_unit = load_req!(c"IOReportChannelGetUnitLabel", ChannelStrFn);
            let simple_int = load_req!(c"IOReportSimpleGetIntegerValue", SimpleIntFn);

            let state_count = raw_sym(c"IOReportStateGetCount").map(|p| {
                // SAFETY: matches ``IOReportStateGetCount`` C ABI.
                unsafe { std::mem::transmute::<*mut c_void, StateCountFn>(p) }
            });
            let state_name = raw_sym(c"IOReportStateGetNameForIndex").map(|p| {
                // SAFETY: matches ``IOReportStateGetNameForIndex`` C ABI.
                unsafe { std::mem::transmute::<*mut c_void, StateNameFn>(p) }
            });
            let state_residency = raw_sym(c"IOReportStateGetResidency").map(|p| {
                // SAFETY: matches ``IOReportStateGetResidency`` C ABI.
                unsafe { std::mem::transmute::<*mut c_void, StateResidencyFn>(p) }
            });

            let energy_group = cf_str("Energy Model");
            let gpu_group = cf_str("GPU Stats");
            let energy_raw = energy_group
                .as_ref()
                .map(|g| {
                    // SAFETY: valid CFStringRef; returns owned dict or null.
                    unsafe { copy_channels(g.0, std::ptr::null(), 0, 0, 0) }
                })
                .filter(|p| !p.is_null())
                .map(|p| CfGuard(p.cast()));
            let gpu_raw = gpu_group
                .as_ref()
                .map(|g| {
                    // SAFETY: valid CFStringRef; returns owned dict or null.
                    unsafe { copy_channels(g.0, std::ptr::null(), 0, 0, 0) }
                })
                .filter(|p| !p.is_null())
                .map(|p| CfGuard(p.cast()));

            // Clone into an explicitly mutable CFDictionary before merging or
            // subscribing so immutable copies from ``IOReportCopyChannelsInGroup``
            // cannot trigger a CoreFoundation ``SIGABRT``.
            let (first_src, second_src) = match (energy_raw, gpu_raw) {
                (Some(e), Some(g)) => (e, Some(g)),
                (Some(e), None) => (e, None),
                (None, Some(g)) => (g, None),
                (None, None) => return None,
            };
            // SAFETY: ``first_src.0`` is a valid non-null CFDictionaryRef.
            let desired =
                unsafe { CFDictionaryCreateMutableCopy(std::ptr::null(), 0, first_src.0) };
            if desired.is_null() {
                return None;
            }
            let _desired_guard = CfGuard(desired.cast());
            if let Some(second) = second_src {
                // SAFETY: ``desired`` is a mutable channel dict and ``second.0`` is a valid channel dict.
                unsafe { merge_channels(desired, second.0.cast_mut(), std::ptr::null()) };
            }

            let mut subbed: CFMutableDictionaryRef = std::ptr::null_mut();
            // SAFETY: ``desired`` is a non-null mutable channel dict; ``subbed``
            // receives an owned dict and ``sub`` is an owned subscription ref.
            let sub = unsafe {
                create_subscription(std::ptr::null(), desired, &mut subbed, 0, std::ptr::null())
            };
            let sub_guard = (!sub.is_null()).then_some(CfGuard(sub));
            let subbed_guard = (!subbed.is_null()).then_some(CfGuard(subbed.cast()));
            let (Some(subscription), Some(subbed_channels)) = (sub_guard, subbed_guard) else {
                return None;
            };

            Some(Self {
                prev: None,
                subbed_channels,
                subscription,
                lib: lib_guard.disarm(),
                create_samples,
                create_delta,
                channel_group,
                channel_name,
                channel_unit,
                simple_int,
                state_count,
                state_name,
                state_residency,
            })
        }

        /// Samples ``IOReport`` channels and computes ``(usage_fallback,
        /// power_watts)`` from the delta since the previous tick.
        pub fn sample(&mut self, now: Instant) -> (Option<f64>, Option<f64>) {
            // SAFETY: ``subscription`` and ``subbed_channels`` are live owned refs.
            let cur = unsafe {
                (self.create_samples)(
                    self.subscription.0,
                    self.subbed_channels.0.cast_mut(),
                    std::ptr::null(),
                )
            };
            if cur.is_null() {
                return (None, None);
            }
            let cur_guard = CfGuard(cur);
            let Some((prev_at, prev_guard)) = self.prev.replace((now, cur_guard)) else {
                return (None, None);
            };
            let elapsed_secs = now.saturating_duration_since(prev_at).as_secs_f64();
            let Some((_, latest_guard)) = self.prev.as_ref() else {
                return (None, None);
            };

            // SAFETY: both sample dictionaries are valid live CFDictionaryRefs.
            let delta =
                unsafe { (self.create_delta)(prev_guard.0, latest_guard.0, std::ptr::null()) };
            if delta.is_null() {
                return (None, None);
            }
            let _delta_guard = CfGuard(delta);

            let channels_val = dict_val(delta, "IOReportChannels");
            if channels_val.is_null() {
                return (None, None);
            }
            // SAFETY: ``channels_val`` is a non-null CoreFoundation object.
            if unsafe { CFGetTypeID(channels_val) != CFArrayGetTypeID() } {
                return (None, None);
            }

            let mut usage_fallback = None;
            let mut power_watts = None;
            // SAFETY: ``channels_val`` was verified to be a CFArrayRef.
            let count = unsafe { CFArrayGetCount(channels_val) };
            for idx in 0..count {
                // SAFETY: ``idx`` is in ``0..count``.
                let ch = unsafe { CFArrayGetValueAtIndex(channels_val, idx) };
                if ch.is_null() {
                    continue;
                }
                // SAFETY: ``ch`` is a non-null CoreFoundation object.
                if unsafe { CFGetTypeID(ch) != CFDictionaryGetTypeID() } {
                    continue;
                }
                // SAFETY: ``ch`` is a valid channel sample dict; returned
                // CFStringRefs follow the Get rule (borrowed).
                let group = cf_to_string(unsafe { (self.channel_group)(ch) }).unwrap_or_default();
                // SAFETY: ``ch`` is a valid channel sample dict; returned CFStringRef is borrowed.
                let name = cf_to_string(unsafe { (self.channel_name)(ch) }).unwrap_or_default();

                if power_watts.is_none() && is_gpu_energy_channel(&group, &name) {
                    // SAFETY: ``ch`` is a valid channel sample dict; returned CFStringRef is borrowed.
                    let unit = cf_to_string(unsafe { (self.channel_unit)(ch) }).unwrap_or_default();
                    // SAFETY: ``ch`` is a valid simple-integer channel sample dict.
                    let raw = unsafe { (self.simple_int)(ch, 0) };
                    power_watts = ioreport_energy_to_watts(raw, &unit, elapsed_secs);
                } else if usage_fallback.is_none()
                    && is_gpu_perf_channel(&group, &name)
                    && let (Some(get_count), Some(get_name), Some(get_res)) =
                        (self.state_count, self.state_name, self.state_residency)
                {
                    // SAFETY: ``ch`` is a valid state-residency channel sample dict.
                    let n_states = unsafe { get_count(ch) };
                    if n_states > 0 && n_states <= 64 {
                        let mut states: Vec<(String, u64)> = Vec::with_capacity(n_states as usize);
                        for s_idx in 0..n_states {
                            // SAFETY: ``s_idx`` is in ``0..n_states`` for this channel dict.
                            let s_name =
                                cf_to_string(unsafe { get_name(ch, s_idx) }).unwrap_or_default();
                            // SAFETY: ``s_idx`` is in ``0..n_states`` for this channel dict.
                            let ticks = unsafe { get_res(ch, s_idx) };
                            if ticks >= 0 {
                                states.push((s_name, ticks as u64));
                            }
                        }
                        let refs: Vec<(&str, u64)> =
                            states.iter().map(|(s, t)| (s.as_str(), *t)).collect();
                        usage_fallback = ioreport_state_busy_percent(&refs);
                    }
                }
            }

            (usage_fallback, power_watts)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        RawMacGpuStats, build_mac_gpu, decode_cf_data_string, ioreport_energy_to_watts,
        ioreport_state_busy_percent, is_gpu_energy_channel, is_gpu_perf_channel, pick_gpu_temp,
        tidy_mac_gpu_name,
    };

    #[test]
    fn builds_apple_silicon_unified_memory_and_discrete_mac_gpus() {
        let gib = 1024 * 1024 * 1024u64;
        // Apple Silicon AGXAccelerator with unified memory + IOHID temp + IOReport watts.
        let apple_raw = RawMacGpuStats {
            model: Some("Apple M3 Max".into()),
            io_class: Some("AGXAcceleratorG15C".into()),
            device_util_pct: Some(42.6),
            in_use_sys_mem: Some(6 * gib),
            alloc_sys_mem: Some(8 * gib),
            ..Default::default()
        };
        assert!(apple_raw.is_apple_silicon());
        let gpu = build_mac_gpu(&apple_raw, 36 * gib, None, Some(57.4), Some(18.74))
            .expect("Apple Silicon GPU");
        assert_eq!(gpu.name, "Apple M3 Max");
        assert_eq!(gpu.usage, 42.6);
        assert_eq!(gpu.temp, 57.4);
        assert_eq!(gpu.power_watts, Some(18.7));
        assert_eq!(gpu.mem.total, 36.0);
        assert_eq!(gpu.mem.used, 6.0);
        assert_eq!(gpu.mem.free, 30.0);
        assert_eq!(gpu.mem.percent, 16.7);

        // Discrete AMD Mac GPU with dedicated VRAM and built-in Temperature(C).
        let amd_raw = RawMacGpuStats {
            model: Some("AMD Radeon(TM) Pro 5500M".into()),
            io_class: Some("AMDRadeonX6000_AMDNawi14GraphicsAccelerator".into()),
            renderer_util_pct: Some(65.0),
            temp_c: Some(71.0),
            vram_used_bytes: Some(2 * gib),
            vram_free_bytes: Some(6 * gib),
            ..Default::default()
        };
        assert!(!amd_raw.is_apple_silicon());
        let amd = build_mac_gpu(&amd_raw, 32 * gib, None, Some(50.0), None).expect("AMD GPU");
        assert_eq!(amd.name, "AMD Radeon Pro 5500M");
        assert_eq!(amd.usage, 65.0);
        assert_eq!(amd.temp, 71.0);
        assert_eq!(amd.mem.total, 8.0);
        assert_eq!(amd.mem.used, 2.0);
        assert_eq!(amd.mem.percent, 25.0);

        // Intel Mac GPU reporting scaled ``GPU Core Utilization`` (0..=1_000_000_000).
        let intel_raw = RawMacGpuStats {
            model: Some("Intel(R) Iris(TM) Plus Graphics".into()),
            io_class: Some("IntelAccelerator".into()),
            gpu_core_util_raw: Some(250_000_000.0),
            in_use_sys_mem: Some(gib),
            ..Default::default()
        };
        assert!(!intel_raw.is_apple_silicon());
        let intel = build_mac_gpu(&intel_raw, 16 * gib, None, None, None).expect("Intel GPU");
        assert_eq!(intel.name, "Intel Iris Plus Graphics");
        assert_eq!(intel.usage, 25.0);
        assert_eq!(intel.mem.total, 16.0);
        assert_eq!(intel.mem.used, 1.0);

        // Virtual/empty accelerator with no telemetry returns None cleanly.
        let virtual_raw = RawMacGpuStats {
            io_class: Some("AppleParavirtGPU".into()),
            ..Default::default()
        };
        assert_eq!(
            build_mac_gpu(&virtual_raw, 16 * gib, None, None, None),
            None
        );
    }

    #[test]
    fn tidies_mac_gpu_names_and_cf_data_strings() {
        assert_eq!(
            tidy_mac_gpu_name(None, Some("AGXAcceleratorG14S")),
            "Apple GPU"
        );
        assert_eq!(
            tidy_mac_gpu_name(Some("Intel(R) Iris(TM) Plus Graphics"), None),
            "Intel Iris Plus Graphics"
        );
        assert_eq!(tidy_mac_gpu_name(None, None), "Graphics card");

        assert_eq!(
            decode_cf_data_string(b"AMD Radeon Pro 5500M\0\0").as_deref(),
            Some("AMD Radeon Pro 5500M")
        );
        assert_eq!(decode_cf_data_string(b"\0\0"), None);
    }

    #[test]
    fn picks_apple_silicon_gpu_hid_temperature_sensors_with_soc_fallback() {
        // Dedicated GPU sensors win over PMU tdie and ignore NAND/battery/implausible sensors.
        let readings = [
            ("NAND CH0 temp", 36.0),
            ("PMU tdie1", 49.0),
            ("GPU MTR Temp Sensor1", 58.0),
            ("GPU MTR Temp Sensor2", 62.0),
            ("GPU MTR Temp Sensor3", 0.0),
            ("GPU MTR Temp Sensor4", 254.0),
        ];
        assert_eq!(pick_gpu_temp(readings), Some(60.0));

        // Falls back to PMU tdie when no dedicated GPU sensor is exposed.
        assert_eq!(
            pick_gpu_temp([("Battery", 31.0), ("PMU tdie1", 51.4), ("PMU tdie2", 52.6)]),
            Some(52.0)
        );
        assert_eq!(pick_gpu_temp([("NAND CH0 temp", 35.0)]), None);
    }

    #[test]
    fn parses_ioreport_energy_watts_and_pstate_residency() {
        assert!(is_gpu_energy_channel("Energy Model", "GPU Energy"));
        assert!(!is_gpu_energy_channel("Energy Model", "CPU Energy"));
        assert!(is_gpu_perf_channel("GPU Stats", "GPUPH"));

        // 12,500 mJ over 1.0 s = 12.5 W; 8,400,000 uJ over 2.0 s = 4.2 W.
        assert_eq!(ioreport_energy_to_watts(12_500, "mJ", 1.0), Some(12.5));
        assert_eq!(ioreport_energy_to_watts(8_400_000, "uJ", 2.0), Some(4.2));
        assert_eq!(
            ioreport_energy_to_watts(5_000_000_000, "nJ", 1.0),
            Some(5.0)
        );
        assert_eq!(ioreport_energy_to_watts(0, "mJ", 1.0), None);
        assert_eq!(ioreport_energy_to_watts(-100, "mJ", 1.0), None);
        assert_eq!(ioreport_energy_to_watts(12_500, "mJ", 0.0), None);
        assert_eq!(ioreport_energy_to_watts(150, "mJ", 1.0), Some(0.2)); // idle Apple Silicon
        assert_eq!(ioreport_energy_to_watts(20, "mJ", 1.0), None); // 0.02 W rounds below 0.1 W floor

        assert_eq!(
            ioreport_state_busy_percent(&[("OFF", 600), ("P1", 150), ("P2", 250)]),
            Some(40.0)
        );
        assert_eq!(ioreport_state_busy_percent(&[("IDLE", 1000)]), Some(0.0));
        assert_eq!(ioreport_state_busy_percent(&[("OFF", 0), ("P1", 0)]), None);
    }
}
