import { tempBand, type TempMetric, type TempThresholds } from "@/utilities/usage";

export const mapTemperatureColor = (
  value: number,
  metric: TempMetric = "cpu",
  thresholds?: TempThresholds,
) => {
  const band = tempBand(value, metric, thresholds);
  if (band === "critical") return "var(--status-crit)";
  if (band === "warning") return "var(--status-warn)";
  return "var(--status-ok)";
};

export const mapDriveTemperatureColor = (value: number, thresholds?: TempThresholds) =>
  mapTemperatureColor(value, "disk", thresholds);
