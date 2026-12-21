//! CPU temperature on Windows.
//!
//! A background thread polls the sources once a second, in this order,
//! and publishes the first reading it gets:
//!
//! 1. HWiNFO's shared memory (if HWiNFO runs with shared memory enabled)
//! 2. MSI Afterburner's shared memory (if Afterburner runs in this session)
//! 3. LibreHardwareMonitor / OpenHardwareMonitor's WMI namespace
//! 4. The ACPI thermal zone, once its value has been seen to move
//!
//! None of these needs admin rights or a driver of our own. The thread
//! keeps WMI's COM state on one thread, and keeps a slow or hung WMI query
//! from stalling the sampler.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use serde::Deserialize;
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Memory::{
    FILE_MAP_READ, MEMORY_BASIC_INFORMATION, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile,
    VirtualQuery,
};

use super::pdh::Pdh;
use super::temp_parse::{ThermalZones, afterburner, hwinfo, lhm};

const POLL_EVERY: Duration = Duration::from_secs(1);
/// How often to look for a monitor app's WMI namespace while none is
/// running. Connecting to a missing namespace costs a COM round trip.
const WMI_RETRY_EVERY: Duration = Duration::from_secs(30);
/// How often to retry opening the ACPI thermal zone PDH counter if it
/// wasn't available at startup (for example right after boot).
const ZONES_RETRY_EVERY: Duration = Duration::from_secs(30);
/// Consecutive missed samples before dropping an open thermal-zone handle
/// so the periodic retry can reopen it.
const ZONES_REOPEN_AFTER: u32 = 3;
/// Upper bound on a shared-memory copy, far above either app's real size.
const MAX_SHARED_MEMORY: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
enum Source {
    HwInfo = 1,
    Afterburner = 2,
    LibreHardwareMonitor = 3,
    OpenHardwareMonitor = 4,
    ThermalZone = 5,
}

impl Source {
    fn describe(self) -> &'static str {
        match self {
            Source::HwInfo => "HWiNFO",
            Source::Afterburner => "MSI Afterburner",
            Source::LibreHardwareMonitor => "LibreHardwareMonitor",
            Source::OpenHardwareMonitor => "OpenHardwareMonitor",
            Source::ThermalZone => "the ACPI thermal zone",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Source::HwInfo => "HWiNFO",
            Source::Afterburner => "MSI Afterburner",
            Source::LibreHardwareMonitor => "LibreHardwareMonitor",
            Source::OpenHardwareMonitor => "OpenHardwareMonitor",
            Source::ThermalZone => "ACPI Thermal Zone",
        }
    }

    fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Source::HwInfo),
            2 => Some(Source::Afterburner),
            3 => Some(Source::LibreHardwareMonitor),
            4 => Some(Source::OpenHardwareMonitor),
            5 => Some(Source::ThermalZone),
            _ => None,
        }
    }
}

struct Shared {
    /// °C as ``f64`` bits; NaN when no source has a reading.
    temp_bits: AtomicU64,
    /// Encoded ``Source`` discriminant (0 = none).
    source: AtomicU8,
}

/// The latest CPU temperature and its active sensor source, kept fresh by a
/// background thread that stops once this is dropped.
pub struct CpuTemp {
    shared: Arc<Shared>,
}

impl CpuTemp {
    pub fn start() -> Self {
        let shared = Arc::new(Shared {
            temp_bits: AtomicU64::new(f64::NAN.to_bits()),
            source: AtomicU8::new(0),
        });
        let weak = Arc::downgrade(&shared);
        if let Err(e) = std::thread::Builder::new()
            .name("cpu-temp".into())
            .spawn(move || poll(weak))
        {
            tracing::warn!(
                "CPU temperature disabled: could not start its thread: {}",
                e
            );
        }
        Self { shared }
    }

    pub fn read(&self) -> Option<f64> {
        let v = f64::from_bits(self.shared.temp_bits.load(Ordering::Relaxed));
        (!v.is_nan()).then_some(v)
    }

