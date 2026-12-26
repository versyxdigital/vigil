use std::collections::BTreeMap;

use serde::Serialize;

use crate::config::{TempThresholds, UsageThresholds};

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub cpu: Cpu,
    /// The primary graphics card (the one with the most memory of its own),
    /// where there is one that can be read (see ``metrics/gpu.rs``).
    pub gpu: Option<Gpu>,
    /// Every graphics card Vigil can read, primary first.
    pub gpus: Vec<Gpu>,
    pub mem: Mem,
    pub disk: Disk,
    pub disks: Vec<DiskInfo>,
    pub disk_io: DiskIo,
    pub network: Throughput,
    /// Non-loopback, non-filter adapters with live rates and link/error
    /// counts, sorted by interface name.
    pub network_interfaces: Vec<NetInterface>,
    /// Linux Pressure Stall Information (``/proc/pressure``), omitted
    /// outside Linux or when the kernel does not expose PSI.
    pub pressure: Option<Pressure>,
    /// Battery charge and power state on portable/UPS hosts; omitted on
    /// desktops with no battery.
    pub battery: Option<Battery>,
    pub user: String,
    pub platform: PlatformInfo,
    pub uptime: String,
    pub processes: Vec<Process>,
    pub processes_metric: String,
    pub processes_by_cpu: Vec<ProcessCpu>,
    /// The ten using the graphics card most; empty where that can't be
    /// told apart by process, and then left out of the payload.
    pub processes_by_gpu: Vec<Process>,
    pub interfaces: Vec<String>,
    pub network_stats: BTreeMap<String, NetIfaceStats>,
    pub usage_thresholds: UsageThresholds,
    pub temp_thresholds: TempThresholds,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Cpu {
    /// The processor's model, tidied of its trademark signs and clock
    /// speed: "Intel Core i7-11700". Empty where it doesn't say.
    pub name: String,
    pub usage: f64,
    /// CPU package temperature in °C. Serializes as the integer ``0`` when
    /// no sensor is available (matching psutil's behavior of returning
    /// ``0`` on platforms without thermal probes), and as a float
    /// otherwise. The mixed JSON types keep this field as the Python
    /// collector sent it.
    #[serde(serialize_with = "serialize_temp")]
    pub temp: f64,
    pub freq: f64,
    pub cores: u32,
    /// Physical core count when the OS reports it separately from logical
    /// threads (e.g. SMT / Hyper-Threading).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub physical_cores: Option<u32>,
    /// Name of the active CPU temperature source (e.g. ``"HWiNFO"``,
    /// ``"ACPI Thermal Zone"``, ``"hwmon"``) when a reading is available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_source: Option<String>,
    pub load: Option<[f64; 3]>,
    /// Per-logical-core usage in percent, rounded to one decimal place.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub per_core: Vec<f32>,
}

fn serialize_temp<S: serde::Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
    if *v == 0.0 {
        s.serialize_u64(0)
    } else {
        s.serialize_f64(*v)
    }
}

