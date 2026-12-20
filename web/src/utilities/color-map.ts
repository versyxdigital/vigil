import type { ColorMap } from "@/interfaces/ColorMap";

export const mapTextContrast = <ColorMap>{
  dark: "white",
  success: "white",
  warning: "white",
  danger: "white",
  info: "dark",
  light: "dark",
};

export const mapTemperatureColor = (value: number) => {
  if (value > 70) return "var(--status-crit)";
  if (value > 50) return "var(--status-warn)";
  return "var(--status-ok)";
};

export const mapDriveTemperatureColor = (value: number) => {
  if (value > 60) return "var(--status-crit)";
  if (value > 45) return "var(--status-warn)";
  return "var(--status-ok)";
};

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
