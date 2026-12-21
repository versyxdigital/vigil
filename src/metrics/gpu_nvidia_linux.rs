//! NVIDIA graphics cards on Linux via ``dlopen("libnvidia-ml.so.1")``.
//!
//! Loading NVML dynamically at runtime adds zero compile-time CUDA/NVML
//! dependencies and stays completely dormant on machines without an NVIDIA
//! display controller (PCI vendor ``0x10de`` with display class ``0x03xxxx``
//! under ``/sys/bus/pci/devices``). Note that static musl builds cannot
//! dynamically load glibc's ``libnvidia-ml.so.1``.
//!
//! Polling runs on a dedicated background thread (``gpu-nvml``) so driver
//! calls never stall the sampler or Tokio runtime. To respect laptop D3cold /
//! RTD3 power saving, we inspect ``power/runtime_status`` in sysfs *before*
//! even calling ``nvmlInit_v2``, deferring NVML initialisation until at least
//! one NVIDIA GPU is awake and skipping NVML queries for any suspended card.

#[cfg(target_os = "linux")]
use std::sync::{Arc, Mutex, Weak};

#[cfg(any(target_os = "linux", test))]
const PLAUSIBLE_C: std::ops::RangeInclusive<f64> = 5.0..=125.0;

/// Returns ``true`` if sysfs PCI ``vendor`` and ``class`` identify an NVIDIA
/// display controller (vendor ``0x10de``, PCI base class ``0x03``), skipping
/// audio/USB-C companion functions or VFIO-only non-display devices.
#[cfg(any(target_os = "linux", test))]
fn is_nvidia_display_controller(vendor: &str, class: &str) -> bool {
    let v = vendor.trim();
    let c = class.trim();
    v.eq_ignore_ascii_case("0x10de")
        && (c.starts_with("0x03") || c.starts_with("0X03"))
        && c.len() >= 6
}

/// Normalises an NVML PCI bus ID (``00000000:01:00.0`` or ``0000:01:00.0``)
/// into the lowercase 4-hex-digit domain form Linux uses under
/// ``/sys/bus/pci/devices`` (``0000:01:00.0``).
#[cfg(any(target_os = "linux", test))]
pub(super) fn normalise_pci_bus_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let mut parts = trimmed.split(':');
    let domain = parts.next()?;
    let bus = parts.next()?;
    let dev_fn = parts.next()?;
    if parts.next().is_some() || domain.is_empty() || bus.is_empty() || dev_fn.is_empty() {
        return None;
    }
    let dom = u32::from_str_radix(domain, 16).ok()?;
    Some(format!(
        "{dom:04x}:{}:{}",
        bus.to_ascii_lowercase(),
        dev_fn.to_ascii_lowercase()
    ))
}

#[cfg(any(target_os = "linux", test))]
fn plausible_temp(raw: u32) -> f64 {
    let c = f64::from(raw);
    if PLAUSIBLE_C.contains(&c) { c } else { 0.0 }
}

/// Converts an NVML milliwatt power reading into watts, filtering out zero or
/// implausible sentinel values.
#[cfg(any(target_os = "linux", test))]
fn plausible_power_mw(milliwatts: u32) -> Option<f64> {
    let watts = super::round1(f64::from(milliwatts) / 1000.0);
    (0.5..=2000.0).contains(&watts).then_some(watts)
}

#[cfg(target_os = "linux")]
pub struct Reader {
    latest: Arc<Mutex<Vec<crate::snapshot::Gpu>>>,
}

#[cfg(target_os = "linux")]
impl Reader {
    pub fn start() -> Self {
        let latest = Arc::new(Mutex::new(Vec::new()));
        let pci_ids = nvidia_display_pci_ids();
        if pci_ids.is_empty() {
            return Self { latest };
        }
        let weak = Arc::downgrade(&latest);
        if let Err(e) = std::thread::Builder::new()
            .name("gpu-nvml".into())
            .spawn(move || poll(weak, pci_ids))
        {
            tracing::warn!("NVIDIA NVML reader disabled: could not start thread: {e}");
        }
        Self { latest }
    }