    pub fn source_name(&self) -> Option<&'static str> {
        Source::from_code(self.shared.source.load(Ordering::Relaxed)).map(Source::label)
    }
}

fn poll(latest: Weak<Shared>) {
    let mut wmi = Wmi::default();
    let mut zones: Option<(Pdh, f64)> = None;
    let mut last_zones_attempt: Option<Instant> = None;
    let mut zone_misses: u32 = 0;
    let mut tracker = ThermalZones::default();
    let mut current: Option<Option<Source>> = None;
    let mut shm_buf: Vec<u8> = Vec::new();

    loop {
        let Some(out) = latest.upgrade() else {
            return;
        };

        if zones.is_none() && last_zones_attempt.is_none_or(|t| t.elapsed() >= ZONES_RETRY_EVERY) {
            last_zones_attempt = Some(Instant::now());
            zones = open_thermal_zones();
            zone_misses = 0;
        }

        // Sample the zones every tick even while another source wins, so a
        // live zone is already known if that app exits.
        let zone = match zones.as_mut() {
            Some(open) => match sample_zones(open) {
                Some(samples) => {
                    zone_misses = 0;
                    tracker.update(&samples)
                }
                None => {
                    zone_misses = zone_misses.saturating_add(1);
                    if zone_misses >= ZONES_REOPEN_AFTER {
                        zones = None;
                        zone_misses = 0;
                    }
                    None
                }
            },
            None => None,
        };

        let shm_reading = shared_memory(hwinfo::NAME, &mut shm_buf)
            .and_then(hwinfo::cpu_temp)
            .map(|c| (Source::HwInfo, c))
            .or_else(|| {
                shared_memory(afterburner::NAME, &mut shm_buf)
                    .and_then(afterburner::cpu_temp)
                    .map(|c| (Source::Afterburner, c))
            });
        if shm_reading.is_none() && shm_buf.capacity() > 0 {
            // Release shared-memory backing storage promptly when neither
            // monitoring app is running.
            shm_buf.clear();
            shm_buf.shrink_to_fit();
        }
        let reading = shm_reading
            .or_else(|| wmi.cpu_temp())
            .or(zone.map(|c| (Source::ThermalZone, c)));

        let source = reading.map(|(s, _)| s);
        if current != Some(source) {
            match source {
                Some(s) => tracing::info!("CPU temperature: reading from {}", s.describe()),
                None => tracing::info!(
                    "CPU temperature: no sensor available, reporting 0. Windows needs a \
                     monitoring app for this; run HWiNFO (with shared memory enabled), \
                     MSI Afterburner, LibreHardwareMonitor or OpenHardwareMonitor"
                ),
            }
            current = Some(source);
        }
        let value = reading.map_or(f64::NAN, |(_, c)| c);
        out.temp_bits.store(value.to_bits(), Ordering::Relaxed);
        out.source
            .store(source.map_or(0, |s| s as u8), Ordering::Relaxed);
        drop(out);

        std::thread::sleep(POLL_EVERY);
    }
}

/// Copy a named shared-memory section into ``buf``, or ``None`` if no app has
/// created it. Reusing ``buf`` avoids per-second multi-megabyte heap churn
/// while still opening and closing the mapping each poll so an app that
/// restarts is picked up again.
fn shared_memory<'a>(name: &str, buf: &'a mut Vec<u8>) -> Option<&'a [u8]> {
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: ``wide`` is NUL-terminated. The view is only read within the
    // region size VirtualQuery reports, then unmapped, and the handle is
    // closed on every path. The writer may update the region while we
    // copy; the parsers validate everything they read.
    unsafe {
        let handle = OpenFileMappingW(FILE_MAP_READ, 0, wide.as_ptr());
        if handle.is_null() {
            return None;
        }
        let view = MapViewOfFile(handle, FILE_MAP_READ, 0, 0, 0);
        let mut copied_len = None;
        if !view.Value.is_null() {
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            let got = VirtualQuery(
                view.Value,
                &mut info,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            );
            if got != 0 {
                let len = info.RegionSize.min(MAX_SHARED_MEMORY);
                buf.resize(len, 0);
                std::ptr::copy_nonoverlapping(view.Value as *const u8, buf.as_mut_ptr(), len);
                copied_len = Some(len);
            }
            UnmapViewOfFile(view);
        }
        CloseHandle(handle);
        copied_len.map(|len| &buf[..len])
    }
}

