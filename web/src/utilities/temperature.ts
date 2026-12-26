export type TempUnit = "c" | "f";

export function isTempUnit(value: unknown): value is TempUnit {
  return value === "c" || value === "f";
}

/** Converts a canonical Celsius reading into the requested display unit. */
export function convertTemp(celsius: number, unit: TempUnit = "c"): number {
  if (!Number.isFinite(celsius)) return celsius;
  return unit === "f" ? (celsius * 9) / 5 + 32 : celsius;
}

/** Display symbol for the requested temperature unit. */
export function tempUnitSymbol(unit: TempUnit = "c"): "°C" | "°F" {
  return unit === "f" ? "°F" : "°C";
}

/** Formats only the numeric temperature value in the requested display unit. */
export function formatTempValue(celsius: number, unit: TempUnit = "c", decimals = 0): string {
  if (!Number.isFinite(celsius)) return "–";
  return convertTemp(celsius, unit).toFixed(decimals);
}

/** Formats a temperature with its unit symbol (e.g. ``"54 °C"`` / ``"129 °F"``). */
export function formatTemp(
  celsius: number,
  unit: TempUnit = "c",
  decimals = 0,
  space = true,
): string {
  if (!Number.isFinite(celsius)) return "–";
  const value = convertTemp(celsius, unit).toFixed(decimals);
  const symbol = tempUnitSymbol(unit);
  return space ? `${value} ${symbol}` : `${value}${symbol}`;
}

/** Y-axis domain for live temperature charts (0–105 °C or 30–225 °F). */
export function tempChartRange(unit: TempUnit = "c"): [number, number] {
  return unit === "f" ? [30, 225] : [0, 105];
}
