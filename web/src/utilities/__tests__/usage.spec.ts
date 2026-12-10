import { describe, expect, it } from "vitest";
import { usageBand } from "../usage";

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
