import { describe, expect, it } from "vitest";
import {
  convertTemp,
  formatTemp,
  formatTempValue,
  isTempUnit,
  tempChartRange,
  tempUnitSymbol,
} from "../temperature";

describe("temperature utility", () => {
  it("recognises valid unit tokens", () => {
    expect(isTempUnit("c")).toBe(true);
    expect(isTempUnit("f")).toBe(true);
    expect(isTempUnit("k")).toBe(false);
    expect(isTempUnit(null)).toBe(false);
  });

  it("converts Celsius to Fahrenheit accurately and guards non-finite readings", () => {
    expect(convertTemp(0, "c")).toBe(0);
    expect(convertTemp(0, "f")).toBe(32);
    expect(convertTemp(100, "f")).toBe(212);
    expect(convertTemp(-40, "f")).toBe(-40);
    expect(convertTemp(54, "f")).toBeCloseTo(129.2, 5);
    expect(Number.isNaN(convertTemp(Number.NaN, "f"))).toBe(true);
  });

  it("formats values, symbols, and chart ranges cleanly", () => {
    expect(tempUnitSymbol("c")).toBe("°C");
    expect(tempUnitSymbol("f")).toBe("°F");
    expect(formatTempValue(25, "c", 1)).toBe("25.0");
    expect(formatTempValue(25, "f", 1)).toBe("77.0");
    expect(formatTempValue(Number.NaN, "f", 1)).toBe("–");
    expect(formatTemp(54, "c", 0)).toBe("54 °C");
    expect(formatTemp(54, "f", 0)).toBe("129 °F");
    expect(formatTemp(54, "f", 0, false)).toBe("129°F");
    expect(formatTemp(Number.POSITIVE_INFINITY, "c", 0)).toBe("–");
    expect(tempChartRange("c")).toEqual([0, 105]);
    expect(tempChartRange("f")).toEqual([30, 225]);
  });
});
