import type { ColorMap } from "@/interfaces/ColorMap";
import { tempBand, type TempMetric, type TempThresholds } from "@/utilities/usage";

export const mapTextContrast = <ColorMap>{
  dark: "white",
  success: "white",
  warning: "white",
  danger: "white",
  info: "dark",
  light: "dark",
};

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

export const mapSpeedtestColor = (metric: string, { min, max }: { min: number; max: number }) => {
  const value = parseInt(metric);
  let color = "dark";
  if (!isNaN(value)) {
    if (value > 0 && value <= min) {
      color = "danger";
    } else if (value > min && value < max) {
      color = "warning";
    } else if (value > max) {
      color = "success";
    }
  }

  return color;
};
