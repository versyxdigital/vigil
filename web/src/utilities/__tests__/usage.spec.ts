import { describe, expect, it } from "vitest";
import { tempBand, usageBand } from "../usage";
import { mapDriveTemperatureColor, mapTemperatureColor } from "../color-map";

describe("utilisation bands", () => {
  it("uses the metric defaults when the collector sends no thresholds", () => {
    expect(usageBand(47.5, "memory")).toBe("normal");
    expect(usageBand(84.2, "disk")).toBe("warning");
    expect(usageBand(84.2, "gpu")).toBe("normal");
    expect(usageBand(97.4, "cpu")).toBe("critical");
  });

  it("includes the exact warning and critical thresholds", () => {
    const thresholds = { cpu: { warning: 65, critical: 72 } };
    expect(usageBand(64.9, "cpu", thresholds)).toBe("normal");
    expect(usageBand(65, "cpu", thresholds)).toBe("warning");
    expect(usageBand(72, "cpu", thresholds)).toBe("critical");
    expect(usageBand(72, "gpu", thresholds)).toBe("normal");
  });

  it("falls back for an invalid pair and ignores unavailable readings", () => {
    const thresholds = { cpu: { warning: 90, critical: 70 } };
    expect(usageBand(81, "cpu", thresholds)).toBe("warning");
    expect(usageBand(Number.NaN, "cpu", thresholds)).toBe("normal");
  });
});

describe("temperature bands and colour mapping", () => {
  it("uses configured defaults (CPU 75/90, GPU 80/92, disk 55/65) inclusively", () => {
    expect(tempBand(74.9, "cpu")).toBe("normal");
    expect(tempBand(75, "cpu")).toBe("warning");
    expect(tempBand(90, "cpu")).toBe("critical");
    expect(tempBand(79.9, "gpu")).toBe("normal");
    expect(tempBand(80, "gpu")).toBe("warning");
    expect(tempBand(92, "gpu")).toBe("critical");
    expect(tempBand(54.9, "disk")).toBe("normal");
    expect(tempBand(55, "disk")).toBe("warning");
    expect(tempBand(65, "disk")).toBe("critical");
  });

  it("applies custom temp_thresholds and falls back on invalid pairs", () => {
    const custom = {
      cpu: { warning: 60, critical: 78 },
      gpu: { warning: 65, critical: 82 },
      disk: { warning: 48, critical: 58 },
    };
    expect(mapTemperatureColor(59.9, "cpu", custom)).toBe("var(--status-ok)");
    expect(mapTemperatureColor(60, "cpu", custom)).toBe("var(--status-warn)");
    expect(mapTemperatureColor(78, "cpu", custom)).toBe("var(--status-crit)");
    expect(mapTemperatureColor(65, "gpu", custom)).toBe("var(--status-warn)");
    expect(mapDriveTemperatureColor(48, custom)).toBe("var(--status-warn)");
    expect(mapDriveTemperatureColor(58, custom)).toBe("var(--status-crit)");

    // Invalid pair (warning >= critical or > 150) falls back to metric defaults.
    expect(tempBand(76, "cpu", { cpu: { warning: 95, critical: 80 } })).toBe("warning");
    expect(tempBand(76, "cpu", { cpu: { warning: 60, critical: 200 } })).toBe("warning");
    expect(tempBand(Number.NaN, "cpu", custom)).toBe("normal");
  });
});
