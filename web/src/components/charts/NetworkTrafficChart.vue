<script setup lang="ts">
import * as d3 from "d3";
import { ref, computed, onMounted, onUnmounted, watch } from "vue";
import { useResizeObserver } from "@/utilities/resize-observer";
import { formatRate } from "@/utilities/format-rate";
import { easeToward, frameLoop, type FrameLoop } from "@/utilities/frame-loop";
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
} from "@/utilities/chart-window";
import type { RealtimeDataPoint } from "@/interfaces/ChartRegistry";

const props = withDefaults(
  defineProps<{
    rx: number;
    tx: number;
    windowMs?: number;
    paused?: boolean;
    initialRx?: RealtimeDataPoint[];
    initialTx?: RealtimeDataPoint[];
    getInitialRx?: () => RealtimeDataPoint[];
    getInitialTx?: () => RealtimeDataPoint[];
    seedVersion?: number;
  }>(),
  {
    windowMs: 30_000,
    paused: false,
    seedVersion: 0,
  },
);

const RX_TONE = "var(--accent-ink)";
const TX_TONE = "var(--accent-compare)";

const KB = 1024;
const MB = 1024 * 1024;
const MIN_Y = 64 * KB; // floor so an idle network doesn't render fake spikes

const liveRx = ref(0);
const liveTx = ref(0);
const fmtRx = computed(() => formatRate(liveRx.value));
const fmtTx = computed(() => formatRate(liveTx.value));
const peakText = ref("");

const svgRef = ref<SVGSVGElement | null>(null);
const { resizeRef, resizeState } = useResizeObserver();

const uid = `net-${Math.random().toString(36).slice(2, 9)}`;

let sampleTimerId: number | null = null;
let mountFrameId: number | null = null;
let loop: FrameLoop | null = null;
let rxData: RealtimeDataPoint[] = [];
let txData: RealtimeDataPoint[] = [];
let unmounted = false;
let frozenAt: number | null = null;
let renderAt: ((now: number) => void) | null = null;

const teardown = () => {
  if (mountFrameId !== null) {
    cancelAnimationFrame(mountFrameId);
    mountFrameId = null;
  }
  loop?.stop();
  loop = null;
  if (sampleTimerId !== null) clearInterval(sampleTimerId);
  sampleTimerId = null;
  renderAt = null;
};

