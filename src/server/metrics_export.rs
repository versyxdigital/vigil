//! Lazily rendered Prometheus / OpenMetrics text exposition (``GET /metrics``).
//!
//! Runs strictly on demand when scraped from the sampler's lock-free
//! ``Arc<Snapshot>``, ``SamplerStats``, cached ``ProbeResult``s, and
//! ``AlertEngine`` summary — zero background CPU or memory work when unused.

use std::fmt::Write;

use crate::alerts::AlertLevel;
use crate::sampler::Footprint;
use crate::server::probes::ProbeResult;
use crate::snapshot::{DiskInfo, Gpu, Snapshot};

pub const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
const MIB: f64 = 1024.0 * 1024.0;

/// Renders Vigil's current telemetry in Prometheus exposition format 0.0.4.
pub fn render(
    snapshot: &Snapshot,
    footprint: &Footprint,
    probes: &[ProbeResult],
    alert_level: AlertLevel,
    active_alerts: usize,
    alerts_snoozed: bool,
) -> String {
    let mut out = String::with_capacity(4096);

    // CPU
    gauge(
        &mut out,
        "vigil_cpu_usage_percent",
        "Overall CPU utilisation percentage.",
        snapshot.cpu.usage,
    );
    if snapshot.cpu.temp.is_finite() && snapshot.cpu.temp > 0.0 {
        gauge(
            &mut out,
            "vigil_cpu_temp_celsius",
            "CPU package temperature in degrees Celsius.",
            snapshot.cpu.temp,
        );
    }
    if snapshot.cpu.freq.is_finite() && snapshot.cpu.freq > 0.0 {
        gauge(
            &mut out,
            "vigil_cpu_freq_mhz",
            "Current CPU frequency in MHz.",
            snapshot.cpu.freq,
        );
    }
    gauge(
        &mut out,
        "vigil_cpu_cores",
        "Number of logical CPU cores.",
        f64::from(snapshot.cpu.cores),
    );
    if let Some([m1, m5, m15]) = snapshot.cpu.load {
        let samples: Vec<(&str, f64)> = [("1m", m1), ("5m", m5), ("15m", m15)]
            .into_iter()
            .filter(|(_, v)| v.is_finite())
            .collect();
        if !samples.is_empty() {
            header(
                &mut out,
                "vigil_load_average",
                "gauge",
                "System load average over 1, 5, and 15 minutes.",
            );
            for (period, value) in samples {
                let _ = writeln!(out, "vigil_load_average{{period=\"{period}\"}} {value}");
            }
        }
    }

    // Memory & swap
    gauge(
        &mut out,
        "vigil_memory_usage_percent",
        "Physical memory utilisation percentage.",
        snapshot.mem.percent,
    );
    gauge_bytes(
        &mut out,
        "vigil_memory_used_bytes",
        "Used physical memory in bytes.",
        snapshot.mem.used * GIB,
    );
    gauge_bytes(
        &mut out,
        "vigil_memory_total_bytes",
        "Total physical memory in bytes.",
        snapshot.mem.total * GIB,
    );
    if snapshot.mem.swap_total.is_finite() && snapshot.mem.swap_total > 0.0 {
        gauge_bytes(
            &mut out,
            "vigil_swap_used_bytes",
            "Used swap or pagefile memory in bytes.",
            snapshot.mem.swap_used * GIB,
        );
        gauge_bytes(
            &mut out,
            "vigil_swap_total_bytes",
            "Total swap or pagefile memory in bytes.",
            snapshot.mem.swap_total * GIB,
        );
    }

    // Linux PSI
    if let Some(psi) = &snapshot.pressure {
        let samples: Vec<(&str, &str, f64)> = [
            ("cpu", "some", psi.cpu_some_avg10),
            ("memory", "some", psi.mem_some_avg10),
            ("memory", "full", psi.mem_full_avg10),
            ("io", "some", psi.io_some_avg10),
            ("io", "full", psi.io_full_avg10),
        ]
        .into_iter()
        .filter(|(_, _, v)| v.is_finite())
        .collect();
        if !samples.is_empty() {
            header(
                &mut out,
                "vigil_pressure_avg10",
                "gauge",
                "Linux Pressure Stall Information 10-second average percentage.",
            );
            for (resource, kind, value) in samples {
                let _ = writeln!(
                    out,
                    "vigil_pressure_avg10{{resource=\"{resource}\",kind=\"{kind}\"}} {value}"
                );
            }
        }
    }

    // GPUs (prefer full multi-GPU list when present, else primary GPU)
    let gpus: Vec<&Gpu> = if !snapshot.gpus.is_empty() {
        snapshot.gpus.iter().collect()
    } else {
        snapshot.gpu.iter().collect()
    };
    if !gpus.is_empty() {
        if gpus.iter().any(|g| g.usage.is_finite()) {
            header(
                &mut out,
                "vigil_gpu_usage_percent",
                "gauge",
                "GPU compute utilisation percentage.",
            );
            for (idx, gpu) in gpus.iter().enumerate() {
                if gpu.usage.is_finite() {
                    let name = escape_label(&gpu.name);
                    let _ = writeln!(
                        out,
                        "vigil_gpu_usage_percent{{gpu=\"{idx}\",name=\"{name}\"}} {}",
                        gpu.usage
                    );
                }
            }
        }
        if gpus.iter().any(|g| g.temp.is_finite() && g.temp > 0.0) {
            header(
                &mut out,
                "vigil_gpu_temp_celsius",
                "gauge",
                "GPU temperature in degrees Celsius.",
            );
            for (idx, gpu) in gpus.iter().enumerate() {
                if gpu.temp.is_finite() && gpu.temp > 0.0 {
                    let name = escape_label(&gpu.name);
                    let _ = writeln!(
                        out,
                        "vigil_gpu_temp_celsius{{gpu=\"{idx}\",name=\"{name}\"}} {}",
                        gpu.temp
                    );
                }
            }
        }
        if gpus.iter().any(|g| (g.mem.used * GIB).is_finite()) {
            header(
                &mut out,
                "vigil_gpu_memory_used_bytes",
                "gauge",
                "Used GPU memory in bytes.",
            );
            for (idx, gpu) in gpus.iter().enumerate() {
                let bytes = gpu.mem.used * GIB;
                if bytes.is_finite() {
                    let name = escape_label(&gpu.name);
                    let _ = writeln!(
                        out,
                        "vigil_gpu_memory_used_bytes{{gpu=\"{idx}\",name=\"{name}\"}} {bytes:.0}"
                    );
                }
            }
        }
        if gpus.iter().any(|g| (g.mem.total * GIB).is_finite()) {
            header(
                &mut out,
                "vigil_gpu_memory_total_bytes",
                "gauge",
                "Total GPU memory in bytes.",
            );
            for (idx, gpu) in gpus.iter().enumerate() {
                let bytes = gpu.mem.total * GIB;
                if bytes.is_finite() {
                    let name = escape_label(&gpu.name);
                    let _ = writeln!(
                        out,
                        "vigil_gpu_memory_total_bytes{{gpu=\"{idx}\",name=\"{name}\"}} {bytes:.0}"
                    );
                }
            }
        }
        if gpus
            .iter()
            .any(|g| g.power_watts.is_some_and(|w| w.is_finite() && w > 0.0))
        {
            header(
                &mut out,
                "vigil_gpu_power_watts",
                "gauge",
                "GPU board power draw in watts.",
            );
            for (idx, gpu) in gpus.iter().enumerate() {
                if let Some(w) = gpu.power_watts.filter(|w| w.is_finite() && *w > 0.0) {
                    let name = escape_label(&gpu.name);
                    let _ = writeln!(
                        out,
                        "vigil_gpu_power_watts{{gpu=\"{idx}\",name=\"{name}\"}} {w}"
                    );
                }
            }
        }
        if gpus.iter().any(|g| g.fan_rpm.is_some_and(|r| r > 0)) {
            header(
                &mut out,
                "vigil_gpu_fan_rpm",
                "gauge",
                "GPU cooling fan speed in revolutions per minute.",
            );
            for (idx, gpu) in gpus.iter().enumerate() {
                if let Some(rpm) = gpu.fan_rpm.filter(|&r| r > 0) {
                    let name = escape_label(&gpu.name);
                    let _ = writeln!(
                        out,
                        "vigil_gpu_fan_rpm{{gpu=\"{idx}\",name=\"{name}\"}} {rpm}"
                    );
                }
            }
        }
    }

    // Disks
    let real_disks = exportable_disks(&snapshot.disks);
    if !real_disks.is_empty() {
        if real_disks.iter().any(|d| d.percent.is_finite()) {
            header(
                &mut out,
                "vigil_disk_usage_percent",
                "gauge",
                "Filesystem capacity utilisation percentage.",
            );
            for d in &real_disks {
                if d.percent.is_finite() {
                    let mount = escape_label(&d.mountpoint);
                    let device = escape_label(&d.device);
                    let _ = writeln!(
                        out,
                        "vigil_disk_usage_percent{{mount=\"{mount}\",device=\"{device}\"}} {}",
                        d.percent
                    );
                }
            }
        }
        if real_disks.iter().any(|d| (d.used * GIB).is_finite()) {
            header(
                &mut out,
                "vigil_disk_used_bytes",
                "gauge",
                "Used filesystem space in bytes.",
            );
            for d in &real_disks {
                let bytes = d.used * GIB;
                if bytes.is_finite() {
                    let mount = escape_label(&d.mountpoint);
                    let device = escape_label(&d.device);
                    let _ = writeln!(
                        out,
                        "vigil_disk_used_bytes{{mount=\"{mount}\",device=\"{device}\"}} {bytes:.0}"
                    );
                }
            }
        }
        if real_disks.iter().any(|d| (d.total * GIB).is_finite()) {
            header(
                &mut out,
                "vigil_disk_total_bytes",
                "gauge",
                "Total filesystem capacity in bytes.",
            );
            for d in &real_disks {
                let bytes = d.total * GIB;
                if bytes.is_finite() {
                    let mount = escape_label(&d.mountpoint);
                    let device = escape_label(&d.device);
                    let _ = writeln!(
                        out,
                        "vigil_disk_total_bytes{{mount=\"{mount}\",device=\"{device}\"}} {bytes:.0}"
                    );
                }
            }
        }
        if real_disks
            .iter()
            .any(|d| d.temp.is_some_and(|t| t.is_finite() && t > 0.0))
        {
            header(
                &mut out,
                "vigil_disk_temp_celsius",
                "gauge",
                "Storage drive temperature in degrees Celsius.",
            );
            for d in &real_disks {
                if let Some(t) = d.temp.filter(|t| t.is_finite() && *t > 0.0) {
                    let mount = escape_label(&d.mountpoint);
                    let device = escape_label(&d.device);
                    let _ = writeln!(
                        out,
                        "vigil_disk_temp_celsius{{mount=\"{mount}\",device=\"{device}\"}} {t}"
                    );
                }
            }
        }
        if real_disks.iter().any(|d| d.io.is_some()) {
            header(
                &mut out,
                "vigil_disk_mount_read_bytes_per_sec",
                "gauge",
                "Per-mount disk read throughput in bytes per second.",
            );
            for d in &real_disks {
                if let Some(io) = &d.io {
                    let mount = escape_label(&d.mountpoint);
                    let device = escape_label(&d.device);
                    let _ = writeln!(
                        out,
                        "vigil_disk_mount_read_bytes_per_sec{{mount=\"{mount}\",device=\"{device}\"}} {}",
                        io.read_bytes_per_sec
                    );
                }
            }
            header(
                &mut out,
                "vigil_disk_mount_write_bytes_per_sec",
                "gauge",
                "Per-mount disk write throughput in bytes per second.",
            );
            for d in &real_disks {
                if let Some(io) = &d.io {
                    let mount = escape_label(&d.mountpoint);
                    let device = escape_label(&d.device);
                    let _ = writeln!(
                        out,
                        "vigil_disk_mount_write_bytes_per_sec{{mount=\"{mount}\",device=\"{device}\"}} {}",
                        io.write_bytes_per_sec
                    );
                }
            }
        }
    }
    gauge(
        &mut out,
        "vigil_disk_read_bytes_per_sec",
        "Aggregate disk read throughput in bytes per second.",
        snapshot.disk_io.read_bytes_per_sec as f64,
    );
    gauge(
        &mut out,
        "vigil_disk_write_bytes_per_sec",
        "Aggregate disk write throughput in bytes per second.",
        snapshot.disk_io.write_bytes_per_sec as f64,
    );
    gauge(
        &mut out,
        "vigil_disk_read_iops",
        "Aggregate disk read operations per second.",
        snapshot.disk_io.read_iops as f64,
    );
    gauge(
        &mut out,
        "vigil_disk_write_iops",
        "Aggregate disk write operations per second.",
        snapshot.disk_io.write_iops as f64,
    );
    if let Some(busy) = snapshot.disk_io.busy_percent {
        gauge(
            &mut out,
            "vigil_disk_busy_percent",
            "Peak physical disk active-time saturation percentage.",
            busy,
        );
    }
    if let Some(await_ms) = snapshot
        .disk_io
        .avg_await_ms
        .filter(|ms| ms.is_finite() && *ms >= 0.0)
    {
        gauge(
            &mut out,
            "vigil_disk_avg_await_seconds",
            "Average disk I/O request wait and service time in seconds.",
            await_ms / 1000.0,
        );
    }
    if let Some(qd) = snapshot.disk_io.queue_depth {
        gauge(
            &mut out,
            "vigil_disk_queue_depth",
            "Aggregate in-flight disk I/O queue depth.",
            f64::from(qd),
        );
    }

    // Network
    gauge(
        &mut out,
        "vigil_network_rx_bytes_per_sec",
        "Aggregate network receive rate in bytes per second.",
        snapshot.network.rx_bytes_per_sec as f64,
    );
    gauge(
        &mut out,
        "vigil_network_tx_bytes_per_sec",
        "Aggregate network transmit rate in bytes per second.",
        snapshot.network.tx_bytes_per_sec as f64,
    );
    let mut unique_ifaces = Vec::new();
    for iface in &snapshot.network_interfaces {
        if !unique_ifaces
            .iter()
            .any(|seen: &&crate::snapshot::NetInterface| seen.name == iface.name)
        {
            unique_ifaces.push(iface);
        }
    }
    if !unique_ifaces.is_empty() {
        header(
            &mut out,
            "vigil_network_interface_rx_bytes_per_sec",
            "gauge",
            "Per-interface network receive rate in bytes per second.",
        );
        for iface in &unique_ifaces {
            let name = escape_label(&iface.name);
            let _ = writeln!(
                out,
                "vigil_network_interface_rx_bytes_per_sec{{interface=\"{name}\"}} {}",
                iface.rx_bytes_per_sec
            );
        }
        header(
            &mut out,
            "vigil_network_interface_tx_bytes_per_sec",
            "gauge",
            "Per-interface network transmit rate in bytes per second.",
        );
        for iface in &unique_ifaces {
            let name = escape_label(&iface.name);
            let _ = writeln!(
                out,
                "vigil_network_interface_tx_bytes_per_sec{{interface=\"{name}\"}} {}",
                iface.tx_bytes_per_sec
            );
        }
        header(
            &mut out,
            "vigil_network_interface_drops_total",
            "counter",
            "Cumulative dropped packets per network interface and direction.",
        );
        for iface in &unique_ifaces {
            let name = escape_label(&iface.name);
            let _ = writeln!(
                out,
                "vigil_network_interface_drops_total{{interface=\"{name}\",direction=\"in\"}} {}",
                iface.dropin
            );
            let _ = writeln!(
                out,
                "vigil_network_interface_drops_total{{interface=\"{name}\",direction=\"out\"}} {}",
                iface.dropout
            );
        }
        header(
            &mut out,
            "vigil_network_interface_errors_total",
            "counter",
            "Cumulative packet errors per network interface and direction.",
        );
        for iface in &unique_ifaces {
            let name = escape_label(&iface.name);
            let _ = writeln!(
                out,
                "vigil_network_interface_errors_total{{interface=\"{name}\",direction=\"in\"}} {}",
                iface.error_in
            );
            let _ = writeln!(
                out,
                "vigil_network_interface_errors_total{{interface=\"{name}\",direction=\"out\"}} {}",
                iface.error_out
            );
        }
        if unique_ifaces
            .iter()
            .any(|i| i.speed_mbps.is_some_and(|s| s > 0))
        {
            header(
                &mut out,
                "vigil_network_interface_speed_mbps",
                "gauge",
                "Negotiated network interface link speed in Mbps.",
            );
            for iface in &unique_ifaces {
                if let Some(mbps) = iface.speed_mbps.filter(|&s| s > 0) {
                    let name = escape_label(&iface.name);
                    let _ = writeln!(
                        out,
                        "vigil_network_interface_speed_mbps{{interface=\"{name}\"}} {mbps}"
                    );
                }
            }
        }
    }

    // Battery
    if let Some(bat) = &snapshot.battery {
        gauge(
            &mut out,
            "vigil_battery_percent",
            "Battery charge percentage.",
            bat.percent,
        );
        gauge(
            &mut out,
            "vigil_battery_ac_plugged",
            "Whether AC mains power is connected (1 = plugged in, 0 = on battery).",
            if bat.ac_plugged { 1.0 } else { 0.0 },
        );
    }

    // Cached service probes (never initiates outbound network calls on scrape).
    // Deduplicate identical (name, url) label pairs so Prometheus never rejects
    // a scrape when a user lists duplicate checks.
    let mut unique_probes: Vec<&ProbeResult> = Vec::new();
    for p in probes {
        if !unique_probes
            .iter()
            .any(|seen| seen.name == p.name && seen.url == p.url)
        {
            unique_probes.push(p);
        }
    }
    if !unique_probes.is_empty() {
        header(
            &mut out,
            "vigil_probe_ok",
            "gauge",
            "Whether the most recent service probe succeeded (1 = ok, 0 = failed).",
        );
        for p in &unique_probes {
            let name = escape_label(&p.name);
            let target = escape_label(&p.url);
            let _ = writeln!(
                out,
                "vigil_probe_ok{{name=\"{name}\",target=\"{target}\"}} {}",
                if p.ok { 1 } else { 0 }
            );
        }
        header(
            &mut out,
            "vigil_probe_latency_seconds",
            "gauge",
            "Latency of the most recent service probe in seconds.",
        );
        for p in &unique_probes {
            let name = escape_label(&p.name);
            let target = escape_label(&p.url);
            let _ = writeln!(
                out,
                "vigil_probe_latency_seconds{{name=\"{name}\",target=\"{target}\"}} {}",
                p.latency_ms as f64 / 1000.0
            );
        }
        if unique_probes.iter().any(|p| p.tls_expiry_days.is_some()) {
            header(
                &mut out,
                "vigil_probe_tls_expiry_days",
                "gauge",
                "Days remaining until the HTTPS probe's leaf TLS certificate expires.",
            );
            for p in &unique_probes {
                if let Some(days) = p.tls_expiry_days {
                    let name = escape_label(&p.name);
                    let target = escape_label(&p.url);
                    let _ = writeln!(
                        out,
                        "vigil_probe_tls_expiry_days{{name=\"{name}\",target=\"{target}\"}} {days}"
                    );
                }
            }
        }
        if unique_probes
            .iter()
            .any(|p| p.uptime_percent.is_some_and(|u| u.is_finite()))
        {
            header(
                &mut out,
                "vigil_probe_uptime_percent",
                "gauge",
                "Rolling service probe success percentage.",
            );
            for p in &unique_probes {
                if let Some(up) = p.uptime_percent.filter(|u| u.is_finite()) {
                    let name = escape_label(&p.name);
                    let target = escape_label(&p.url);
                    let _ = writeln!(
                        out,
                        "vigil_probe_uptime_percent{{name=\"{name}\",target=\"{target}\"}} {up}"
                    );
                }
            }
        }
    }

    // Alerts & Vigil self-footprint
    gauge(
        &mut out,
        "vigil_alerts_active",
        "Number of currently active sustained alert incidents.",
        active_alerts as f64,
    );
    gauge(
        &mut out,
        "vigil_alert_severity",
        "Worst active alert severity (0 = ok, 1 = warning, 2 = critical).",
        f64::from(alert_level as u8),
    );
    gauge(
        &mut out,
        "vigil_alerts_snoozed",
        "Whether outbound alert notifications are currently muted (1 = muted, 0 = active).",
        if alerts_snoozed { 1.0 } else { 0.0 },
    );
    header(
        &mut out,
        "vigil_build_info",
        "gauge",
        "Constant 1 labelled with the running Vigil version.",
    );
    let version = escape_label(env!("CARGO_PKG_VERSION"));
    let _ = writeln!(out, "vigil_build_info{{version=\"{version}\"}} 1");
    gauge(
        &mut out,
        "vigil_sampler_last_tick_seconds",
        "Duration of the most recent sampler tick in seconds.",
        footprint.last_tick_ms / 1000.0,
    );
    gauge(
        &mut out,
        "vigil_sampler_avg_tick_seconds",
        "Exponential moving average sampler tick duration in seconds.",
        footprint.avg_tick_ms / 1000.0,
    );
    gauge_bytes(
        &mut out,
        "vigil_self_rss_bytes",
        "Vigil's own resident memory footprint in bytes.",
        footprint.rss_mib * MIB,
    );
    gauge(
        &mut out,
        "vigil_self_cpu_percent",
        "Vigil's own whole-machine CPU usage percentage.",
        footprint.cpu_percent,
    );

    out
}