    pub fn read_all(&self) -> Vec<crate::snapshot::Gpu> {
        self.latest
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }
}

/// Lists sysfs PCI bus IDs (e.g. ``0000:01:00.0``) for all NVIDIA display
/// controllers without opening any driver device node.
#[cfg(target_os = "linux")]
fn nvidia_display_pci_ids() -> Vec<String> {
    let Ok(entries) = std::fs::read_dir("/sys/bus/pci/devices") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(vendor) = std::fs::read_to_string(path.join("vendor")) else {
            continue;
        };
        let Ok(class) = std::fs::read_to_string(path.join("class")) else {
            continue;
        };
        if is_nvidia_display_controller(&vendor, &class) {
            out.push(entry.file_name().to_string_lossy().to_ascii_lowercase());
        }
    }
    out.sort_unstable();
    out
}

#[cfg(target_os = "linux")]
fn is_pci_suspended(bus_id: &str) -> bool {
    let path = format!("/sys/bus/pci/devices/{bus_id}/power/runtime_status");
    std::fs::read_to_string(path).is_ok_and(|s| s.trim() == "suspended")
}

#[cfg(target_os = "linux")]
fn poll(latest: Weak<Mutex<Vec<crate::snapshot::Gpu>>>, pci_ids: Vec<String>) {
    use std::time::Duration;

    const POLL_EVERY: Duration = Duration::from_secs(1);
    const RETRY_EVERY: u32 = 30;
    const REOPEN_AFTER_FAILS: u32 = 3;

    let mut session: Option<(Nvml, Vec<NvmlDeviceMeta>)> = None;
    let mut retry_wait: u32 = 0;
    let mut consecutive_failures: u32 = 0;
    let mut logged_missing_lib = false;

    loop {
        let Some(out) = latest.upgrade() else {
            return;
        };

        let any_suspended = pci_ids.iter().any(|id| is_pci_suspended(id));
        let all_suspended = pci_ids.iter().all(|id| is_pci_suspended(id));

        if session.is_none() {
            if all_suspended {
                // Never call ``nvmlInit_v2`` while every NVIDIA GPU is
                // runtime-suspended: doing so would wake a laptop's dGPU.
                drop(out);
                std::thread::sleep(POLL_EVERY);
                continue;
            }
            if retry_wait > 0 {
                retry_wait -= 1;
                drop(out);
                std::thread::sleep(POLL_EVERY);
                continue;
            }
            match Nvml::load() {
                Some(nvml) => {
                    let devices = nvml.discover(any_suspended);
                    if devices.is_empty() {
                        retry_wait = RETRY_EVERY;
                    } else {
                        let names: Vec<&str> = devices.iter().map(|d| d.name.as_str()).collect();
                        tracing::info!("GPU (NVML): reading {}", names.join(", "));
                        session = Some((nvml, devices));
                        consecutive_failures = 0;
                    }
                }
                None => {
                    if !logged_missing_lib {
                        tracing::debug!(
                            "NVIDIA PCI device present but libnvidia-ml.so.1 could not be loaded"
                        );
                        logged_missing_lib = true;
                    }
                    retry_wait = RETRY_EVERY;
                }
            }
        }

        if let Some((nvml, devices)) = session.as_mut() {
            let (readings, awake_queried, awake_succeeded) = nvml.sample(devices, any_suspended);
            if awake_queried > 0 && awake_succeeded == 0 {
                consecutive_failures = consecutive_failures.saturating_add(1);
                if consecutive_failures >= REOPEN_AFTER_FAILS {
                    tracing::debug!("NVML device queries stopped answering; reopening session");
                    session = None;
                    retry_wait = RETRY_EVERY;
                    consecutive_failures = 0;
                }
            } else {
                consecutive_failures = 0;
                if let Ok(mut guard) = out.lock() {
                    *guard = readings;
                }
            }
        }

        drop(out);
        std::thread::sleep(POLL_EVERY);
    }
}

#[cfg(target_os = "linux")]
struct NvmlDeviceMeta {
    handle: *mut std::ffi::c_void,
    name: String,
    pci_bus_id: Option<String>,
    total_vram: u64,
}

