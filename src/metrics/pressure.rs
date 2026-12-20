//! Linux Pressure Stall Information (PSI) from ``/proc/pressure/{cpu,memory,io}``.
//!
//! Reads the 10-second moving averages (``avg10``) that measure how much time
//! tasks spent stalled waiting for CPU, memory, or I/O. Called on the slow
//! cadence (every 5 ticks) on Linux; returns ``None`` on other platforms or
//! kernels without ``CONFIG_PSI``.

use crate::snapshot::Pressure;

/// Read current PSI ``avg10`` stalls, or ``None`` if unavailable on this host.
#[cfg(target_os = "linux")]
pub fn collect() -> Option<Pressure> {
    let cpu = std::fs::read_to_string("/proc/pressure/cpu").ok();
    let mem = std::fs::read_to_string("/proc/pressure/memory").ok();
    let io = std::fs::read_to_string("/proc/pressure/io").ok();
    parse_all(cpu.as_deref(), mem.as_deref(), io.as_deref())
}

#[cfg(not(target_os = "linux"))]
pub fn collect() -> Option<Pressure> {
    None
}

/// Parses one PSI file (``some avg10=...`` and optional ``full avg10=...``).
#[cfg(any(target_os = "linux", test))]
fn parse_file(raw: &str) -> Option<(f64, f64)> {
    let mut some: Option<f64> = None;
    let mut full: Option<f64> = None;

    for line in raw.lines() {
        let mut words = line.split_whitespace();
        let Some(kind) = words.next() else {
            continue;
        };
        let avg10 = words.find_map(|token| {
            token
                .strip_prefix("avg10=")
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite())
                .map(|v| super::round2(v.clamp(0.0, 100.0)))
        });
        match (kind, avg10) {
            ("some", Some(v)) => some = Some(v),
            ("full", Some(v)) => full = Some(v),
            _ => {}
        }
    }

    some.map(|s| (s, full.unwrap_or(0.0)))
}

#[cfg(any(target_os = "linux", test))]
fn parse_all(cpu: Option<&str>, mem: Option<&str>, io: Option<&str>) -> Option<Pressure> {
    let cpu_parsed = cpu.and_then(parse_file);
    let mem_parsed = mem.and_then(parse_file);
    let io_parsed = io.and_then(parse_file);
    if cpu_parsed.is_none() && mem_parsed.is_none() && io_parsed.is_none() {
        return None;
    }
    Some(Pressure {
        cpu_some_avg10: cpu_parsed.map_or(0.0, |(some, _)| some),
        mem_some_avg10: mem_parsed.map_or(0.0, |(some, _)| some),
        mem_full_avg10: mem_parsed.map_or(0.0, |(_, full)| full),
        io_some_avg10: io_parsed.map_or(0.0, |(some, _)| some),
        io_full_avg10: io_parsed.map_or(0.0, |(_, full)| full),
    })
}

#[cfg(test)]
mod tests {
    use super::{parse_all, parse_file};
    use crate::snapshot::Pressure;

    #[test]
    fn parses_proc_pressure_files() {
        let cpu = "some avg10=1.42 avg60=0.90 avg300=0.45 total=123456\n";
        let mem = "\
some avg10=0.55 avg60=0.10 avg300=0.05 total=900
full avg10=0.12 avg60=0.03 avg300=0.01 total=200
";
        let io = "\
some avg10=3.80 avg60=1.20 avg300=0.60 total=5500
full avg10=1.05 avg60=0.40 avg300=0.20 total=1500
";
        assert_eq!(parse_file(cpu), Some((1.42, 0.0)));
        assert_eq!(parse_file(mem), Some((0.55, 0.12)));
        assert_eq!(
            parse_all(Some(cpu), Some(mem), Some(io)),
            Some(Pressure {
                cpu_some_avg10: 1.42,
                mem_some_avg10: 0.55,
                mem_full_avg10: 0.12,
                io_some_avg10: 3.8,
                io_full_avg10: 1.05,
            })
        );
    }

    #[test]
    fn returns_none_when_no_pressure_files_are_readable() {
        assert_eq!(parse_all(None, None, None), None);
        assert_eq!(parse_all(Some("garbage"), None, None), None);
    }
}
