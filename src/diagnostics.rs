//! One-click Markdown diagnostics report builder shared by native Settings
//! (About tab -> Copy diagnostics) and unit tests.
//!
//! Strictly excludes sensitive configuration fields such as ``api_token``,
//! ``alerts.webhook_url``, or ``alerts.webhook_authorization``.

use std::fmt::Write;

use crate::alerts::Incident;
use crate::sampler::Footprint;
use crate::server::probes::ProbeResult;
use crate::snapshot::Snapshot;

/// Formats a concise, privacy-safe Markdown summary of the machine's current
/// health, Vigil footprint, cached service checks, recent alert incidents, and
/// top processes.
pub fn build_markdown(
    snapshot: &Snapshot,
    footprint: &Footprint,
    probes: &[ProbeResult],
    incidents: &[Incident],
    version: &str,
) -> String {
    let mut out = String::with_capacity(2048);

    let _ = writeln!(out, "# Vigil Diagnostics Report (v{version})");
    let _ = writeln!(out);
    let _ = writeln!(out, "## System");
    let _ = writeln!(
        out,
        "- **OS:** {} (kernel {})",
        or_dash(&snapshot.platform.distro),
        or_dash(&snapshot.platform.kernel)
    );
    let _ = writeln!(out, "- **Uptime:** {}", or_dash(&snapshot.uptime));
    let _ = writeln!(
        out,
        "- **Vigil footprint:** {:.1} MiB RSS · {:.2}% CPU · {:.1} ms avg tick",
        footprint.rss_mib, footprint.cpu_percent, footprint.avg_tick_ms
    );

    let _ = writeln!(out);
    let _ = writeln!(out, "## Hardware");
    let cpu_temp = if snapshot.cpu.temp.is_finite() && snapshot.cpu.temp > 0.0 {
        match snapshot.cpu.temp_source.as_deref() {
            Some(src) if !src.is_empty() => format!(" · {:.0} °C ({src})", snapshot.cpu.temp),
            _ => format!(" · {:.0} °C", snapshot.cpu.temp),
        }
    } else {
        String::new()
    };
    let cpu_freq = if snapshot.cpu.freq.is_finite() && snapshot.cpu.freq > 0.0 {
        format!(" · {:.2} GHz", snapshot.cpu.freq / 1000.0)
    } else {
        String::new()
    };
    let core_label = match snapshot.cpu.physical_cores {
        Some(phys) if phys > 0 && phys < snapshot.cpu.cores => {
            format!("{phys}C / {}T", snapshot.cpu.cores)
        }
        _ => format!("{} cores", snapshot.cpu.cores),
    };
    let _ = writeln!(
        out,
        "- **CPU:** {} ({core_label}) — {:.1}%{cpu_freq}{cpu_temp}",
        or_dash(&snapshot.cpu.name),
        snapshot.cpu.usage
    );
    let format_gpu_extras = |gpu: &crate::snapshot::Gpu| -> String {
        let mut extra = String::new();
        if gpu.temp.is_finite() && gpu.temp > 0.0 {
            let _ = write!(extra, " · {:.0} °C", gpu.temp);
        }
        if let Some(w) = gpu.power_watts.filter(|w| w.is_finite() && *w > 0.0) {
            let _ = write!(extra, " · {w:.0} W");
        }
        if let Some(rpm) = gpu.fan_rpm.filter(|&r| r > 0) {
            let _ = write!(extra, " · {rpm} RPM");
        }
        extra
    };
    if !snapshot.gpus.is_empty() {
        for (i, gpu) in snapshot.gpus.iter().enumerate() {
            let extra = format_gpu_extras(gpu);
            let _ = writeln!(
                out,
                "- **GPU {}:** {} — {:.1}% · {:.1} / {:.1} GiB{extra}",
                i + 1,
                or_dash(&gpu.name),
                gpu.usage,
                gpu.mem.used,
                gpu.mem.total
            );
        }
    } else if let Some(gpu) = &snapshot.gpu {
        let extra = format_gpu_extras(gpu);
        let _ = writeln!(
            out,
            "- **GPU:** {} — {:.1}% · {:.1} / {:.1} GiB{extra}",
            or_dash(&gpu.name),
            gpu.usage,
            gpu.mem.used,
            gpu.mem.total
        );
    }
    let swap = if snapshot.mem.swap_total.is_finite() && snapshot.mem.swap_total > 0.0 {
        format!(
            " (swap {:.1} / {:.1} GiB)",
            snapshot.mem.swap_used, snapshot.mem.swap_total
        )
    } else {
        String::new()
    };
    let mut mem_meta = String::new();
    if !snapshot.mem.kind.is_empty() {
        let _ = write!(mem_meta, " · {}", snapshot.mem.kind);
        if let Some(mts) = snapshot.mem.speed_mts.filter(|&s| s > 0) {
            let _ = write!(mem_meta, "-{mts}");
        }
    }
    if let (Some(used_s), Some(total_s)) = (snapshot.mem.slots_used, snapshot.mem.slots_total)
        && total_s > 0
    {
        let _ = write!(mem_meta, " · {used_s}/{total_s} slots");
    }
    let _ = writeln!(
        out,
        "- **Memory:** {:.1}% ({:.1} / {:.1} GiB){mem_meta}{swap}",
        snapshot.mem.percent, snapshot.mem.used, snapshot.mem.total
    );
    if let Some(bat) = &snapshot.battery {
        let ac = if bat.ac_plugged { "AC" } else { "Battery" };
        let _ = writeln!(
            out,
            "- **Battery:** {:.0}% ({}, {ac})",
            bat.percent, bat.state
        );
    }
    let _ = writeln!(
        out,
        "- **Network:** ↓ {} · ↑ {}",
        format_rate(snapshot.network.rx_bytes_per_sec),
        format_rate(snapshot.network.tx_bytes_per_sec)
    );
    let mut dio_extra = String::new();
    if let Some(busy) = snapshot
        .disk_io
        .busy_percent
        .filter(|b| b.is_finite() && *b >= 1.0)
    {
        let _ = write!(dio_extra, " · {busy:.0}% busy");
    }
    if let Some(ms) = snapshot
        .disk_io
        .avg_await_ms
        .filter(|m| m.is_finite() && *m > 0.0)
    {
        let _ = write!(dio_extra, " · {ms:.1} ms await");
    }
    let _ = writeln!(
        out,
        "- **Disk I/O:** R {} · W {}{dio_extra}",
        format_rate(snapshot.disk_io.read_bytes_per_sec),
        format_rate(snapshot.disk_io.write_bytes_per_sec)
    );

    let mut real_disks = Vec::new();
    for disk in &snapshot.disks {
        if !disk.total.is_finite() || disk.total <= 0.0 || disk.device.starts_with("/dev/loop") {
            continue;
        }
        if !disk.device.is_empty()
            && real_disks
                .iter()
                .any(|d: &&crate::snapshot::DiskInfo| d.device == disk.device)
        {
            continue;
        }
        real_disks.push(disk);
    }
    if !real_disks.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "## Storage");
        for disk in real_disks {
            let temp = disk
                .temp
                .filter(|t| t.is_finite() && *t > 0.0)
                .map(|t| format!(" · {t:.0} °C"))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "- **{}** ({}) — {:.1}% ({:.1} / {:.1} GiB){temp}",
                disk.mountpoint, disk.device, disk.percent, disk.used, disk.total
            );
        }
    }

    if !probes.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "## Service Checks");
        for p in probes {
            let status = if p.ok {
                format!("OK ({} ms)", p.latency_ms)
            } else {
                let reason = format_offline_probe_reason(p);
                format!("DOWN ({reason})")
            };
            let tls = p
                .tls_expiry_days
                .map(|d| format!(" · TLS {d}d"))
                .unwrap_or_default();
            let uptime = p
                .uptime_percent
                .map(|u| format!(" · {u:.1}% uptime"))
                .unwrap_or_default();
            let _ = writeln!(out, "- **{}** — {status}{tls}{uptime}", p.name);
        }
    }

    if !incidents.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "## Recent Incidents");
        for ev in incidents.iter().take(10) {
            let state = if ev.active { "ACTIVE" } else { "RESOLVED" };
            let _ = writeln!(out, "- [{state}] {}", ev.message);
        }
    }

    let cores = f64::from(snapshot.cpu.cores.max(1));
    if !snapshot.processes_by_cpu.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "## Top Processes (CPU)");
        for p in snapshot.processes_by_cpu.iter().take(5) {
            let _ = writeln!(
                out,
                "- **{}** — {:.1}% CPU · {:.0} MiB",
                p.name,
                p.cpu / cores,
                p.mem
            );
        }
    } else if !snapshot.processes.is_empty() {
        let mut by_cpu: Vec<_> = snapshot.processes.iter().collect();
        by_cpu.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
        let _ = writeln!(out);
        let _ = writeln!(out, "## Top Processes (CPU)");
        for p in by_cpu.into_iter().take(5) {
            let _ = writeln!(
                out,
                "- **{}** — {:.1}% CPU · {:.0} MiB",
                p.name,
                p.cpu / cores,
                p.mem
            );
        }
    }

    out
}