const draw = () => {
  teardown();
  if (unmounted || !svgRef.value) return;
  const svg = d3.select(svgRef.value);
  svg.selectAll("*").remove();
  const windowMs = Math.max(5_000, props.windowMs ?? 30_000);
  const sampleMs = sampleIntervalMs(windowMs);
  const seededAt = props.paused ? (frozenAt ?? Date.now()) : Date.now();
  rxData = seedSeries(props.getInitialRx?.() ?? props.initialRx, seededAt, windowMs, sampleMs);
  txData = seedSeries(props.getInitialTx?.() ?? props.initialTx, seededAt, windowMs, sampleMs);

  const margin = { top: 6, bottom: 22, left: 54, right: 10 };
  const width = resizeState.dimensions.width - margin.left - margin.right;
  const height = resizeState.dimensions.height - margin.top - margin.bottom;
  if (width <= 0 || height <= 0) return;

  const defs = svg.append("defs");

  const makeAreaGrad = (id: string, colour: string) => {
    const g = defs
      .append("linearGradient")
      .attr("id", id)
      .attr("x1", "0").attr("y1", "0").attr("x2", "0").attr("y2", "1");
    g.append("stop").attr("offset", "0%").attr("stop-color", colour).attr("stop-opacity", 0.16);
    g.append("stop").attr("offset", "100%").attr("stop-color", colour).attr("stop-opacity", 0);
  };
  makeAreaGrad(`${uid}-rx-area`, RX_TONE);

  defs
    .append("clipPath")
    .attr("id", `${uid}-clip`)
    .append("rect")
    .attr("x", 0).attr("y", 0).attr("width", width).attr("height", height);

  const g = svg
    .append("g")
    .attr("transform", `translate(${margin.left}, ${margin.top})`);

  const timeScale = d3.scaleTime().range([0, width]);
  const valueScale = d3.scaleLinear().domain([0, MIN_Y]).range([height, 0]);

  const line = d3
    .line<RealtimeDataPoint>()
    .curve(d3.curveMonotoneX)
    .x((d) => timeScale(d.time))
    .y((d) => valueScale(d.value));

  const area = d3
    .area<RealtimeDataPoint>()
    .curve(d3.curveMonotoneX)
    .x((d) => timeScale(d.time))
    .y0(height)
    .y1((d) => valueScale(d.value));

  // Y axis with byte-aware tick formatter
  const yAxisG = g.append("g").attr("class", "y axis axis--y rt-axis");

  const fmtAxisVal = (v: d3.NumberValue) => {
    const n = Number(v);
    if (n >= MB) return `${(n / MB).toFixed(n >= 10 * MB ? 0 : 1)} MB/s`;
    if (n >= KB) return `${(n / KB).toFixed(0)} KB/s`;
    return `${n}`;
  };

  const renderYAxis = () => {
    yAxisG.call(
      d3
        .axisLeft(valueScale)
        .ticks(4)
        .tickFormat(fmtAxisVal)
        .tickSizeInner(-width)
        .tickSizeOuter(0)
        .tickPadding(8),
    );
  };
  renderYAxis();

  const xAxisG = g
    .append("g")
    .attr("transform", `translate(0, ${height})`)
    .attr("class", "x axis rt-axis");

  const TICK_STEP_MS = tickStepMs(windowMs, width);
  const TICK_FADE_PX = 32;
  const fmtTick = d3.timeFormat(tickFormatSpec(windowMs));

  const renderXAxis = (now: number) => {
    const startBound = now - windowMs - TICK_STEP_MS;
    const endBound = now + TICK_STEP_MS;
    const ticks: number[] = [];
    let t = Math.ceil(startBound / TICK_STEP_MS) * TICK_STEP_MS;
    for (; t <= endBound; t += TICK_STEP_MS) ticks.push(t);

    const sel = xAxisG
      .selectAll<SVGGElement, number>("g.rt-tick")
      .data(ticks, (d) => String(d));

    sel.exit().remove();

    const enter = sel.enter().append("g").attr("class", "rt-tick");
    enter.append("line").attr("y1", 0).attr("y2", -height);
    enter
      .append("text")
      .attr("y", 14)
      .attr("text-anchor", "middle")
      .attr("dominant-baseline", "hanging");

    const merged = enter.merge(sel);
    merged.attr("transform", (d) => `translate(${timeScale(d)}, 0)`);
    merged.select("text").text((d) => fmtTick(new Date(d)));
    merged.style("opacity", (d) => {
      const x = timeScale(d);
      if (x < TICK_FADE_PX) return Math.max(0, x / TICK_FADE_PX);
      if (x > width - TICK_FADE_PX)
        return Math.max(0, (width - x) / TICK_FADE_PX);
      return 1;
    });
  };

  const paths = g
    .append("g")
    .attr("class", "paths")
    .attr("clip-path", `url(#${uid}-clip)`);

  const rxArea = paths.append("path").attr("fill", `url(#${uid}-rx-area)`);

  const rxLine = paths
    .append("path")
    .attr("fill", "none")
    .attr("stroke", RX_TONE)
    .attr("stroke-width", 2)
    .attr("stroke-linecap", "round")
    .attr("stroke-linejoin", "round");
  const txLine = paths
    .append("path")
    .attr("fill", "none")
    .attr("stroke", TX_TONE)
    .attr("stroke-dasharray", "4 4")
    .attr("stroke-width", 2)
    .attr("stroke-linecap", "round")
    .attr("stroke-linejoin", "round");

  const hoverG = g
    .append("g")
    .attr("class", "chart-crosshair")
    .style("display", "none")
    .style("pointer-events", "none");
  const hoverLine = hoverG
    .append("line")
    .attr("class", "crosshair-line")
    .attr("y1", 0)
    .attr("y2", height);
  const hoverRxDot = hoverG
    .append("circle")
    .attr("r", 3.5)
    .attr("fill", "var(--bg-surface)")
    .attr("stroke", RX_TONE)
    .attr("stroke-width", 2);
  const hoverTxDot = hoverG
    .append("circle")
    .attr("r", 3)
    .attr("fill", "var(--bg-surface)")
    .attr("stroke", TX_TONE)
    .attr("stroke-width", 2);
  const tipG = hoverG.append("g").attr("class", "crosshair-tip");
  const tipBox = tipG
    .append("rect")
    .attr("rx", 4)
    .attr("ry", 4)
    .attr("height", 44)
    .attr("width", 112);
  const tipTime = tipG.append("text").attr("class", "tip-time").attr("x", 7).attr("y", 12);
  const tipRx = tipG.append("text").attr("class", "tip-val").attr("x", 7).attr("y", 25);
  const tipTx = tipG.append("text").attr("class", "tip-val tip-sub").attr("x", 7).attr("y", 38);

  const hitRect = g
    .append("rect")
    .attr("class", "chart-hit")
    .attr("x", 0)
    .attr("y", 0)
    .attr("width", width)
    .attr("height", height)
    .attr("fill", "transparent")
    .style("cursor", "crosshair");

  const minStepMs = renderMinStepMs(windowMs, width);
  const maxVertices = Math.max(120, Math.ceil(width * 1.5));
  let dirty = true;
  let lastDrawAt = -Infinity;

  const updatePeak = (now: number) => {
    const sRx = windowSummary(rxData, now - windowMs, now);
    const sTx = windowSummary(txData, now - windowMs, now);
    const peak = Math.max(sRx?.peak ?? 0, sTx?.peak ?? 0);
    if (!sRx && !sTx) {
      peakText.value = "";
      return;
    }
    const fmt = formatRate(peak);
    peakText.value = `peak ${fmt.value} ${fmt.unit}`;
  };

  const sample = () => {
    if (props.paused) return;
    const now = Date.now();
    const cutoff = now - (windowMs + sampleMs * 4);
    pushOrUpdateSample(rxData, now, props.rx, cutoff);
    pushOrUpdateSample(txData, now, props.tx, cutoff);
    liveRx.value = props.rx;
    liveTx.value = props.tx;
    updatePeak(now);
    dirty = true;
  };

  let lastDomainMax = MIN_Y;
  let renderedAt = 0;

  const renderFrame = (now: number, force = false) => {
    if (!force && minStepMs > 0 && !dirty && now - lastDrawAt < minStepMs) return;
    dirty = false;
    lastDrawAt = now;
    timeScale.domain([now - windowMs, now]);

    const appended = !props.paused && rxData.length > 0 && rxData[rxData.length - 1].time < now - 8;
    if (appended) {
      rxData.push({ time: now, value: props.rx });
      txData.push({ time: now, value: props.tx });
    }

    // Auto-scale Y to the observed window max with a sensible floor.
    const visibleStart = now - windowMs;
    let observedMax = MIN_Y;
    for (const d of rxData) if (d.time >= visibleStart && d.value > observedMax) observedMax = d.value;
    for (const d of txData) if (d.time >= visibleStart && d.value > observedMax) observedMax = d.value;
    const targetMax = observedMax * 1.2;
    // Smooth transitions so the axis doesn't jitter on every sample.
    const newMax = force ? targetMax : easeToward(lastDomainMax, targetMax, now - renderedAt);
    renderedAt = now;
    if (force || Math.abs(newMax - lastDomainMax) / lastDomainMax > 0.005) {
      lastDomainMax = newMax;
      valueScale.domain([0, lastDomainMax]);
      renderYAxis();
    }

    if (rxData.length >= 2) {
      const plottedRx = decimatePoints(rxData, maxVertices);
      rxLine.attr("d", line(plottedRx));
      rxArea.attr("d", area(plottedRx));
    }
    if (txData.length >= 2) {
      const plottedTx = decimatePoints(txData, maxVertices);
      txLine.attr("d", line(plottedTx));
    }

    if (appended) {
      rxData.pop();
      txData.pop();
    }

    renderXAxis(now);
  };

  const render = () => renderFrame(Date.now());
  renderAt = (now: number) => renderFrame(now, true);

  const showHover = (event: MouseEvent) => {
    if (rxData.length === 0 && txData.length === 0) return;
    const [rawX] = d3.pointer(event, hitRect.node() as SVGRectElement);
    const mx = Math.max(0, Math.min(width, rawX));
    const targetTime = timeScale.invert(mx).getTime();
    const pRx = nearestPoint(rxData, targetTime);
    const pTx = nearestPoint(txData, targetTime);
    const anchor = pRx ?? pTx;
    if (!anchor) return;
    const px = timeScale(anchor.time);
    if (px < 0 || px > width) {
      hoverG.style("display", "none");
      return;
    }
    hoverG.style("display", null);
    hoverLine.attr("x1", px).attr("x2", px);
    if (pRx) hoverRxDot.style("display", null).attr("cx", px).attr("cy", valueScale(pRx.value));
    else hoverRxDot.style("display", "none");
    if (pTx) hoverTxDot.style("display", null).attr("cx", px).attr("cy", valueScale(pTx.value));
    else hoverTxDot.style("display", "none");

    const fRx = formatRate(pRx?.value ?? 0);
    const fTx = formatRate(pTx?.value ?? 0);
    const timeStr = formatHoverTime(anchor.time);
    const rxStr = `↓ ${fRx.value} ${fRx.unit}`;
    const txStr = `↑ ${fTx.value} ${fTx.unit}`;
    tipTime.text(timeStr);
    tipRx.text(rxStr);
    tipTx.text(txStr);
    const maxLen = Math.max(timeStr.length, rxStr.length, txStr.length);
    const boxW = Math.max(88, maxLen * 6.5 + 14);
    tipBox.attr("width", boxW);
    const tx = px + boxW + 10 > width ? Math.max(2, px - boxW - 8) : px + 8;
    const py = valueScale(Math.max(pRx?.value ?? 0, pTx?.value ?? 0));
    const ty = Math.max(4, Math.min(height - 48, py - 22));
    tipG.attr("transform", `translate(${tx}, ${ty})`);
  };

  hitRect
    .on("mousemove", showHover)
    .on("mouseleave", () => {
      hoverG.style("display", "none");
    });

  if (props.paused) {
    liveRx.value = rxData.length > 0 ? rxData[rxData.length - 1].value : props.rx;
    liveTx.value = txData.length > 0 ? txData[txData.length - 1].value : props.tx;
    updatePeak(seededAt);
    renderFrame(seededAt, true);
  } else {
    sample();
    renderFrame(Date.now(), true);
    sampleTimerId = window.setInterval(sample, sampleMs);
    loop = frameLoop(svgRef.value!, render);
  }
};

