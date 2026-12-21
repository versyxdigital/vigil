#[cfg(target_os = "linux")]
use std::{fs, path::Path};

use sysinfo::System;

use crate::snapshot::Cpu;

#[cfg(any(unix, windows, test))]
use super::round1;
use super::{round2, without_marks};

/// Temperature sensors. On Unix this is sysinfo's ``Components`` (its
/// ``component`` feature is enabled for Unix targets only). On Windows it
/// is a background reader over monitoring apps and the ACPI thermal zone
/// (see ``temp_windows.rs``).
pub struct Sensors {
    #[cfg(unix)]
    components: Option<sysinfo::Components>,
    #[cfg(windows)]
    windows: super::temp_windows::CpuTemp,
}

impl Sensors {
    pub fn new() -> Self {
        Self {
            #[cfg(unix)]
            components: sysinfo::Components::new_with_refreshed_list().ok(),
            #[cfg(windows)]
            windows: super::temp_windows::CpuTemp::start(),
        }
    }

    pub fn refresh(&mut self) {
        #[cfg(unix)]
        if let Some(c) = self.components.as_mut() {
            c.refresh(false);
        }
    }
}

/// Accepted CPU temperature range in °C on Unix (matching Windows and
/// Linux GPU sensors). Filters out disabled or broken sensors that read
/// 0 °C or bogus values like 254 °C.
#[cfg(any(unix, test))]
const PLAUSIBLE_C: std::ops::RangeInclusive<f64> = 5.0..=125.0;

/// What a CPU sensor's label contains (any of them, ignoring case). Not a
/// ranking: the first sensor in sysinfo's order whose label matches any
/// of them is the one read.
#[cfg(any(unix, test))]
const CPU_TEMP_LABEL_PRIORITY: &[&str] = &["package", "tctl", "tdie", "cpu"];
#[cfg(target_os = "linux")]
const CPU_TEMP_THERMAL_TYPES: &[&str] =
    &["x86_pkg_temp", "cpu-thermal", "cpu_thermal", "soc_thermal"];

