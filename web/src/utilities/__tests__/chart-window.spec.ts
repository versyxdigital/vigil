import { describe, expect, it } from "vitest";
import {
  decimatePoints,
  formatHoverTime,
  nearestPoint,
  pushOrUpdateSample,
  renderMinStepMs,
  sampleIntervalMs,
  seedSeries,
  tickFormatSpec,
  tickStepMs,
  windowSummary,
  zipNullableSeries,
  zipSeries,
} from "../chart-window";

describe("chart-window helpers", () => {
  it("picks tighter sampling for short windows and 1s sampling for multi-minute spans", () => {
    expect(sampleIntervalMs(30_000)).toBe(500);
    expect(sampleIntervalMs(60_000)).toBe(500);
    expect(sampleIntervalMs(300_000)).toBe(1_000);
    expect(sampleIntervalMs(900_000)).toBe(1_000);

    expect(renderMinStepMs(30_000, 300)).toBe(0);
    expect(renderMinStepMs(60_000, 300)).toBe(0);
    expect(renderMinStepMs(300_000, 300)).toBeGreaterThanOrEqual(250);
    expect(renderMinStepMs(900_000, 300)).toBe(1_000);
  });

  it("scales x-axis tick steps and label formats by window and width", () => {
    expect(tickStepMs(30_000, 400)).toBe(5_000);
    expect(tickStepMs(30_000, 240)).toBe(10_000);
    expect(tickStepMs(60_000, 400)).toBe(15_000);
    expect(tickStepMs(300_000, 400)).toBe(60_000);
    expect(tickStepMs(900_000, 400)).toBe(180_000);
    expect(tickStepMs(900_000, 240)).toBe(300_000);

    expect(tickFormatSpec(30_000)).toBe("%H:%M:%S");
    expect(tickFormatSpec(60_000)).toBe("%H:%M:%S");
    expect(tickFormatSpec(300_000)).toBe("%H:%M");
    expect(tickFormatSpec(900_000)).toBe("%H:%M");
  });

  it("filters seeded points to the active window and drops non-finite or future entries", () => {
    const now = 1_700_000_060_000;
    const points = [
      { time: now - 40_000, value: 10 }, // too old for 30s + 2s
      { time: now - 31_000, value: 20 }, // inside buffer
      { time: now - 10_000, value: Number.NaN }, // non-finite
      { time: now - 5_000, value: 45 }, // valid
      { time: now - 5_000, value: 50 }, // duplicate timestamp -> updates tail
      { time: now + 5_000, value: 99 }, // future
    ];

    expect(seedSeries(points, now, 30_000, 500)).toEqual([
      { time: now - 31_000, value: 20 },
      { time: now - 5_000, value: 50 },
    ]);
    expect(seedSeries(undefined, now, 30_000, 500)).toEqual([]);
    expect(zipSeries([100, 200], [1, 2, 3])).toEqual([
      { time: 100, value: 1 },
      { time: 200, value: 2 },
    ]);
  });

  it("updates same-millisecond samples in place and preserves spikes during decimation", () => {
    const series = [{ time: 1000, value: 10 }];
    pushOrUpdateSample(series, 1000, 25, 0);
    expect(series).toEqual([{ time: 1000, value: 25 }]);
    pushOrUpdateSample(series, 2000, 30, 1500);
    expect(series).toEqual([{ time: 2000, value: 30 }]);

    const dense = Array.from({ length: 900 }, (_, i) => ({
      time: i * 1000,
      value: i === 450 ? 99 : 10,
    }));
    const reduced = decimatePoints(dense, 120);
    expect(reduced.length).toBeLessThanOrEqual(120);
    expect(reduced[0]).toEqual(dense[0]);
    expect(reduced[reduced.length - 1]).toEqual(dense[dense.length - 1]);
    expect(reduced.some((p) => p.value === 99)).toBe(true);
  });

  it("zips nullable series, binary-searches nearest point, and computes window stats", () => {
    expect(zipNullableSeries([1000, 2000, 3000], [42.5, null, 50.0])).toEqual([
      { time: 1000, value: 42.5 },
      { time: 3000, value: 50.0 },
    ]);

    const pts = [
      { time: 1000, value: 10 },
      { time: 2000, value: 40 },
      { time: 4000, value: 25 },
    ];
    expect(nearestPoint([], 1500)).toBeNull();
    expect(nearestPoint(pts, 500)).toEqual(pts[0]);
    expect(nearestPoint(pts, 1400)).toEqual(pts[0]);
    expect(nearestPoint(pts, 1600)).toEqual(pts[1]);
    expect(nearestPoint(pts, 3500)).toEqual(pts[2]);
    expect(nearestPoint(pts, 9000)).toEqual(pts[2]);

    expect(windowSummary(pts, 1500, 4000)).toEqual({ avg: 32.5, peak: 40, count: 2 });
    expect(windowSummary(pts, 5000, 6000)).toBeNull();

    expect(formatHoverTime(new Date(2026, 0, 1, 9, 5, 3).getTime())).toBe("09:05:03");
  });
});
