export type UsageMetric = "cpu" | "gpu" | "memory" | "disk";
export type UsageBand = "normal" | "warning" | "critical";

export interface WarningThresholds {
  warning: number;
  critical: number;
}

export type UsageThresholds = Partial<Record<UsageMetric, WarningThresholds>>;

const defaults: Record<UsageMetric, WarningThresholds> = {
  cpu: { warning: 80, critical: 95 },
  gpu: { warning: 85, critical: 95 },
  memory: { warning: 80, critical: 95 },
  disk: { warning: 80, critical: 95 },
};

export function usageBand(
  value: number | undefined,
  metric: UsageMetric,
  thresholds?: UsageThresholds,
): UsageBand {
  const pair = thresholds?.[metric];
  const { warning, critical } =
    pair && Number.isFinite(pair.warning) && Number.isFinite(pair.critical) &&
      pair.warning > 0 && pair.warning < pair.critical && pair.critical <= 100
      ? pair
      : defaults[metric];
  if (value === undefined || !Number.isFinite(value)) return "normal";
  if (value >= critical) return "critical";
  if (value >= warning) return "warning";
  return "normal";
}
