import type {
  BatteryInformation,
  CpuInformation,
  GpuInformation,
  MemoryInformation,
  NetInterfaceInformation,
  PressureInformation,
  UsageInformation,
  DiskUsageInformation,
  DiskIoInformation,
  NetworkRateInformation,
  PlatformInformation,
  ProcessInformation,
} from "./SystemInformation";
import type { TempThresholds, UsageThresholds } from "@/utilities/usage";

export interface SystemResponse {
  usage_thresholds?: UsageThresholds;
  temp_thresholds?: TempThresholds;
  cpu: CpuInformation;
  /** ``null`` on a machine with no graphics card the collector can read;
   *  left out by older collectors. */
  gpu?: GpuInformation | null;
  /** Every graphics card the collector can read, primary first. */
  gpus?: GpuInformation[];
  mem: MemoryInformation;
  disk: UsageInformation;
  disks: DiskUsageInformation[];
  disk_io: DiskIoInformation;
  network: NetworkRateInformation;
  network_interfaces?: NetInterfaceInformation[];
  pressure?: PressureInformation | null;
  battery?: BatteryInformation | null;
  platform: PlatformInformation;
  processes: ProcessInformation[];
  processes_by_cpu?: ProcessInformation[];
  /** The ten using the graphics card most. Only from a collector that
   *  can tell that apart by process (Windows). */
  processes_by_gpu?: ProcessInformation[];
  user: string;
}

export interface RealtimeSystemResponse {
  usage_thresholds?: UsageThresholds;
  temp_thresholds?: TempThresholds;
  cpu: CpuInformation;
  gpu?: GpuInformation | null;
  gpus?: GpuInformation[];
  mem: MemoryInformation;
  disk: UsageInformation;
  /** Every disk, the primary one first. Left out by older collectors,
   *  whose live readings have the primary disk only. */
  disks?: DiskUsageInformation[];
  disk_io: DiskIoInformation;
  network: NetworkRateInformation;
  network_interfaces?: NetInterfaceInformation[];
  pressure?: PressureInformation | null;
  battery?: BatteryInformation | null;
  uptime?: string | null;
  processes: ProcessInformation[];
  processes_by_cpu?: ProcessInformation[];
  /** The ten using the graphics card most. Only from a collector that
   *  can tell that apart by process (Windows). */
  processes_by_gpu?: ProcessInformation[];
}

export interface HistoryPoints {
  ts_ms: number[];
  cpu: number[];
  cpu_temp?: Array<number | null>;
  gpu: Array<number | null>;
  gpu_temp?: Array<number | null>;
  mem_percent: number[];
  mem_used: number[];
  disk_read: number[];
  disk_write: number[];
  disk_read_iops: number[];
  disk_write_iops: number[];
  rx: number[];
  tx: number[];
  disks: Record<string, number[]>;
}

export interface HistoryResponse {
  /** Collector wall-clock time when the response was built (Unix ms). */
  now_ms?: number;
  interval_ms: number;
  points: HistoryPoints;
}
