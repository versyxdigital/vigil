import type { RealtimeDataPoint } from "@/interfaces/ChartRegistry";

/** Sampling cadence inside live line charts: 500 ms for short windows,
 *  1 s for multi-minute windows so 15-minute paths stay compact and smooth. */
export function sampleIntervalMs(windowMs: number): number {
  return windowMs > 60_000 ? 1_000 : 500;
}

/** Minimum interval between SVG path redraws on long windows where a 30 FPS
 *  scroll moves less than a hundredth of a pixel per frame. Returns 0 on
 *  short windows (<= 60 s) so 30s / 1m charts keep full 30 FPS glide. */
export function renderMinStepMs(windowMs: number, width: number): number {
  if (windowMs <= 60_000) return 0;
  const pxStep = windowMs / Math.max(width * 2, 1);
  return Math.min(1_000, Math.max(250, Math.floor(pxStep)));
}

/** Wall-clock spacing between x-axis ticks for the chosen time window and
 *  plot width. */
export function tickStepMs(windowMs: number, width: number): number {
  const narrow = width < 320;
  if (windowMs <= 30_000) return narrow ? 10_000 : 5_000;
  if (windowMs <= 60_000) return narrow ? 20_000 : 15_000;
  if (windowMs <= 300_000) return narrow ? 120_000 : 60_000;
  return narrow ? 300_000 : 180_000;
}

/** Tick label format: omit seconds on 5m / 15m spans so labels don't crowd. */
export function tickFormatSpec(windowMs: number): string {
  return windowMs >= 300_000 ? "%H:%M" : "%H:%M:%S";
}

/** Zips parallel timestamp and value arrays into chart points. */
export function zipSeries(tsMs: number[], values: number[]): RealtimeDataPoint[] {
  const len = Math.min(tsMs.length, values.length);
  const out: RealtimeDataPoint[] = new Array(len);
  for (let i = 0; i < len; i++) {
    out[i] = { time: tsMs[i], value: values[i] };
  }
  return out;
}

/** Builds a chart's initial point buffer from historical samples within the
 *  active window, dropping future, non-finite, or out-of-order entries. */
export function seedSeries(
  points: RealtimeDataPoint[] | undefined,
  now: number,
  windowMs: number,
  sampleMs: number,
): RealtimeDataPoint[] {
  if (!points || points.length === 0) return [];
  const cutoff = now - (windowMs + sampleMs * 4);
  const out: RealtimeDataPoint[] = [];
  for (const point of points) {
    if (
      Number.isFinite(point.time) &&
      Number.isFinite(point.value) &&
      point.time >= cutoff &&
      point.time <= now
    ) {
      const prev = out[out.length - 1];
      if (prev && point.time <= prev.time) {
        prev.value = point.value;
      } else {
        out.push({ time: point.time, value: point.value });
      }
    }
  }
  return out;
}

/** Appends a sample or updates the tail point in place when timestamps match,
 *  avoiding duplicate zero-width x-values in ``d3.curveMonotoneX``. */
export function pushOrUpdateSample(
  series: RealtimeDataPoint[],
  time: number,
  value: number,
  cutoff: number,
) {
  const safeValue = Number.isFinite(value) ? value : 0;
  const last = series[series.length - 1];
  if (last && last.time >= time) {
    last.value = safeValue;
  } else {
    series.push({ time, value: safeValue });
  }
  while (series.length > 0 && series[0].time < cutoff) series.shift();
}

/** Downsamples long series to at most ``maxVertices`` using min/max buckets
 *  so spikes stay sharp while SVG path complexity stays bounded by width. */
export function decimatePoints(
  points: RealtimeDataPoint[],
  maxVertices: number,
): RealtimeDataPoint[] {
  if (maxVertices < 4 || points.length <= maxVertices) return points;
  const buckets = Math.max(1, Math.floor((maxVertices - 2) / 2));
  const inner = points.length - 2;
  const step = inner / buckets;
  const out: RealtimeDataPoint[] = [points[0]];

  for (let b = 0; b < buckets; b++) {
    const start = 1 + Math.floor(b * step);
    const end = Math.min(points.length - 1, 1 + Math.floor((b + 1) * step));
    if (start >= end) continue;
    let minIdx = start;
    let maxIdx = start;
    for (let i = start + 1; i < end; i++) {
      if (points[i].value < points[minIdx].value) minIdx = i;
      if (points[i].value > points[maxIdx].value) maxIdx = i;
    }
    if (minIdx === maxIdx) {
      out.push(points[minIdx]);
    } else if (minIdx < maxIdx) {
      out.push(points[minIdx], points[maxIdx]);
    } else {
      out.push(points[maxIdx], points[minIdx]);
    }
  }

  out.push(points[points.length - 1]);
  return out;
}

/** Zips parallel timestamp and nullable value arrays, omitting missing entries
 *  so thermal or optional GPU charts never plot bogus zeros. */
export function zipNullableSeries(
  tsMs: number[],
  values: Array<number | null>,
): RealtimeDataPoint[] {
  const len = Math.min(tsMs.length, values.length);
  const out: RealtimeDataPoint[] = [];
  for (let i = 0; i < len; i++) {
    const v = values[i];
    if (typeof v === "number" && Number.isFinite(v)) {
      out.push({ time: tsMs[i], value: v });
    }
  }
  return out;
}

/** Finds the point in a time-ordered series closest to ``targetTime`` using
 *  binary search. Returns ``null`` when the series is empty. */
export function nearestPoint(
  points: RealtimeDataPoint[],
  targetTime: number,
): RealtimeDataPoint | null {
  const len = points.length;
  if (len === 0 || !Number.isFinite(targetTime)) return null;
  if (targetTime <= points[0].time) return points[0];
  if (targetTime >= points[len - 1].time) return points[len - 1];
  let lo = 0;
  let hi = len - 1;
  while (lo + 1 < hi) {
    const mid = (lo + hi) >>> 1;
    if (points[mid].time <= targetTime) lo = mid;
    else hi = mid;
  }
  return Math.abs(targetTime - points[lo].time) <= Math.abs(points[hi].time - targetTime)
    ? points[lo]
    : points[hi];
}

export interface WindowSummary {
  avg: number;
  peak: number;
  count: number;
}

/** Computes mean and peak over points inside ``[visibleStart, visibleEnd]``
 *  in a single pass with zero allocations. */
export function windowSummary(
  points: RealtimeDataPoint[],
  visibleStart: number,
  visibleEnd: number,
): WindowSummary | null {
  let sum = 0;
  let peak = -Infinity;
  let count = 0;
  for (let i = 0; i < points.length; i++) {
    const p = points[i];
    if (p.time < visibleStart || p.time > visibleEnd || !Number.isFinite(p.value)) continue;
    sum += p.value;
    if (p.value > peak) peak = p.value;
    count++;
  }
  if (count === 0) return null;
  return { avg: sum / count, peak, count };
}

/** Formats a Unix millisecond timestamp as local ``HH:MM:SS`` for hover tooltips. */
export function formatHoverTime(ms: number): string {
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}