#[cfg(target_os = "linux")]
#[repr(C)]
#[allow(dead_code)]
struct NvmlUtilization {
    gpu: std::ffi::c_uint,
    _memory: std::ffi::c_uint,
}

#[cfg(target_os = "linux")]
#[repr(C)]
#[allow(dead_code)]
struct NvmlMemory {
    total: std::ffi::c_ulonglong,
    _free: std::ffi::c_ulonglong,
    used: std::ffi::c_ulonglong,
}

#[cfg(target_os = "linux")]
#[repr(C)]
#[allow(dead_code)]
struct NvmlPciInfoV3 {
    _bus_id_legacy: [std::ffi::c_char; 16],
    domain: std::ffi::c_uint,
    bus: std::ffi::c_uint,
    device: std::ffi::c_uint,
    _pci_device_id: std::ffi::c_uint,
    _pci_sub_system_id: std::ffi::c_uint,
    bus_id: [std::ffi::c_char; 32],
}

#[cfg(target_os = "linux")]
struct Nvml {
    lib: *mut std::ffi::c_void,
    shutdown: unsafe extern "C" fn() -> std::ffi::c_int,
    device_get_count: unsafe extern "C" fn(*mut std::ffi::c_uint) -> std::ffi::c_int,
    device_get_handle:
        unsafe extern "C" fn(std::ffi::c_uint, *mut *mut std::ffi::c_void) -> std::ffi::c_int,
    device_get_name: unsafe extern "C" fn(
        *mut std::ffi::c_void,
        *mut std::ffi::c_char,
        std::ffi::c_uint,
    ) -> std::ffi::c_int,
    device_get_pci_info_v3:
        Option<unsafe extern "C" fn(*mut std::ffi::c_void, *mut NvmlPciInfoV3) -> std::ffi::c_int>,
    device_get_pci_info_v2:
        Option<unsafe extern "C" fn(*mut std::ffi::c_void, *mut NvmlPciInfoV3) -> std::ffi::c_int>,
    device_get_utilization:
        unsafe extern "C" fn(*mut std::ffi::c_void, *mut NvmlUtilization) -> std::ffi::c_int,
    device_get_memory:
        unsafe extern "C" fn(*mut std::ffi::c_void, *mut NvmlMemory) -> std::ffi::c_int,
    device_get_temp: unsafe extern "C" fn(
        *mut std::ffi::c_void,
        std::ffi::c_uint,
        *mut std::ffi::c_uint,
    ) -> std::ffi::c_int,
    device_get_power_usage: Option<
        unsafe extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_uint) -> std::ffi::c_int,
    >,
}

