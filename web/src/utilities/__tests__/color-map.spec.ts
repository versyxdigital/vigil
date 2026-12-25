import { describe, expect, it } from "vitest";
import { mapDriveTemperatureColor, mapTemperatureColor } from "../color-map";

describe("color-map", () => {
  it("maps CPU and GPU temperatures against default thresholds", () => {
    // CPU defaults: warning >= 75, critical >= 90.
    expect(mapTemperatureColor(50)).toBe("var(--status-ok)");
    expect(mapTemperatureColor(74.9, "cpu")).toBe("var(--status-ok)");
    expect(mapTemperatureColor(75, "cpu")).toBe("var(--status-warn)");
    expect(mapTemperatureColor(89.9, "cpu")).toBe("var(--status-warn)");
    expect(mapTemperatureColor(90, "cpu")).toBe("var(--status-crit)");

    // GPU defaults: warning >= 80, critical >= 92.
    expect(mapTemperatureColor(79, "gpu")).toBe("var(--status-ok)");
    expect(mapTemperatureColor(80, "gpu")).toBe("var(--status-warn)");
    expect(mapTemperatureColor(92, "gpu")).toBe("var(--status-crit)");
  });

  it("maps drive and GPU temperatures against custom thresholds and handles non-finite inputs", () => {
    // Disk defaults: warning >= 55, critical >= 65.
    expect(mapDriveTemperatureColor(42)).toBe("var(--status-ok)");
    expect(mapDriveTemperatureColor(55)).toBe("var(--status-warn)");
    expect(mapDriveTemperatureColor(65)).toBe("var(--status-crit)");

    const custom = {
      cpu: { warning: 60, critical: 80 },
      gpu: { warning: 70, critical: 85 },
      disk: { warning: 45, critical: 55 },
    };
    expect(mapTemperatureColor(60, "cpu", custom)).toBe("var(--status-warn)");
    expect(mapTemperatureColor(80, "cpu", custom)).toBe("var(--status-crit)");
    expect(mapTemperatureColor(69.9, "gpu", custom)).toBe("var(--status-ok)");
    expect(mapTemperatureColor(70, "gpu", custom)).toBe("var(--status-warn)");
    expect(mapTemperatureColor(85, "gpu", custom)).toBe("var(--status-crit)");
    expect(mapDriveTemperatureColor(45, custom)).toBe("var(--status-warn)");
    expect(mapDriveTemperatureColor(55, custom)).toBe("var(--status-crit)");

    expect(mapTemperatureColor(Number.NaN, "cpu")).toBe("var(--status-ok)");
    expect(mapTemperatureColor(Number.POSITIVE_INFINITY, "gpu")).toBe("var(--status-ok)");
    expect(mapDriveTemperatureColor(Number.NaN)).toBe("var(--status-ok)");
  });
});