fn exportable_disks(disks: &[DiskInfo]) -> Vec<&DiskInfo> {
    let mut out: Vec<&DiskInfo> = Vec::new();
    for d in disks {
        if !d.total.is_finite() || d.total <= 0.0 || d.device.starts_with("/dev/loop") {
            continue;
        }
        if !d.device.is_empty() && out.iter().any(|existing| existing.device == d.device) {
            continue;
        }
        if out
            .iter()
            .any(|existing| existing.mountpoint == d.mountpoint && existing.device == d.device)
        {
            continue;
        }
        out.push(d);
    }
    out
}

fn header(out: &mut String, name: &str, kind: &str, help: &str) {
    let _ = writeln!(out, "# HELP {name} {help}");
    let _ = writeln!(out, "# TYPE {name} {kind}");
}

fn gauge(out: &mut String, name: &str, help: &str, value: f64) {
    if !value.is_finite() {
        return;
    }
    header(out, name, "gauge", help);
    let _ = writeln!(out, "{name} {value}");
}

fn gauge_bytes(out: &mut String, name: &str, help: &str, bytes: f64) {
    if !bytes.is_finite() {
        return;
    }
    header(out, name, "gauge", help);
    let _ = writeln!(out, "{name} {bytes:.0}");
}

/// Escapes Prometheus exposition label values per the text format spec
/// (``\``, ``"``, and newline).
pub fn escape_label(raw: &str) -> String {
    let mut escaped = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => {}
            _ => escaped.push(ch),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::{escape_label, render};
    use crate::alerts::AlertLevel;
    use crate::sampler::Footprint;
    use crate::server::probes::ProbeResult;
    use crate::snapshot::{Battery, Cpu, DiskInfo, Gpu, GpuMemory, Mem, Pressure, Snapshot};

    #[test]
    fn escapes_prometheus_label_values() {
        assert_eq!(escape_label("C:\\Windows"), "C:\\\\Windows");
        assert_eq!(escape_label("a\"b\nc\rd"), "a\\\"b\\ncd");
    }

    #[test]
    fn renders_valid_prometheus_exposition_with_all_families() {
        let snap = Snapshot {
            cpu: Cpu {
                usage: 24.5,
                temp: 52.0,
                freq: 3600.0,
                cores: 16,
                load: Some([1.2, 0.9, 0.7]),
                ..Default::default()
            },
            mem: Mem {
                used: 12.0,
                total: 32.0,
                free: 20.0,
                percent: 37.5,
                swap_used: 1.0,
                swap_total: 8.0,
                swap_percent: 12.5,
                ..Default::default()
            },
            gpu: Some(Gpu {
                name: "NVIDIA \"RTX\" 4070".into(),
                usage: 30.0,
                temp: 61.0,
                mem: GpuMemory {
                    used: 4.0,
                    total: 12.0,
                    free: 8.0,
                    percent: 33.3,
                },
                power_watts: Some(145.5),
                fan_rpm: Some(1650),
            }),
            disks: vec![
                DiskInfo {
                    device: "C:".into(),
                    mountpoint: "C:\\".into(),
                    total: 1000.0,
                    used: 500.0,
                    free: 500.0,
                    percent: 50.0,
                    io: Some(crate::snapshot::DiskIo {
                        read_bytes_per_sec: 12_000,
                        write_bytes_per_sec: 34_000,
                        ..Default::default()
                    }),
                    temp: Some(38.0),
                    ..Default::default()
                },
                DiskInfo {
                    device: "/dev/loop0".into(),
                    mountpoint: "/snap/core".into(),
                    total: 1.0,
                    used: 1.0,
                    free: 0.0,
                    percent: 100.0,
                    ..Default::default()
                },
            ],
            disk_io: crate::snapshot::DiskIo {
                read_bytes_per_sec: 12_000,
                write_bytes_per_sec: 34_000,
                read_iops: 10,
                write_iops: 20,
                busy_percent: Some(42.5),
                avg_await_ms: Some(3.5),
                queue_depth: Some(2),
            },
            network_interfaces: vec![crate::snapshot::NetInterface {
                name: "eth0".into(),
                rx_bytes_per_sec: 100,
                tx_bytes_per_sec: 200,
                dropin: 3,
                dropout: 1,
                error_in: 0,
                error_out: 2,
                speed_mbps: Some(1000),
            }],
            battery: Some(Battery {
                percent: 82.0,
                state: "charging".into(),
                ac_plugged: true,
                time_remaining_mins: None,
            }),
            pressure: Some(Pressure {
                cpu_some_avg10: 0.5,
                mem_some_avg10: 0.1,
                mem_full_avg10: 0.0,
                io_some_avg10: 1.2,
                io_full_avg10: 0.3,
            }),
            ..Default::default()
        };
        let probes = vec![ProbeResult {
            name: "API".into(),
            url: "https://api.example".into(),
            ok: true,
            status_code: Some(200),
            latency_ms: 42,
            error: None,
            expected_status: None,
            tls_expiry_days: Some(28),
            uptime_percent: Some(99.5),
            history_ms: vec![Some(42)],
        }];
        let fp = Footprint {
            last_tick_ms: 1.8,
            avg_tick_ms: 1.7,
            rss_mib: 18.0,
            cpu_percent: 0.22,
        };

        let text = render(&snap, &fp, &probes, AlertLevel::Warning, 2, true);
        assert!(text.contains("vigil_cpu_usage_percent 24.5\n"));
        assert!(text.contains("vigil_cpu_temp_celsius 52\n"));
        assert!(text.contains("vigil_load_average{period=\"1m\"} 1.2\n"));
        assert!(
            text.contains(
                "vigil_gpu_usage_percent{gpu=\"0\",name=\"NVIDIA \\\"RTX\\\" 4070\"} 30\n"
            )
        );
        assert!(
            text.contains(
                "vigil_gpu_power_watts{gpu=\"0\",name=\"NVIDIA \\\"RTX\\\" 4070\"} 145.5\n"
            )
        );
        assert!(
            text.contains("vigil_gpu_fan_rpm{gpu=\"0\",name=\"NVIDIA \\\"RTX\\\" 4070\"} 1650\n")
        );
        assert!(text.contains("vigil_disk_temp_celsius{mount=\"C:\\\\\",device=\"C:\"} 38\n"));
        assert!(text.contains(
            "vigil_disk_mount_read_bytes_per_sec{mount=\"C:\\\\\",device=\"C:\"} 12000\n"
        ));
        assert!(text.contains("vigil_disk_busy_percent 42.5\n"));
        assert!(text.contains("vigil_disk_avg_await_seconds 0.0035\n"));
        assert!(text.contains("vigil_disk_queue_depth 2\n"));
        assert!(text.contains(
            "vigil_network_interface_drops_total{interface=\"eth0\",direction=\"in\"} 3\n"
        ));
        assert!(text.contains(
            "vigil_network_interface_errors_total{interface=\"eth0\",direction=\"out\"} 2\n"
        ));
        assert!(text.contains("vigil_network_interface_speed_mbps{interface=\"eth0\"} 1000\n"));
        assert!(!text.contains("/dev/loop0"));
        assert!(text.contains("vigil_battery_ac_plugged 1\n"));
        assert!(text.contains("vigil_probe_ok{name=\"API\",target=\"https://api.example\"} 1\n"));
        assert!(text.contains(
            "vigil_probe_latency_seconds{name=\"API\",target=\"https://api.example\"} 0.042\n"
        ));
        assert!(text.contains(
            "vigil_probe_tls_expiry_days{name=\"API\",target=\"https://api.example\"} 28\n"
        ));
        assert!(text.contains(
            "vigil_probe_uptime_percent{name=\"API\",target=\"https://api.example\"} 99.5\n"
        ));
        assert!(text.contains("vigil_alerts_active 2\n"));
        assert!(text.contains("vigil_alert_severity 1\n"));
        assert!(text.contains("vigil_alerts_snoozed 1\n"));
        assert!(text.contains(&format!(
            "vigil_build_info{{version=\"{}\"}} 1\n",
            env!("CARGO_PKG_VERSION")
        )));
        assert!(text.contains("vigil_self_cpu_percent 0.22\n"));
    }

    #[test]
    fn omits_orphan_headers_overflows_and_duplicate_label_sets() {
        let snap = Snapshot {
            cpu: Cpu {
                load: Some([f64::NAN, f64::INFINITY, f64::NEG_INFINITY]),
                ..Default::default()
            },
            gpu: Some(Gpu {
                name: "Overflow GPU".into(),
                usage: f64::NAN,
                temp: 0.0,
                mem: GpuMemory {
                    used: f64::MAX,
                    total: f64::MAX,
                    free: 0.0,
                    percent: 0.0,
                },
                ..Default::default()
            }),
            pressure: Some(Pressure {
                cpu_some_avg10: f64::NAN,
                mem_some_avg10: f64::NAN,
                mem_full_avg10: f64::NAN,
                io_some_avg10: f64::NAN,
                io_full_avg10: f64::NAN,
            }),
            ..Default::default()
        };
        let dup_probe = ProbeResult {
            name: "API".into(),
            url: "https://api.example".into(),
            ok: true,
            status_code: Some(200),
            latency_ms: 10,
            error: None,
            expected_status: None,
            tls_expiry_days: Some(30),
            uptime_percent: Some(100.0),
            history_ms: vec![Some(10)],
        };
        let text = render(
            &snap,
            &Footprint::default(),
            &[dup_probe.clone(), dup_probe],
            AlertLevel::Ok,
            0,
            false,
        );
        assert!(!text.contains("vigil_load_average"));
        assert!(!text.contains("vigil_pressure_avg10"));
        assert!(!text.contains("vigil_gpu_usage_percent"));
        assert!(!text.contains("vigil_gpu_memory_used_bytes"));
        assert!(!text.contains("vigil_gpu_power_watts"));
        assert!(!text.contains("vigil_gpu_fan_rpm"));
        assert!(!text.contains("vigil_disk_busy_percent"));
        assert!(!text.contains("vigil_disk_avg_await_seconds"));
        assert!(!text.contains("vigil_disk_queue_depth"));
        assert!(!text.contains("vigil_alerts_snoozed 1"));
        assert!(text.contains("vigil_alerts_snoozed 0\n"));
        assert!(
            !text
                .lines()
                .filter(|line| !line.starts_with('#'))
                .any(|line| {
                    let val = line.split_whitespace().last().unwrap_or("");
                    val.eq_ignore_ascii_case("inf")
                        || val.eq_ignore_ascii_case("-inf")
                        || val.eq_ignore_ascii_case("nan")
                })
        );
        assert_eq!(text.matches("vigil_probe_ok{").count(), 1);
    }
}