onMounted(() => {
  mountFrameId = requestAnimationFrame(() => {
    mountFrameId = null;
    draw();
  });
});

watch(
  () => [resizeState.dimensions.width, resizeState.dimensions.height, props.windowMs, props.seedVersion],
  () => draw(),
);

watch(
  () => props.paused,
  (paused) => {
    if (paused) {
      frozenAt = Date.now();
      loop?.stop();
      loop = null;
      if (sampleTimerId !== null) clearInterval(sampleTimerId);
      sampleTimerId = null;
      renderAt?.(frozenAt);
    } else {
      frozenAt = null;
      draw();
    }
  },
);

onUnmounted(() => {
  unmounted = true;
  teardown();
});
</script>

<template>
  <div class="net-chart-wrapper">
    <div class="net-header">
      <div class="net-readout">
        <span
          class="net-readout-row"
          :style="{ color: RX_TONE }"
        >
          <font-awesome-icon icon="fa-solid fa-arrow-down" class="arrow" aria-hidden="true" />
          <span class="label">IN</span>
          <span class="value">{{ fmtRx.value }}</span>
          <span class="unit">{{ fmtRx.unit }}</span>
        </span>
        <span
          class="net-readout-row"
          :style="{ color: TX_TONE }"
        >
          <font-awesome-icon icon="fa-solid fa-arrow-up" class="arrow" aria-hidden="true" />
          <span class="label">OUT</span>
          <span class="value">{{ fmtTx.value }}</span>
          <span class="unit">{{ fmtTx.unit }}</span>
        </span>
      </div>
      <div v-if="peakText" class="net-meta-row">
        <span class="chart-stats">{{ peakText }}</span>
      </div>
    </div>
    <div class="chart-canvas" ref="resizeRef">
      <svg ref="svgRef"></svg>
    </div>
  </div>