/// One graphics card: its model, busiest engine utilisation, temperature,
/// and video memory. Used for both ``Snapshot::gpu`` (primary) and each
/// entry of ``Snapshot::gpus``.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Gpu {
    pub name: String,
    /// How busy it is, in percent. On Windows that is its busiest engine
    /// (3D, video decode, compute…), the figure Task Manager shows; on
    /// Linux, ``amdgpu``'s ``gpu_busy_percent``, Intel ``i915``/``xe`` GT
    /// idle-residency utilisation, or NVML utilisation; on macOS,
    /// ``IOAccelerator`` ``PerformanceStatistics`` (with ``libIOReport``
    /// P-state residency fallback).
    pub usage: f64,
    /// In °C, and the integer ``0`` where the driver doesn't say, like
    /// ``Cpu::temp``.
    #[serde(serialize_with = "serialize_temp")]
    pub temp: f64,
    /// Its video memory, in GiB like the machine's own.
    pub mem: GpuMemory,
    /// Board / package power draw in watts when reported by the driver (Linux
    /// DRM ``hwmon`` / NVML, macOS Apple Silicon ``libIOReport``). Omitted
    /// when unavailable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_watts: Option<f64>,
    /// Cooling fan speed in RPM when reported by the driver (Windows WDDM /
    /// Linux DRM ``hwmon``). Omitted when unavailable or stopped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fan_rpm: Option<u32>,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct GpuMemory {
    pub total: f64,
    pub used: f64,
    pub free: f64,
    pub percent: f64,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Mem {
    pub total: f64,
    pub used: f64,
    pub free: f64,
    pub percent: f64,
    /// The kind of memory fitted, such as ``DDR4``, and who made it, both
    /// as the machine's firmware describes its modules. Empty where the
    /// firmware doesn't say or can't be read (see ``metrics/smbios.rs``).
    #[serde(rename = "type")]
    pub kind: String,
    pub manufacturer: String,
    /// Configured memory speed in MT/s from SMBIOS Type 17, when reported.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed_mts: Option<u32>,
    /// Populated DIMM slots from SMBIOS Type 17, when reported.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slots_used: Option<u32>,
    /// Total DIMM slots from SMBIOS Type 17, when reported.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slots_total: Option<u32>,
    /// Total swap / pagefile capacity in GiB (``0.0`` when none is configured).
    pub swap_total: f64,
    /// Used swap / pagefile in GiB.
    pub swap_used: f64,
    /// Swap utilisation in percent (``0.0``..=``100.0``).
    pub swap_percent: f64,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Disk {
    pub total: f64,
    pub used: f64,
    pub free: f64,
    pub percent: f64,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct DiskInfo {
    pub device: String,
    pub mountpoint: String,
    /// The name its owner gave the volume ("Games", "Macintosh HD"), where it
    /// has one. Windows and macOS; empty on Linux.
    pub label: String,
    pub fstype: String,
    pub total: f64,
    pub used: f64,
    pub free: f64,
    pub percent: f64,
    /// Reads and writes of this volume alone, in the same terms as the
    /// machine's ``disk_io``. Left out of the payload where its counters
    /// can't be read (see ``metrics/disk.rs``).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub io: Option<DiskIo>,
    /// Drive temperature in °C when the storage controller reports it.
    /// Left out of the payload when unavailable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp: Option<f64>,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct DiskIo {
    pub read_bytes_per_sec: u64,
    pub write_bytes_per_sec: u64,
    pub read_iops: u64,
    pub write_iops: u64,
    /// Share of the interval the drive spent servicing I/O (``0.0``..=``100.0``).
    /// For whole-machine totals, the busiest physical drive's utilisation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub busy_percent: Option<f64>,
    /// Mean I/O completion latency across completed reads and writes, in ms.
    /// Omitted when no operations completed in the interval or unsupported.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avg_await_ms: Option<f64>,
    /// Instantaneous number of in-flight I/O requests.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_depth: Option<u32>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Throughput {
    pub rx_bytes_per_sec: u64,
    pub tx_bytes_per_sec: u64,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct PlatformInfo {
    pub distro: String,
    pub kernel: String,
    pub uptime: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct Process {
    pub pid: u32,
    pub name: String,
    pub username: String,
    pub mem: f64,
    /// CPU% of the group over the last scan, on sysinfo's scale: 100 is
    /// one whole core.
    pub cpu: f64,
    /// How busy the group keeps the graphics cards, in percent: each
    /// member's busiest engine on any card, added up and held to 100.
    /// Left out of the payload where that can't be told apart by process:
    /// on macOS, on hosts without readable GPU counters or DRM ``fdinfo`` /
    /// NVML process telemetry, and in scans taken before the counters' first
    /// reading (the seed's, at least).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu: Option<f64>,
    /// Number of grouped processes sharing this name when more than one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    /// Up to five member PIDs in this name group (representative ``pid`` first,
    /// followed by ascending remaining PIDs), kept in memory for native desktop
    /// inspection and omitted from HTTP/WebSocket JSON payloads.
    #[serde(skip)]
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    pub member_pids: Vec<u32>,
}

#[derive(Serialize, Clone, Debug)]
pub struct ProcessCpu {
    pub pid: u32,
    pub name: String,
    pub username: String,
    pub cpu: f64,
    /// Memory of the group in MiB, by the same accounting as
    /// ``Process::mem`` (see ``processes_metric``).
    pub mem: f64,
    /// As ``Process::gpu``.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu: Option<f64>,
    /// Number of grouped processes sharing this name when more than one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    /// As ``Process::member_pids``.
    #[serde(skip)]
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    pub member_pids: Vec<u32>,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct NetIfaceStats {
    pub mb_sent: f64,
    pub mb_received: f64,
    pub pk_sent: u64,
    pub pk_received: u64,
    pub error_in: u64,
    pub error_out: u64,
    pub dropin: u64,
    pub dropout: u64,
    pub rx_bytes_per_sec: u64,
    pub tx_bytes_per_sec: u64,
    /// Negotiated link speed in Mbps when reported by the OS.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed_mbps: Option<u64>,
}

/// Live rate and health summary for one non-loopback network adapter.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct NetInterface {
    pub name: String,
    pub rx_bytes_per_sec: u64,
    pub tx_bytes_per_sec: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed_mbps: Option<u64>,
    pub error_in: u64,
    pub error_out: u64,
    pub dropin: u64,
    pub dropout: u64,
}

/// Linux Pressure Stall Information (``/proc/pressure/{cpu,memory,io}``):
/// share of time over the last 10 seconds that tasks stalled waiting on a
/// resource.
#[derive(Serialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct Pressure {
    pub cpu_some_avg10: f64,
    pub mem_some_avg10: f64,
    pub mem_full_avg10: f64,
    pub io_some_avg10: f64,
    pub io_full_avg10: f64,
}

/// Battery charge and power status on portable/UPS hosts.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Battery {
    /// Charge level in percent (``0.0``..=``100.0``).
    pub percent: f64,
    /// ``"charging"``, ``"discharging"``, ``"full"``, ``"plugged"``, or ``"unknown"``.
    pub state: String,
    /// Whether external AC power is connected.
    pub ac_plugged: bool,
    /// Estimated minutes remaining when the OS reports it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_remaining_mins: Option<u32>,
}

/// HTTP `/system` projection. It began as the Python collector's
/// ``server/http/system.py`` and has gained fields since: ``gpu``, ``gpus``,
/// ``processes_by_cpu``, ``processes_by_gpu``, ``cpu.name``, ``cpu.per_core``,
/// ``mem.type``, ``mem.manufacturer``, ``mem.swap_*``, each process's ``gpu``,
/// each disk's ``label``, ``io`` and ``temp``, ``network_interfaces``,
/// ``pressure``, and ``battery``.
#[derive(Serialize)]
pub struct HttpSystemView<'a> {
    pub cpu: &'a Cpu,
    /// ``null`` on a machine with no graphics card Vigil can read.
    pub gpu: Option<&'a Gpu>,
    /// Every graphics card Vigil can read, primary first.
    #[serde(skip_serializing_if = "<[Gpu]>::is_empty")]
    pub gpus: &'a [Gpu],
    pub mem: &'a Mem,
    pub disk: &'a Disk,
    pub disks: &'a [DiskInfo],
    pub disk_io: &'a DiskIo,
    pub network: &'a Throughput,
    #[serde(skip_serializing_if = "<[NetInterface]>::is_empty")]
    pub network_interfaces: &'a [NetInterface],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pressure: Option<&'a Pressure>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery: Option<&'a Battery>,
    pub user: &'a str,
    pub platform: &'a PlatformInfo,
    pub processes: &'a [Process],
    pub processes_metric: &'a str,
    pub processes_by_cpu: &'a [ProcessCpu],
    #[serde(skip_serializing_if = "<[Process]>::is_empty")]
    pub processes_by_gpu: &'a [Process],
    pub usage_thresholds: &'a UsageThresholds,
    pub temp_thresholds: &'a TempThresholds,
}

/// WebSocket frame projection. It began as the Python collector's
/// ``server/websocket/system.py`` and has gained ``disks`` and the same
/// fields as ``HttpSystemView`` since — note: no `user`, no `platform`;
/// `uptime` is top-level.
#[derive(Serialize)]
pub struct WsSystemView<'a> {
    pub cpu: &'a Cpu,
    /// ``null`` on a machine with no graphics card Vigil can read.
    pub gpu: Option<&'a Gpu>,
    /// Every graphics card Vigil can read, primary first.
    #[serde(skip_serializing_if = "<[Gpu]>::is_empty")]
    pub gpus: &'a [Gpu],
    pub mem: &'a Mem,
    pub disk: &'a Disk,
    pub disks: &'a [DiskInfo],
    pub disk_io: &'a DiskIo,
    pub network: &'a Throughput,
    #[serde(skip_serializing_if = "<[NetInterface]>::is_empty")]
    pub network_interfaces: &'a [NetInterface],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pressure: Option<&'a Pressure>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery: Option<&'a Battery>,
    pub uptime: &'a str,
    pub processes: &'a [Process],
    pub processes_metric: &'a str,
    pub processes_by_cpu: &'a [ProcessCpu],
    #[serde(skip_serializing_if = "<[Process]>::is_empty")]
    pub processes_by_gpu: &'a [Process],
    pub usage_thresholds: &'a UsageThresholds,
    pub temp_thresholds: &'a TempThresholds,
}

