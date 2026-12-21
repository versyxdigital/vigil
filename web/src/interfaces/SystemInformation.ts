import type { SystemMetric, SystemMetricTrack } from "./types/SystemTypes";

export interface CpuInformation {
  /** The processor's model, e.g. "Intel Core i7-11700". Empty where it
   *  doesn't say; older collectors leave it out. */
  name?: string;
  freq: number;
  temp: number;
  usage: number;
  cores: number;
  /** Physical core count when reported separately from logical threads. */
  physical_cores?: number;
  /** Active CPU temperature sensor source (e.g. "HWiNFO", "ACPI Thermal Zone"). */
  temp_source?: string;
  /** Per-logical-core usage in percent. Left out by older collectors. */
  per_core?: number[];
}

export interface UsageInformation {
  total: number;
  used: number;
  free: number;
  percent: number; // (total - free) / total * 100
}

export interface MemoryInformation extends UsageInformation {
  /** The kind of memory fitted, e.g. "DDR4", and who made it. Either is
   *  empty where the machine's firmware doesn't say or can't be read. */
  type?: string;
  manufacturer?: string;
  /** Configured memory speed in MT/s from SMBIOS Type 17, when reported. */
  speed_mts?: number;
  /** Populated and total DIMM slots from SMBIOS Type 17, when reported. */
  slots_used?: number;
  slots_total?: number;
  /** Swap / pagefile capacity and usage in GiB (0 when absent). */
  swap_total?: number;
  swap_used?: number;
  swap_percent?: number;
}

/** The graphics card: the one with the most memory of its own. */
export interface GpuInformation {
  name: string;
  /** Percent: its busiest engine. */
  usage: number;
  /** °C, or 0 where the driver doesn't say. */
  temp: number;
  /** Its video memory, GiB. */
  mem: UsageInformation;
  /** Board power draw in watts when reported by the driver. */
  power_watts?: number;
  /** Cooling fan speed in RPM when reported by the driver. */
  fan_rpm?: number;
}

export interface DiskUsageInformation extends UsageInformation {
  device: string;
  mountpoint: string;
  /** The name its owner gave the volume, e.g. "Games". Windows only;
   *  empty elsewhere, and left out by older collectors. */
  label?: string;
  fstype: string;
  /** Reads and writes of this volume alone. Left out where its counters
   *  can't be read, and by older collectors. */
  io?: DiskIoInformation;
  /** Drive temperature in °C when reported by the storage controller. */
  temp?: number;
}

export interface NetInterfaceInformation {
  name: string;
  rx_bytes_per_sec: number;
  tx_bytes_per_sec: number;
  speed_mbps?: number;
  error_in: number;
  error_out: number;
  dropin: number;
  dropout: number;
}

export interface PressureInformation {
  cpu_some_avg10: number;
  mem_some_avg10: number;
  mem_full_avg10: number;
  io_some_avg10: number;
  io_full_avg10: number;
}

export interface BatteryInformation {
  percent: number;
  state: string;
  ac_plugged: boolean;
  time_remaining_mins?: number;
}

export interface NetworkRateInformation {
  rx_bytes_per_sec: number;
  tx_bytes_per_sec: number;
}

export interface DiskIoInformation {
  read_bytes_per_sec: number;
  write_bytes_per_sec: number;
  read_iops: number;
  write_iops: number;
  /** Share of the interval the drive spent servicing I/O (0..100). */
  busy_percent?: number;
  /** Mean I/O completion latency across completed reads and writes, in ms. */
  avg_await_ms?: number;
  /** Instantaneous in-flight I/O queue depth. */
  queue_depth?: number;
}

export interface PlatformInformation {
  distro: string;
  kernel: string;
  uptime: string;
}

export interface ProcessInformation {
  pid: number;
  username: string;
  name: string;
  /** MiB. */
  mem: number;
  /** Percent of one core, so it can pass 100 on a machine with several.
   *  Collectors before 0.3 leave it out of ``processes``. */
  cpu?: number;
  /** Percent of the graphics card. Only from a collector that can tell
   *  it apart by process (Windows). */
  gpu?: number;
  /** Number of grouped processes sharing this name when more than one. */
  count?: number;
}

export interface SystemMetrics {
  metric: SystemMetric;
  track: SystemMetricTrack;
}