</template>

<style scoped>
.net-chart-wrapper {
  display: flex;
  flex-direction: column;
  width: 100%;
  height: 100%;
  min-height: 180px;
}
.net-header {
  display: flex;
  flex-direction: column;
  gap: 0.2rem;
  padding: 0.4rem 0.75rem 0.1rem;
  pointer-events: none;
}
.chart-canvas {
  position: relative;
  flex: 1 1 auto;
  width: 100%;
  min-height: 118px;
}
.chart-canvas > svg {
  height: 100%;
  width: 100%;
  display: block;
  overflow: visible;
}

.net-readout {
  display: flex;
  flex-direction: column;
  gap: 0.2rem;
  align-items: flex-end;
  font-family: "Lato", system-ui, sans-serif;
  font-weight: 200;
  letter-spacing: -0.01em;
  line-height: 1;
}
.net-readout-row {
  display: inline-flex;
  align-items: baseline;
  gap: 0.4rem;
  font-size: 1.05rem;
  white-space: nowrap;
}
.net-readout-row .arrow {
  font-size: 0.72rem;
  align-self: center;
}
.net-readout-row .label {
  font-size: 0.62rem;
  font-weight: 700;
  letter-spacing: 0.12em;
  align-self: center;
}
.net-readout-row .value { font-variant-numeric: tabular-nums; }
.net-readout-row .unit {
  font-size: 0.62rem;
  font-weight: 400;
  opacity: 0.7;
  letter-spacing: 0.06em;
}
.net-meta-row {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  min-height: 13px;
}
.chart-stats {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 9.5px;
  color: var(--text-dim);
  font-variant-numeric: tabular-nums;
  letter-spacing: 0.03em;
  white-space: nowrap;
}
:deep(.crosshair-line) {
  stroke: var(--text-muted);
  stroke-width: 1;
  stroke-dasharray: 2 3;
  opacity: 0.75;
}
:deep(.crosshair-tip rect) {
  fill: var(--bg-surface);
  stroke: var(--border-default);
  stroke-width: 1;
  opacity: 0.96;
}
:deep(.crosshair-tip .tip-time) {
  fill: var(--text-muted);
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 9px;
}
:deep(.crosshair-tip .tip-val) {
  fill: var(--text-primary);
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 9.5px;
  font-weight: 600;
}
:deep(.crosshair-tip .tip-sub) {
  fill: var(--accent-compare);
}

:deep(.rt-axis path.domain) { stroke: none; }
:deep(.rt-axis line) {
  stroke: var(--border-default);
  stroke-dasharray: 2 4;
  shape-rendering: crispEdges;
}
:deep(.rt-axis text) {
  fill: var(--text-muted);
  font-family: "Lato", system-ui, sans-serif;
  font-size: 10px;
  letter-spacing: 0.04em;
}

body[data-theme="dark"] .net-chart-wrapper :deep(.rt-axis line) {
  stroke: var(--border-default);
}
body[data-theme="dark"] .net-chart-wrapper :deep(.rt-axis text) {
  fill: var(--text-muted);
}
</style>