#[derive(Deserialize)]
#[serde(rename = "Sensor", rename_all = "PascalCase")]
struct WmiSensor {
    identifier: String,
    name: String,
    value: f64,
}

/// A connection to whichever hardware monitor's WMI namespace currently
/// reports CPU temperatures.
struct Wmi<C = wmi::WMIConnection> {
    /// The connection, and which app's namespace it is.
    conn: Option<(C, Source)>,
    last_attempt: Option<Instant>,
}

impl<C> Default for Wmi<C> {
    fn default() -> Self {
        Self {
            conn: None,
            last_attempt: None,
        }
    }
}

impl Wmi<wmi::WMIConnection> {
    /// The CPU temperature, and which app it came from.
    fn cpu_temp(&mut self) -> Option<(Source, f64)> {
        self.cpu_temp_with(
            Instant::now(),
            |ns| wmi::WMIConnection::with_namespace_path(ns).ok(),
            |conn| {
                let rows: Vec<WmiSensor> =
                    conn.raw_query(Self::QUERY).map_err(|e| e.to_string())?;
                Ok(rows
                    .into_iter()
                    .map(|r| lhm::Sensor {
                        identifier: r.identifier,
                        name: r.name,
                        value: r.value,
                    })
                    .collect())
            },
        )
    }
}

impl<C> Wmi<C> {
    const NAMESPACES: [(&str, Source); 2] = [
        ("ROOT\\LibreHardwareMonitor", Source::LibreHardwareMonitor),
        ("ROOT\\OpenHardwareMonitor", Source::OpenHardwareMonitor),
    ];
    const QUERY: &str =
        "SELECT Identifier, Name, Value FROM Sensor WHERE SensorType = 'Temperature'";

    /// Queries an open connection, or probes the namespaces when none is
    /// held (at most every ``WMI_RETRY_EVERY``). A namespace that stays
    /// registered after its app exits returns zero rows rather than an
    /// error; dropping the connection when no CPU temperature comes back
    /// avoids polling an empty namespace every second and lets the other
    /// monitor take over.
    fn cpu_temp_with(
        &mut self,
        now: Instant,
        mut connect: impl FnMut(&str) -> Option<C>,
        mut query: impl FnMut(&C) -> Result<Vec<lhm::Sensor>, String>,
    ) -> Option<(Source, f64)> {
        if let Some((conn, source)) = self.conn.as_ref() {
            let source = *source;
            match query(conn) {
                Ok(sensors) => {
                    if let Some(c) = lhm::cpu_temp(&sensors) {
                        return Some((source, c));
                    }
                    self.conn = None;
                    self.last_attempt = Some(now);
                    return None;
                }
                Err(e) => {
                    // The app exited (the namespace goes with it) or WMI hiccuped.
                    tracing::debug!("hardware monitor WMI query failed: {}", e);
                    self.conn = None;
                    self.last_attempt = Some(now);
                    return None;
                }
            }
        }

        if self
            .last_attempt
            .is_some_and(|t| now.saturating_duration_since(t) < WMI_RETRY_EVERY)
        {
            return None;
        }
        self.last_attempt = Some(now);
        for &(ns, source) in &Self::NAMESPACES {
            let Some(conn) = connect(ns) else {
                continue;
            };
            let Ok(sensors) = query(&conn) else {
                continue;
            };
            if let Some(c) = lhm::cpu_temp(&sensors) {
                self.conn = Some((conn, source));
                return Some((source, c));
            }
        }
        None
    }
}

