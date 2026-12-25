// The control API behind the Settings page. It exists only on the
// collector's private listener: the full dashboard's window's, or one
// opened for development with VIGIL_CONTROL_PORT and VIGIL_CONTROL_TOKEN
// (see src/server/control.rs in the collector).

import type { UsageThresholds, WarningThresholds } from "@/utilities/usage";

export interface Probe {
  name: string;
  url: string;
  expected_status?: string;
}

export interface TempThresholds {
  cpu: WarningThresholds;
  gpu: WarningThresholds;
  disk: WarningThresholds;
}

export type AlertRuleKey =
  | "cpu"
  | "cpu_temp"
  | "gpu"
  | "gpu_temp"
  | "memory"
  | "swap"
  | "disk"
  | "disk_temp"
  | "disk_growth"
  | "battery"
  | "pressure"
  | "net_errors"
  | "probe"
  | "probe_slow"
  | "probe_tls";

export type AlertRules = Record<AlertRuleKey, boolean>;

export interface AlertSettings {
  enabled: boolean;
  desktop_notifications: boolean;
  sustain_seconds: number;
  cooldown_seconds: number;
  webhook_url: string;
  webhook_format: string;
  webhook_authorization?: string;
  rules?: Partial<AlertRules>;
}

export interface TestAlertRequest {
  desktop_notifications?: boolean;
  webhook_url?: string;
  webhook_format?: string;
  webhook_authorization?: string;
}

/** The settings file, key for key. */
export interface Settings {
  logging_enabled: boolean;
  log_level: string;
  address: string;
  port_number: number;
  max_ws_connections: number;
  ws_push_interval: number;
  probes: Probe[];
  probe_timeout: number;
  usage_thresholds?: UsageThresholds;
  temp_thresholds?: TempThresholds;
  alerts?: AlertSettings;
  api_token?: string;
}

export interface Footprint {
  last_tick_ms: number;
  avg_tick_ms: number;
  rss_mib: number;
  cpu_percent: number;
}

export interface ControlStatus {
  version: string;
  /** Whether the server other devices and browsers reach is running. */
  serving: boolean;
  /** The address being listened on, such as "0.0.0.0:4500". */
  listen: string | null;
  /** Where a browser on this computer reaches it. */
  url: string | null;
  /** The address and port a start would use. */
  address: string;
  port: number;
  /** That value came from the command line rather than the settings file. */
  address_from_cli: boolean;
  port_from_cli: boolean;
  /** Why the server isn't running, when that wasn't asked for. */
  error: string | null;
  connections: { active: number; max: number };
  uptime_secs: number;
  paths: { settings: string; log: string };
  /** RUST_LOG is set, so the log level setting has no effect. */
  log_level_locked: boolean;
  /** Vigil's own sampler tick duration and process memory/CPU footprint. */
  footprint?: Footprint;
  /** Wall-clock Unix ms when an active alert snooze expires, if muted. */
  alerts_snoozed_until_ms?: number | null;
}

export interface LogLine {
  seq: number;
  text: string;
}

export type ServerAction = "start" | "stop" | "restart";
export type OpenTarget = "logs" | "settings" | "browser";

export type UpdatePhase =
  | "idle"
  | "checking"
  | "up_to_date"
  | "available"
  | "downloading"
  | "ready"
  | "installing"
  | "error";

export type DownloadStage =
  | "fetching_checksums"
  | "downloading_binary"
  | "verifying_checksum"
  | "ready_to_install";

export type EligibilityKind =
  | "supported"
  | "cargo_checkout"
  | "read_only_directory"
  | "unsupported_platform";

export interface UpdateReleaseInfo {
  version: string;
  tag_name: string;
  name: string;
  body: string;
  html_url: string;
  published_at?: string;
  asset_name: string;
  asset_size: number;
}

export interface DownloadProgress {
  downloaded_bytes: number;
  total_bytes: number | null;
  stage: DownloadStage;
}

export interface StagedUpdate {
  version: string;
  staged_path: string;
  sha256_hex: string;
  size_bytes: number;
}

export interface UpdateSnapshot {
  phase: UpdatePhase;
  current_version: string;
  latest_version?: string;
  release?: UpdateReleaseInfo;
  progress?: DownloadProgress;
  staged?: StagedUpdate;
  eligibility: EligibilityKind;
  exe_path?: string;
  check_on_launch: boolean;
  skipped_version?: string;
  error?: string;
  checked_at?: number;
  releases_url: string;
}

export interface UpdatePrefsRequest {
  check_on_launch?: boolean;
  skip_version?: string | null;
}