fn format_offline_probe_reason(p: &ProbeResult) -> String {
    let expected = p.expected_status.as_deref().filter(|s| !s.is_empty());
    let err = p.error.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let is_mismatch_marker = match (expected, err) {
        (Some(exp), Some(e)) => e.strip_prefix("expected ").is_some_and(|rest| rest == exp),
        _ => false,
    };
    if let Some(e) = err
        && !is_mismatch_marker
    {
        return e.to_string();
    }
    match (p.status_code, expected) {
        (Some(code), Some(exp)) => format!("HTTP {code}, expected {exp}"),
        (Some(code), None) => format!("HTTP {code}"),
        (None, _) => err.unwrap_or("unreachable").to_string(),
    }
}

fn or_dash(s: &str) -> &str {
    let trimmed = s.trim();
    if trimmed.is_empty() { "–" } else { trimmed }
}

fn format_rate(bytes_per_sec: u64) -> String {
    let v = bytes_per_sec as f64;
    if v < 1024.0 {
        format!("{bytes_per_sec} B/s")
    } else if v < 1024.0 * 1024.0 {
        format!("{:.1} KiB/s", v / 1024.0)
    } else if v < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MiB/s", v / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GiB/s", v / (1024.0 * 1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::build_markdown;
    use crate::alerts::{AlertSeverity, Incident};
    use crate::sampler::Footprint;
    use crate::server::probes::ProbeResult;
    use crate::snapshot::{Cpu, Mem, PlatformInfo, Snapshot};

    #[test]
    fn builds_structured_markdown_diagnostics_report() {
        let snap = Snapshot {
            platform: PlatformInfo {
                distro: "Windows 11 Pro".into(),
                kernel: "10.0.26200".into(),
                ..Default::default()
            },
            uptime: "2d 4h".into(),
            cpu: Cpu {
                name: "Ryzen 7".into(),
                cores: 16,
                usage: 12.3,
                temp: 48.0,
                freq: 4200.0,
                ..Default::default()
            },
            mem: Mem {
                used: 14.0,
                total: 32.0,
                free: 18.0,
                percent: 43.8,
                ..Default::default()
            },
            ..Default::default()
        };
        let probes = vec![
            ProbeResult {
                name: "Main API".into(),
                url: "https://api.example".into(),
                ok: true,
                status_code: Some(200),
                latency_ms: 34,
                error: None,
                expected_status: None,
                tls_expiry_days: Some(45),
                uptime_percent: Some(100.0),
                history_ms: vec![Some(34)],
            },
            ProbeResult {
                name: "Auth".into(),
                url: "https://auth.example".into(),
                ok: false,
                status_code: Some(302),
                latency_ms: 52,
                error: Some("expected 200".into()),
                expected_status: Some("200".into()),
                tls_expiry_days: None,
                uptime_percent: Some(50.0),
                history_ms: vec![Some(40), None],
            },
            ProbeResult {
                name: "RedirectLoop".into(),
                url: "https://loop.example".into(),
                ok: false,
                status_code: Some(302),
                latency_ms: 90,
                error: Some("too many redirects".into()),
                expected_status: Some("302".into()),
                tls_expiry_days: None,
                uptime_percent: Some(0.0),
                history_ms: vec![None],
            },
            ProbeResult {
                name: "TimeoutWithExpect".into(),
                url: "https://slow.example".into(),
                ok: false,
                status_code: None,
                latency_ms: 5000,
                error: Some("operation timed out".into()),
                expected_status: Some("200".into()),
                tls_expiry_days: None,
                uptime_percent: Some(0.0),
                history_ms: vec![None],
            },
        ];
        let incidents = vec![Incident {
            id: 1,
            metric: "cpu".into(),
            target: String::new(),
            severity: AlertSeverity::Warning,
            active: false,
            started_ms: 1000,
            resolved_ms: Some(2000),
            peak: 85.0,
            threshold: 80.0,
            unit: "%".into(),
            message: "CPU usage reached 85%".into(),
            top_processes: Vec::new(),
        }];
        let fp = Footprint {
            last_tick_ms: 1.5,
            avg_tick_ms: 1.6,
            rss_mib: 18.2,
            cpu_percent: 0.21,
        };
        let report = build_markdown(&snap, &fp, &probes, &incidents, "1.2.0");
        assert!(report.contains("# Vigil Diagnostics Report (v1.2.0)"));
        assert!(report.contains("Windows 11 Pro"));
        assert!(report.contains("18.2 MiB RSS"));
        assert!(report.contains("Main API"));
        assert!(report.contains("TLS 45d"));
        assert!(report.contains("**Auth** — DOWN (HTTP 302, expected 200)"));
        assert!(report.contains("**RedirectLoop** — DOWN (too many redirects)"));
        assert!(report.contains("**TimeoutWithExpect** — DOWN (operation timed out)"));
        assert!(report.contains("[RESOLVED] CPU usage reached 85%"));
    }
}