/// The thermal zones' counter and the multiplier from its unit to Kelvin:
/// "High Precision Temperature" (tenths of a Kelvin, Windows 10 1709+)
/// with "Temperature" (whole Kelvin) as the fallback. ``None`` when the
/// PC exposes no thermal zones.
fn open_thermal_zones() -> Option<(Pdh, f64)> {
    [
        (
            "\\Thermal Zone Information(*)\\High Precision Temperature",
            0.1,
        ),
        ("\\Thermal Zone Information(*)\\Temperature", 1.0),
    ]
    .into_iter()
    .find_map(|(path, to_kelvin)| Some((Pdh::open(path)?, to_kelvin)))
}

/// One reading per zone, in Kelvin.
fn sample_zones((pdh, to_kelvin): &mut (Pdh, f64)) -> Option<Vec<(String, f64)>> {
    let mut samples = pdh.sample()?;
    for (_, value) in &mut samples {
        *value *= *to_kelvin;
    }
    Some(samples)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{Source, WMI_RETRY_EVERY, Wmi};
    use crate::metrics::temp_parse::lhm;

    fn cpu_sensor(temp: f64) -> Vec<lhm::Sensor> {
        vec![lhm::Sensor {
            identifier: "/intelcpu/0/temperature/0".into(),
            name: "CPU Package".into(),
            value: temp,
        }]
    }

    /// The log names the app whose namespace answered.
    #[test]
    fn each_hardware_monitor_is_named_as_itself() {
        for (namespace, source) in Wmi::<()>::NAMESPACES {
            assert_eq!(namespace.strip_prefix("ROOT\\"), Some(source.describe()));
        }
    }

    #[test]
    fn empty_wmi_namespace_falls_through_and_exited_monitor_backs_off() {
        let mut wmi: Wmi<&'static str> = Wmi::default();
        let start = Instant::now();

        // LibreHardwareMonitor's namespace exists but returns no rows;
        // OpenHardwareMonitor is running and answers instead.
        let reading = wmi.cpu_temp_with(
            start,
            |ns| match ns {
                "ROOT\\LibreHardwareMonitor" => Some("lhm"),
                "ROOT\\OpenHardwareMonitor" => Some("ohm"),
                _ => None,
            },
            |&conn| match conn {
                "lhm" => Ok(Vec::new()),
                "ohm" => Ok(cpu_sensor(63.0)),
                _ => Ok(Vec::new()),
            },
        );
        assert_eq!(reading, Some((Source::OpenHardwareMonitor, 63.0)));

        // OpenHardwareMonitor exits while leaving its WMI namespace empty:
        // connection is dropped and WMI isn't queried again until retry.
        let mut queries = 0;
        let gone = wmi.cpu_temp_with(
            start + Duration::from_secs(1),
            |_| panic!("should not reconnect while holding an open handle"),
            |_| {
                queries += 1;
                Ok(Vec::new())
            },
        );
        assert_eq!(gone, None);
        assert_eq!(queries, 1);

        let mut connects = 0;
        let waiting = wmi.cpu_temp_with(
            start + Duration::from_secs(2),
            |_| {
                connects += 1;
                Some("lhm")
            },
            |_| Ok(cpu_sensor(55.0)),
        );
        assert_eq!(waiting, None);
        assert_eq!(connects, 0);

        // Once the retry window passes, a newly started monitor is found.
        let resumed = wmi.cpu_temp_with(
            start + Duration::from_secs(1) + WMI_RETRY_EVERY,
            |ns| (ns == "ROOT\\LibreHardwareMonitor").then_some("lhm"),
            |_| Ok(cpu_sensor(55.0)),
        );
        assert_eq!(resumed, Some((Source::LibreHardwareMonitor, 55.0)));
    }
}