/// HTTP `/network` projection. Mirrors ``server/http/network.py``.
#[derive(Serialize)]
pub struct NetworkView<'a> {
    pub interfaces: &'a [String],
    pub statistics: &'a BTreeMap<String, NetIfaceStats>,
}

impl Snapshot {
    pub fn http_view(&self) -> HttpSystemView<'_> {
        HttpSystemView {
            cpu: &self.cpu,
            gpu: self.gpu.as_ref(),
            gpus: &self.gpus,
            mem: &self.mem,
            disk: &self.disk,
            disks: &self.disks,
            disk_io: &self.disk_io,
            network: &self.network,
            network_interfaces: &self.network_interfaces,
            pressure: self.pressure.as_ref(),
            battery: self.battery.as_ref(),
            user: &self.user,
            platform: &self.platform,
            processes: &self.processes,
            processes_metric: &self.processes_metric,
            processes_by_cpu: &self.processes_by_cpu,
            processes_by_gpu: &self.processes_by_gpu,
            usage_thresholds: &self.usage_thresholds,
            temp_thresholds: &self.temp_thresholds,
        }
    }

    pub fn ws_view(&self) -> WsSystemView<'_> {
        WsSystemView {
            cpu: &self.cpu,
            gpu: self.gpu.as_ref(),
            gpus: &self.gpus,
            mem: &self.mem,
            disk: &self.disk,
            disks: &self.disks,
            disk_io: &self.disk_io,
            network: &self.network,
            network_interfaces: &self.network_interfaces,
            pressure: self.pressure.as_ref(),
            battery: self.battery.as_ref(),
            uptime: &self.uptime,
            processes: &self.processes,
            processes_metric: &self.processes_metric,
            processes_by_cpu: &self.processes_by_cpu,
            processes_by_gpu: &self.processes_by_gpu,
            usage_thresholds: &self.usage_thresholds,
            temp_thresholds: &self.temp_thresholds,
        }
    }

    pub fn network_view(&self) -> NetworkView<'_> {
        NetworkView {
            interfaces: &self.interfaces,
            statistics: &self.network_stats,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Cpu, DiskInfo, DiskIo, Gpu, GpuMemory, Process, Snapshot};

    #[test]
    fn missing_temperature_serializes_as_integer_zero() {
        let cpu = Cpu::default();
        let json = serde_json::to_value(&cpu).unwrap();
        assert_eq!(json["temp"], serde_json::json!(0));
        assert!(json["temp"].is_u64());
        assert!(json["load"].is_null());
    }

    #[test]
    fn real_temperature_serializes_as_float() {
        let cpu = Cpu {
            temp: 41.5,
            ..Cpu::default()
        };
        assert_eq!(
            serde_json::to_value(&cpu).unwrap()["temp"],
            serde_json::json!(41.5)
        );
    }

    #[test]
    fn a_machine_without_a_graphics_card_says_null() {
        let snapshot = Snapshot::default();
        for json in [
            serde_json::to_value(snapshot.http_view()).unwrap(),
            serde_json::to_value(snapshot.ws_view()).unwrap(),
        ] {
            assert!(json["gpu"].is_null());
            assert!(json.as_object().unwrap().contains_key("gpu"));
        }
    }

    #[test]
    fn a_graphics_card_is_in_both_payloads() {
        let snapshot = Snapshot {
            gpu: Some(Gpu {
                name: "Radeon RX 6800".into(),
                usage: 37.5,
                temp: 0.0,
                mem: GpuMemory {
                    total: 16.0,
                    used: 4.0,
                    free: 12.0,
                    percent: 25.0,
                },
                power_watts: None,
                fan_rpm: None,
            }),
            ..Snapshot::default()
        };
        let expected = serde_json::json!({
            "name": "Radeon RX 6800",
            "usage": 37.5,
            "temp": 0,
            "mem": { "total": 16.0, "used": 4.0, "free": 12.0, "percent": 25.0 },
        });
        assert_eq!(
            serde_json::to_value(snapshot.http_view()).unwrap()["gpu"],
            expected
        );
        assert_eq!(
            serde_json::to_value(snapshot.ws_view()).unwrap()["gpu"],
            expected
        );
    }

    #[test]
    fn every_disk_is_in_both_payloads_with_its_own_reads_and_writes() {
        let disk = |mountpoint: &str, io: Option<DiskIo>| DiskInfo {
            device: mountpoint.into(),
            mountpoint: mountpoint.into(),
            label: "Games".into(),
            io,
            ..DiskInfo::default()
        };
        let snapshot = Snapshot {
            disks: vec![
                disk(
                    "C:\\",
                    Some(DiskIo {
                        read_bytes_per_sec: 4096,
                        write_bytes_per_sec: 512,
                        read_iops: 2,
                        write_iops: 1,
                        ..DiskIo::default()
                    }),
                ),
                disk("D:\\", None),
            ],
            ..Snapshot::default()
        };
        for json in [
            serde_json::to_value(snapshot.http_view()).unwrap(),
            serde_json::to_value(snapshot.ws_view()).unwrap(),
        ] {
            let disks = json["disks"].as_array().unwrap();
            assert_eq!(disks.len(), 2);
            assert_eq!(disks[0]["label"], "Games");
            assert_eq!(disks[0]["io"]["read_bytes_per_sec"], 4096);
            assert_eq!(disks[0]["io"]["write_iops"], 1);
            // A volume whose counters can't be read says nothing of them.
            assert!(!disks[1].as_object().unwrap().contains_key("io"));
        }
    }

    #[test]
    fn the_list_by_gpu_is_sent_only_where_there_is_one() {
        let mut snapshot = Snapshot::default();
        for json in [
            serde_json::to_value(snapshot.http_view()).unwrap(),
            serde_json::to_value(snapshot.ws_view()).unwrap(),
        ] {
            assert!(!json.as_object().unwrap().contains_key("processes_by_gpu"));
        }
        snapshot.processes_by_gpu = vec![Process {
            pid: 1,
            name: "game".into(),
            username: "chris".into(),
            mem: 1.0,
            cpu: 2.0,
            gpu: Some(63.5),
            count: None,
            member_pids: vec![1, 2, 3],
        }];
        for json in [
            serde_json::to_value(snapshot.http_view()).unwrap(),
            serde_json::to_value(snapshot.ws_view()).unwrap(),
        ] {
            assert_eq!(json["processes_by_gpu"][0]["name"], "game");
            assert_eq!(json["processes_by_gpu"][0]["gpu"], 63.5);
            assert!(
                !json["processes_by_gpu"][0]
                    .as_object()
                    .unwrap()
                    .contains_key("member_pids")
            );
        }
    }

    #[test]
    fn a_process_says_its_gpu_use_only_where_it_is_known() {
        let mut process = Process {
            pid: 1,
            name: "game".into(),
            username: "chris".into(),
            mem: 1.0,
            cpu: 2.0,
            gpu: None,
            count: None,
            member_pids: vec![1, 4, 9],
        };
        let json = serde_json::to_value(&process).unwrap();
        assert!(!json.as_object().unwrap().contains_key("gpu"));
        assert!(!json.as_object().unwrap().contains_key("count"));
        assert!(!json.as_object().unwrap().contains_key("member_pids"));
        process.gpu = Some(63.5);
        process.count = Some(6);
        let json = serde_json::to_value(&process).unwrap();
        assert_eq!(json["gpu"], 63.5);
        assert_eq!(json["count"], 6);
        assert!(!json.as_object().unwrap().contains_key("member_pids"));

        let cpu_proc = super::ProcessCpu {
            pid: 42,
            name: "chrome".into(),
            username: "chris".into(),
            cpu: 18.5,
            mem: 512.0,
            gpu: None,
            count: Some(4),
            member_pids: vec![42, 10, 20, 30],
        };
        let cpu_json = serde_json::to_value(&cpu_proc).unwrap();
        assert!(!cpu_json.as_object().unwrap().contains_key("member_pids"));
    }

    #[test]
    fn optional_hardware_fields_omit_when_absent_and_serialise_when_present() {
        use super::{Battery, NetInterface, Pressure};

        let empty = Snapshot::default();
        for json in [
            serde_json::to_value(empty.http_view()).unwrap(),
            serde_json::to_value(empty.ws_view()).unwrap(),
        ] {
            let obj = json.as_object().unwrap();
            assert!(!obj.contains_key("gpus"));
            assert!(!obj.contains_key("pressure"));
            assert!(!obj.contains_key("battery"));
            assert!(!obj.contains_key("network_interfaces"));
            assert!(!json["cpu"].as_object().unwrap().contains_key("per_core"));
            assert!(
                !json["cpu"]
                    .as_object()
                    .unwrap()
                    .contains_key("physical_cores")
            );
            assert!(!json["cpu"].as_object().unwrap().contains_key("temp_source"));
            assert!(!json["mem"].as_object().unwrap().contains_key("speed_mts"));
            assert!(!json["mem"].as_object().unwrap().contains_key("slots_used"));
            assert!(!json["mem"].as_object().unwrap().contains_key("slots_total"));
            assert!(
                !json["disk_io"]
                    .as_object()
                    .unwrap()
                    .contains_key("busy_percent")
            );
            assert!(
                !json["disk_io"]
                    .as_object()
                    .unwrap()
                    .contains_key("avg_await_ms")
            );
            assert!(
                !json["disk_io"]
                    .as_object()
                    .unwrap()
                    .contains_key("queue_depth")
            );
            assert_eq!(json["mem"]["swap_total"], 0.0);
        }

        let mut full = Snapshot::default();
        full.cpu.per_core = vec![12.5, 45.0];
        full.cpu.physical_cores = Some(8);
        full.cpu.temp_source = Some("HWiNFO".into());
        full.mem.speed_mts = Some(6000);
        full.mem.slots_used = Some(2);
        full.mem.slots_total = Some(4);
        full.disk_io.busy_percent = Some(42.5);
        full.disk_io.avg_await_ms = Some(1.35);
        full.disk_io.queue_depth = Some(3);
        full.gpus = vec![Gpu {
            name: "GPU 0".into(),
            usage: 10.0,
            temp: 48.0,
            mem: GpuMemory::default(),
            power_watts: Some(145.5),
            fan_rpm: Some(1420),
        }];
        full.pressure = Some(Pressure {
            cpu_some_avg10: 1.25,
            mem_some_avg10: 0.5,
            mem_full_avg10: 0.1,
            io_some_avg10: 2.0,
            io_full_avg10: 0.2,
        });
        full.battery = Some(Battery {
            percent: 82.0,
            state: "charging".into(),
            ac_plugged: true,
            time_remaining_mins: Some(45),
        });
        full.network_interfaces = vec![NetInterface {
            name: "Ethernet".into(),
            rx_bytes_per_sec: 1200,
            tx_bytes_per_sec: 400,
            speed_mbps: Some(1000),
            error_in: 0,
            error_out: 0,
            dropin: 1,
            dropout: 2,
        }];
        full.disks = vec![DiskInfo {
            device: "C:\\".into(),
            mountpoint: "C:\\".into(),
            temp: Some(39.0),
            ..DiskInfo::default()
        }];

        for json in [
            serde_json::to_value(full.http_view()).unwrap(),
            serde_json::to_value(full.ws_view()).unwrap(),
        ] {
            assert_eq!(json["cpu"]["per_core"], serde_json::json!([12.5, 45.0]));
            assert_eq!(json["cpu"]["physical_cores"], 8);
            assert_eq!(json["cpu"]["temp_source"], "HWiNFO");
            assert_eq!(json["mem"]["speed_mts"], 6000);
            assert_eq!(json["mem"]["slots_used"], 2);
            assert_eq!(json["mem"]["slots_total"], 4);
            assert_eq!(json["disk_io"]["busy_percent"], 42.5);
            assert_eq!(json["disk_io"]["avg_await_ms"], 1.35);
            assert_eq!(json["disk_io"]["queue_depth"], 3);
            assert_eq!(json["gpus"][0]["name"], "GPU 0");
            assert_eq!(json["gpus"][0]["power_watts"], 145.5);
            assert_eq!(json["gpus"][0]["fan_rpm"], 1420);
            assert_eq!(json["pressure"]["cpu_some_avg10"], 1.25);
            assert_eq!(json["battery"]["percent"], 82.0);
            assert_eq!(json["battery"]["time_remaining_mins"], 45);
            assert_eq!(json["network_interfaces"][0]["speed_mbps"], 1000);
            assert_eq!(json["disks"][0]["temp"], 39.0);
            assert_eq!(json["temp_thresholds"]["cpu"]["warning"], 75.0);
            assert_eq!(json["temp_thresholds"]["gpu"]["critical"], 92.0);
            assert_eq!(json["temp_thresholds"]["disk"]["warning"], 55.0);
        }

        full.temp_thresholds.cpu.warning = 68.0;
        full.temp_thresholds.cpu.critical = 84.0;
        for json in [
            serde_json::to_value(full.http_view()).unwrap(),
            serde_json::to_value(full.ws_view()).unwrap(),
        ] {
            assert_eq!(json["temp_thresholds"]["cpu"]["warning"], 68.0);
            assert_eq!(json["temp_thresholds"]["cpu"]["critical"], 84.0);
        }
    }
}