#[cfg(target_os = "linux")]
impl Nvml {
    fn load() -> Option<Self> {
        use std::ffi::{CStr, c_char, c_int, c_uint, c_void};

        const LIBS: [&CStr; 2] = [c"libnvidia-ml.so.1", c"libnvidia-ml.so"];
        let mut lib: *mut c_void = std::ptr::null_mut();
        for candidate in LIBS {
            // SAFETY: valid static NUL-terminated library soname.
            lib = unsafe { libc::dlopen(candidate.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
            if !lib.is_null() {
                break;
            }
        }
        if lib.is_null() {
            return None;
        }

        // SAFETY: ``sym`` is a static NUL-terminated symbol name and ``lib`` is
        // a valid dlopen handle.
        let raw_sym = |sym: &CStr| -> Option<*mut c_void> {
            let ptr = unsafe { libc::dlsym(lib, sym.as_ptr()) };
            (!ptr.is_null()).then_some(ptr)
        };

        macro_rules! load_fn {
            ($name:expr, $ty:ty) => {
                match raw_sym($name) {
                    // SAFETY: NVML C ABI defines these exact signatures.
                    Some(ptr) => unsafe { std::mem::transmute::<*mut c_void, $ty>(ptr) },
                    None => {
                        // SAFETY: ``lib`` came from dlopen above.
                        unsafe { libc::dlclose(lib) };
                        return None;
                    }
                }
            };
        }

        let init = load_fn!(c"nvmlInit_v2", unsafe extern "C" fn() -> c_int);
        let shutdown = load_fn!(c"nvmlShutdown", unsafe extern "C" fn() -> c_int);
        let device_get_count = load_fn!(
            c"nvmlDeviceGetCount_v2",
            unsafe extern "C" fn(*mut c_uint) -> c_int
        );
        let device_get_handle = load_fn!(
            c"nvmlDeviceGetHandleByIndex_v2",
            unsafe extern "C" fn(c_uint, *mut *mut c_void) -> c_int
        );
        let device_get_name = load_fn!(
            c"nvmlDeviceGetName",
            unsafe extern "C" fn(*mut c_void, *mut c_char, c_uint) -> c_int
        );
        let device_get_utilization = load_fn!(
            c"nvmlDeviceGetUtilizationRates",
            unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> c_int
        );
        let device_get_memory = load_fn!(
            c"nvmlDeviceGetMemoryInfo",
            unsafe extern "C" fn(*mut c_void, *mut NvmlMemory) -> c_int
        );
        let device_get_temp = load_fn!(
            c"nvmlDeviceGetTemperature",
            unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint) -> c_int
        );
        type PciFn = unsafe extern "C" fn(*mut c_void, *mut NvmlPciInfoV3) -> c_int;
        let device_get_pci_info_v3 = raw_sym(c"nvmlDeviceGetPciInfo_v3").map(|ptr| {
            // SAFETY: matches NVML ``nvmlDeviceGetPciInfo_v3`` C ABI.
            unsafe { std::mem::transmute::<*mut c_void, PciFn>(ptr) }
        });
        let device_get_pci_info_v2 = raw_sym(c"nvmlDeviceGetPciInfo_v2").map(|ptr| {
            // SAFETY: ``NvmlPciInfoV3`` is a strict superset of ``nvmlPciInfo_t``
            // (all v2 fields occupy the same leading bytes), so passing a
            // zeroed ``NvmlPciInfoV3`` buffer is valid for ``v2``.
            unsafe { std::mem::transmute::<*mut c_void, PciFn>(ptr) }
        });
        type PowerFn = unsafe extern "C" fn(*mut c_void, *mut c_uint) -> c_int;
        let device_get_power_usage = raw_sym(c"nvmlDeviceGetPowerUsage").map(|ptr| {
            // SAFETY: matches NVML ``nvmlDeviceGetPowerUsage`` C ABI.
            unsafe { std::mem::transmute::<*mut c_void, PowerFn>(ptr) }
        });

        // SAFETY: standard NVML initialisation before any device queries.
        if unsafe { init() } != 0 {
            // SAFETY: ``lib`` came from dlopen above.
            unsafe { libc::dlclose(lib) };
            return None;
        }

        Some(Self {
            lib,
            shutdown,
            device_get_count,
            device_get_handle,
            device_get_name,
            device_get_pci_info_v3,
            device_get_pci_info_v2,
            device_get_utilization,
            device_get_memory,
            device_get_temp,
            device_get_power_usage,
        })
    }

    fn read_pci_bus_id(&self, handle: *mut std::ffi::c_void) -> Option<String> {
        let extract = |info: &NvmlPciInfoV3| -> Option<String> {
            let raw = &info.bus_id;
            let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
            if end > 0 {
                let bytes: Vec<u8> = raw[..end].iter().map(|&b| b as u8).collect();
                if let Some(norm) = normalise_pci_bus_id(&String::from_utf8_lossy(&bytes)) {
                    return Some(norm);
                }
            }
            Some(format!(
                "{:04x}:{:02x}:{:02x}.0",
                info.domain, info.bus, info.device
            ))
        };

        if let Some(get_pci) = self.device_get_pci_info_v3 {
            // SAFETY: NvmlPciInfoV3 is plain-old-data.
            let mut info: NvmlPciInfoV3 = unsafe { std::mem::zeroed() };
            if unsafe { get_pci(handle, &mut info) } == 0 {
                return extract(&info);
            }
        }
        if let Some(get_pci) = self.device_get_pci_info_v2 {
            // SAFETY: NvmlPciInfoV3 begins with the exact v2 struct layout.
            let mut info: NvmlPciInfoV3 = unsafe { std::mem::zeroed() };
            if unsafe { get_pci(handle, &mut info) } == 0 {
                return extract(&info);
            }
        }
        None
    }

    fn read_name(&self, handle: *mut std::ffi::c_void) -> Option<String> {
        use std::ffi::{CStr, c_char, c_uint};

        let mut name_buf = [0 as c_char; 96];
        // SAFETY: ``handle`` is a valid NVML device handle and ``name_buf``
        // holds 96 bytes.
        if unsafe {
            (self.device_get_name)(handle, name_buf.as_mut_ptr(), name_buf.len() as c_uint)
        } != 0
        {
            return None;
        }
        name_buf[name_buf.len() - 1] = 0;
        // SAFETY: ``name_buf`` is guaranteed NUL-terminated above.
        let raw = unsafe { CStr::from_ptr(name_buf.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        let clean = super::without_marks(&raw);
        (!clean.is_empty()).then_some(clean)
    }

    fn discover(&self, any_pci_suspended: bool) -> Vec<NvmlDeviceMeta> {
        use std::ffi::{c_uint, c_void};

        let mut count: c_uint = 0;
        // SAFETY: ``count`` is a valid out-pointer.
        if unsafe { (self.device_get_count)(&mut count) } != 0 || count == 0 {
            return Vec::new();
        }

        let mut out = Vec::with_capacity(count as usize);
        for index in 0..count {
            let mut handle: *mut c_void = std::ptr::null_mut();
            // SAFETY: ``handle`` is a valid out-pointer.
            if unsafe { (self.device_get_handle)(index, &mut handle) } != 0 || handle.is_null() {
                continue;
            }

            let pci_bus_id = self.read_pci_bus_id(handle);
            let asleep = match pci_bus_id.as_deref() {
                Some(id) => is_pci_suspended(id),
                None => any_pci_suspended,
            };
            let name = if asleep {
                "NVIDIA graphics".into()
            } else {
                self.read_name(handle)
                    .unwrap_or_else(|| "NVIDIA graphics".into())
            };

            let total_vram = if asleep {
                0
            } else {
                let mut mem = NvmlMemory {
                    total: 0,
                    _free: 0,
                    used: 0,
                };
                // SAFETY: ``mem`` is a valid out-pointer.
                if unsafe { (self.device_get_memory)(handle, &mut mem) } == 0 {
                    mem.total
                } else {
                    0
                }
            };

            out.push(NvmlDeviceMeta {
                handle,
                name,
                pci_bus_id,
                total_vram,
            });
        }
        out
    }

    /// Samples every discovered device, returning ``(readings, awake_queried,
    /// awake_succeeded)`` so the poll loop can detect a lost driver session
    /// without counting runtime-suspended cards as failures.
    fn sample(
        &self,
        devices: &mut [NvmlDeviceMeta],
        any_pci_suspended: bool,
    ) -> (Vec<crate::snapshot::Gpu>, usize, usize) {
        use std::ffi::c_uint;

        const NVML_TEMPERATURE_GPU: c_uint = 0;

        let mut out = Vec::with_capacity(devices.len());
        let mut awake_queried = 0usize;
        let mut awake_succeeded = 0usize;

        for dev in devices {
            let asleep = match dev.pci_bus_id.as_deref() {
                Some(id) => is_pci_suspended(id),
                // If we couldn't identify a card's PCI bus ID while any NVIDIA
                // GPU on the host is suspended, err on the side of power saving.
                None => any_pci_suspended,
            };
            if asleep {
                out.push(crate::snapshot::Gpu {
                    name: dev.name.clone(),
                    usage: 0.0,
                    temp: 0.0,
                    mem: super::gpu::memory(dev.total_vram, 0),
                    power_watts: None,
                    fan_rpm: None,
                });
                continue;
            }

            awake_queried += 1;
            let mut any_ok = false;

            if dev.name == "NVIDIA graphics"
                && let Some(fresh_name) = self.read_name(dev.handle)
            {
                dev.name = fresh_name;
            }

            let mut util = NvmlUtilization { gpu: 0, _memory: 0 };
            // SAFETY: ``dev.handle`` is a valid NVML device handle for this session.
            let usage = if unsafe { (self.device_get_utilization)(dev.handle, &mut util) } == 0 {
                any_ok = true;
                f64::from(util.gpu.min(100))
            } else {
                0.0
            };

            let mut mem = NvmlMemory {
                total: 0,
                _free: 0,
                used: 0,
            };
            // SAFETY: ``dev.handle`` and ``mem`` are valid.
            let memory = if unsafe { (self.device_get_memory)(dev.handle, &mut mem) } == 0 {
                any_ok = true;
                if dev.total_vram == 0 && mem.total > 0 {
                    dev.total_vram = mem.total;
                }
                super::gpu::memory(mem.total, mem.used)
            } else {
                super::gpu::memory(dev.total_vram, 0)
            };

            let mut raw_temp: c_uint = 0;
            // SAFETY: ``dev.handle`` and ``raw_temp`` are valid.
            let temp = if unsafe {
                (self.device_get_temp)(dev.handle, NVML_TEMPERATURE_GPU, &mut raw_temp)
            } == 0
            {
                any_ok = true;
                plausible_temp(raw_temp)
            } else {
                0.0
            };

            let power_watts = self.device_get_power_usage.and_then(|get_power| {
                let mut mw: c_uint = 0;
                // SAFETY: ``dev.handle`` and ``mw`` are valid.
                if unsafe { get_power(dev.handle, &mut mw) } == 0 {
                    plausible_power_mw(mw)
                } else {
                    None
                }
            });

            if any_ok {
                awake_succeeded += 1;
            }

            out.push(crate::snapshot::Gpu {
                name: dev.name.clone(),
                usage,
                temp,
                mem: memory,
                power_watts,
                fan_rpm: None,
            });
        }
        (out, awake_queried, awake_succeeded)
    }
}

#[cfg(target_os = "linux")]
impl Drop for Nvml {
    fn drop(&mut self) {
        // SAFETY: matches ``nvmlInit_v2`` and ``dlopen`` in ``Nvml::load``.
        unsafe {
            let _ = (self.shutdown)();
            libc::dlclose(self.lib);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        is_nvidia_display_controller, normalise_pci_bus_id, plausible_power_mw, plausible_temp,
    };

    #[test]
    fn filters_nvidia_pci_functions_to_display_controllers() {
        assert!(is_nvidia_display_controller("0x10de\n", "0x030000\n"));
        assert!(is_nvidia_display_controller("0x10DE", "0x030200")); // 3D controller
        assert!(!is_nvidia_display_controller("0x10de", "0x040300")); // HDA audio
        assert!(!is_nvidia_display_controller("0x1002", "0x030000")); // AMD
    }

    #[test]
    fn normalises_nvml_pci_bus_ids_for_sysfs_lookup() {
        assert_eq!(
            normalise_pci_bus_id("00000000:01:00.0").as_deref(),
            Some("0000:01:00.0")
        );
        assert_eq!(
            normalise_pci_bus_id("0000:AB:00.0\n").as_deref(),
            Some("0000:ab:00.0")
        );
        assert_eq!(normalise_pci_bus_id("bad"), None);
        assert_eq!(normalise_pci_bus_id("zzzz:01:00.0"), None);
    }

    #[test]
    fn plausible_temp_filters_invalid_nvml_readings() {
        assert_eq!(plausible_temp(0), 0.0);
        assert_eq!(plausible_temp(4), 0.0);
        assert_eq!(plausible_temp(62), 62.0);
        assert_eq!(plausible_temp(125), 125.0);
        assert_eq!(plausible_temp(255), 0.0);
    }

    #[test]
    fn plausible_power_filters_invalid_nvml_readings() {
        assert_eq!(plausible_power_mw(0), None);
        assert_eq!(plausible_power_mw(200), None);
        assert_eq!(plausible_power_mw(142_650), Some(142.7));
        assert_eq!(plausible_power_mw(2_500_000), None);
    }
}