#[cfg(target_os = "linux")]
fn read_cpu_temp(components: &Sensors) -> (f64, Option<&'static str>) {
    if let Some(t) = read_via_components(components) {
        return (t, Some("hwmon"));
    }
    match read_via_thermal_zones() {
        Some(t) => (t, Some("thermal_zone")),
        None => (0.0, None),
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn read_cpu_temp(components: &Sensors) -> (f64, Option<&'static str>) {
    match read_via_components(components) {
        Some(t) => (t, Some("sensor")),
        None => (0.0, None),
    }
}

/// Windows has no driver-free API for the CPU's own sensor; the reader
/// takes it from HWiNFO, MSI Afterburner or LibreHardwareMonitor when one
/// is running, else from a live ACPI thermal zone, else reports ``0``.
#[cfg(windows)]
fn read_cpu_temp(sensors: &Sensors) -> (f64, Option<&'static str>) {
    match sensors.windows.read() {
        Some(t) => (round1(t), sensors.windows.source_name()),
        None => (0.0, None),
    }
}

#[cfg(not(any(unix, windows)))]
fn read_cpu_temp(_sensors: &Sensors) -> (f64, Option<&'static str>) {
    (0.0, None)
}

#[cfg(any(unix, test))]
fn pick_component_temp<'a>(
    readings: impl IntoIterator<Item = (&'a str, Option<f32>)>,
) -> Option<f64> {
    // Prefer the first plausible sensor whose label names the CPU (see
    // ``CPU_TEMP_LABEL_PRIORITY``: case-insensitive substrings, taken in
    // sysinfo's order rather than by rank); fall back to the first
    // plausible reading anything in the list exposes.
    let mut labelled: Option<f64> = None;
    let mut any_plausible: Option<f64> = None;

    for (raw_label, reading) in readings {
        let Some(temp) = reading
            .map(f64::from)
            .filter(|t| t.is_finite() && PLAUSIBLE_C.contains(t))
        else {
            continue;
        };
        if any_plausible.is_none() {
            any_plausible = Some(temp);
        }
        let label = raw_label.to_ascii_lowercase();
        if CPU_TEMP_LABEL_PRIORITY
            .iter()
            .any(|needle| label.contains(needle))
        {
            labelled = Some(temp);
            break;
        }
    }

    labelled.or(any_plausible).map(round1)
}

#[cfg(unix)]
fn read_via_components(components: &Sensors) -> Option<f64> {
    let list = components.components.as_ref()?;
    pick_component_temp(list.iter().map(|c| (c.label(), c.temperature())))
}

#[cfg(any(target_os = "linux", test))]
fn parse_thermal_zone_temp(raw: &str) -> Option<f64> {
    let milli = raw.trim().parse::<i64>().ok()?;
    let celsius = milli as f64 / 1000.0;
    PLAUSIBLE_C.contains(&celsius).then(|| round1(celsius))
}

#[cfg(target_os = "linux")]
fn read_via_thermal_zones() -> Option<f64> {
    let base = Path::new("/sys/class/thermal");
    let entries = fs::read_dir(base).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("thermal_zone") {
            continue;
        }
        let dir = entry.path();
        let Ok(zone_type) = fs::read_to_string(dir.join("type")) else {
            continue;
        };
        let zone_type = zone_type.trim();
        if !CPU_TEMP_THERMAL_TYPES.contains(&zone_type) {
            continue;
        }
        let Ok(raw) = fs::read_to_string(dir.join("temp")) else {
            continue;
        };
        if let Some(temp) = parse_thermal_zone_temp(&raw) {
            return Some(temp);
        }
    }
    None
}

/// Read the system load average with full kernel precision. sysinfo's
/// ``System::load_average`` parses ``/proc/loadavg`` which truncates to
/// two decimals; ``getloadavg(3)`` consults the same fixed-point counters
/// that ``psutil.getloadavg`` does, so we match its byte representation.
#[cfg(unix)]
fn read_load_avg() -> Option<[f64; 3]> {
    let mut buf = [0.0_f64; 3];
    let want = buf.len() as libc::c_int;

    // SAFETY: buf is a valid mutable pointer with 3 f64 slots.
    // libc::getloadavg writes at most 3 f64s.
    let n = unsafe { libc::getloadavg(buf.as_mut_ptr(), want) };

    if n == want { Some(buf) } else { None }
}

/// Windows has no load average. sysinfo emulates one from a PDH
/// processor-queue counter on a background thread; it isn't comparable
/// to the Unix value, so ``load`` stays ``null`` like psutil's.
#[cfg(not(unix))]
fn read_load_avg() -> Option<[f64; 3]> {
    None
}

/// The processor's model as people say it, from the brand string it
/// reports: without the trademark signs, the generation, the word
/// "processor", the core count, the graphics it comes with and the
/// clock speed (which ``freq`` has, as it is now).
/// "11th Gen Intel(R) Core(TM) i7-11700 @ 2.50GHz" is "Intel Core
/// i7-11700", and "AMD Ryzen 7 5800X 8-Core Processor" is "AMD Ryzen 7
/// 5800X".
pub fn model(sys: &System) -> String {
    sys.cpus()
        .first()
        .map_or_else(String::new, |c| tidy(c.brand()))
}

fn tidy(brand: &str) -> String {
    let brand = without_marks(brand);
    let brand = brand.split(" @ ").next().unwrap_or_default();
    let brand = brand.split(" with ").next().unwrap_or_default();
    let words: Vec<&str> = brand.split_whitespace().collect();
    let ordinal = |word: &str| {
        ["st", "nd", "rd", "th"].iter().any(|end| {
            word.strip_suffix(end)
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
    };
    let mut kept: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let word = words[i];
        if ordinal(word) && words.get(i + 1) == Some(&"Gen") {
            i += 2;
            continue;
        }
        let dropped = ["cpu", "processor", "apu"].contains(&word.to_lowercase().as_str())
            || word.to_lowercase().ends_with("-core");
        if !dropped {
            kept.push(word);
        }
        i += 1;
    }
    kept.join(" ")
}

pub fn collect(
    sys: &System,
    sensors: &Sensors,
    cores: u32,
    physical_cores: Option<u32>,
    name: &str,
) -> Cpu {
    let usage = if sys.cpus().is_empty() {
        0.0
    } else {
        round2(sys.global_cpu_usage() as f64)
    };

    let freqs: Vec<f64> = sys
        .cpus()
        .iter()
        .map(|c| c.frequency() as f64)
        .filter(|f| *f > 0.0)
        .collect();
    let freq = if freqs.is_empty() {
        0.0
    } else {
        round2(freqs.iter().sum::<f64>() / freqs.len() as f64)
    };

    let load = read_load_avg();
    let per_core = per_core_usage(sys.cpus().iter().map(|c| c.usage()));
    let (temp, temp_source) = read_cpu_temp(sensors);

    Cpu {
        name: name.to_string(),
        usage,
        temp,
        freq,
        cores,
        physical_cores,
        temp_source: (temp > 0.0)
            .then_some(temp_source)
            .flatten()
            .map(str::to_string),
        load,
        per_core,
    }
}

fn per_core_usage(values: impl IntoIterator<Item = f32>) -> Vec<f32> {
    values
        .into_iter()
        .map(|u| {
            if u.is_finite() {
                (u.clamp(0.0, 100.0) * 10.0).round() / 10.0
            } else {
                0.0
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{parse_thermal_zone_temp, per_core_usage, pick_component_temp, tidy};

    #[test]
    fn unix_component_sensors_skip_implausible_readings() {
        // Broken 0 °C and 254 °C CPU sensors are passed over for a real one.
        let readings = [
            ("NVMe Composite", Some(38.0)),
            ("CPU Package", Some(0.0)),
            ("k10temp Tctl", Some(254.0)),
            ("coretemp Package id 0", Some(54.26)),
        ];
        assert_eq!(pick_component_temp(readings), Some(54.3));

        // When no CPU-labelled sensor is plausible, falls back to another
        // plausible component rather than an implausible one.
        let fallback = [
            ("ACPI", Some(-273.15)),
            ("CPU", Some(f32::NAN)),
            ("NVMe", Some(41.0)),
        ];
        assert_eq!(pick_component_temp(fallback), Some(41.0));

        // All implausible -> None (letting Linux fall back to thermal zones).
        assert_eq!(
            pick_component_temp([("CPU", Some(0.0)), ("Board", Some(200.0))]),
            None
        );
    }

    #[test]
    fn thermal_zone_parser_checks_plausibility() {
        assert_eq!(parse_thermal_zone_temp("54250\n"), Some(54.3));
        assert_eq!(parse_thermal_zone_temp("0\n"), None);
        assert_eq!(parse_thermal_zone_temp("-273000"), None);
        assert_eq!(parse_thermal_zone_temp("255000"), None);
        assert_eq!(parse_thermal_zone_temp("not-a-number"), None);
    }

    #[test]
    fn brand_strings_are_tidied_into_models() {
        for (brand, model) in [
            (
                "11th Gen Intel(R) Core(TM) i7-11700 @ 2.50GHz",
                "Intel Core i7-11700",
            ),
            (
                "Intel(R) Core(TM) i5-8250U CPU @ 1.60GHz",
                "Intel Core i5-8250U",
            ),
            ("Intel(R) Core(TM) Ultra 7 155H", "Intel Core Ultra 7 155H"),
            (
                "Intel(R) Xeon(R) Platinum 8370C CPU @ 2.80GHz",
                "Intel Xeon Platinum 8370C",
            ),
            ("AMD Ryzen 7 5800X 8-Core Processor", "AMD Ryzen 7 5800X"),
            (
                "AMD Ryzen 5 5600G with Radeon Graphics",
                "AMD Ryzen 5 5600G",
            ),
            ("AMD FX(tm)-8350 Eight-Core Processor", "AMD FX-8350"),
            ("AMD EPYC 7763 64-Core Processor", "AMD EPYC 7763"),
            ("Apple M2 Pro", "Apple M2 Pro"),
            ("", ""),
        ] {
            assert_eq!(tidy(brand), model, "{brand}");
        }
    }

    #[test]
    fn per_core_usage_rounds_and_sanitises_non_finite_values() {
        assert_eq!(
            per_core_usage([0.0, 12.34, 99.96, 120.0, -5.0, f32::NAN, f32::INFINITY]),
            vec![0.0, 12.3, 100.0, 100.0, 0.0, 0.0, 0.0]
        );
    }
}
