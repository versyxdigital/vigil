import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { mount } from "@vue/test-utils";
import RealtimeLineChart from "../../charts/RealtimeLineChart.vue";
import NetworkTrafficChart from "../../charts/NetworkTrafficChart.vue";
import DiskIoChart from "../../charts/DiskIoChart.vue";
import BarChart from "../../charts/BarChart.vue";
import PieChart from "../../charts/PieChart.vue";

describe("Chart lifecycle and animations", () => {
  beforeEach(() => {
    vi.useFakeTimers({
      toFake: [
        "setTimeout",
        "clearTimeout",
        "setInterval",
        "clearInterval",
        "requestAnimationFrame",
        "cancelAnimationFrame",
        "performance",
      ],
    });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({
      width: 400,
      height: 220,
      top: 0,
      left: 0,
      bottom: 220,
      right: 400,
      x: 0,
      y: 0,
      toJSON: () => ({}),
    });
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("cancels the initial animation frame when live charts unmount before first draw", () => {
    // ResizeObserver is absent in jsdom by default; charts must mount and
    // unmount cleanly without throwing or leaking timers.
    const rt = mount(RealtimeLineChart, {
      props: { dataPoint: 25, yAxisRange: [0, 100] },
    });
    const net = mount(NetworkTrafficChart, {
      props: { rx: 1024, tx: 512 },
      global: { stubs: ["FontAwesomeIcon"] },
    });
    const dio = mount(DiskIoChart, {
      props: { read: 2048, write: 1024, readIops: 10, writeIops: 5 },
      global: { stubs: ["FontAwesomeIcon"] },
    });

    rt.unmount();
    net.unmount();
    dio.unmount();

    vi.advanceTimersByTime(5_000);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("plays BarChart intro once and does not collapse bars to 0% on live reorders", async () => {
    const wrapper = mount(BarChart, {
      props: {
        id: "procs",
        series: [
          { name: "chrome.exe", color: "#a78bfa", data: [800] },
          { name: "code.exe", color: "#8470b6", data: [400] },
        ],
      },
    });

    // Finish the 800 ms intro tween.
    vi.advanceTimersByTime(1_000);
    await wrapper.vm.$nextTick();

    const widths = () =>
      wrapper.findAll(".bar-fill").map((el) => (el.element as HTMLElement).style.width);
    expect(widths()).toEqual(["100%", "50%"]);

    // Live update swaps order and changes slot #2 — bars must stay full width.
    await wrapper.setProps({
      series: [
        { name: "code.exe", color: "#8470b6", data: [900] },
        { name: "chrome.exe", color: "#a78bfa", data: [450] },
        { name: "rust.exe", color: "#c6b8e8", data: [450] },
      ],
    });
    expect(widths()).toEqual(["100%", "50%", "50%"]);
    expect(vi.getTimerCount()).toBe(0);
    wrapper.unmount();
  });

  it("plays BarChart intro when data first arrives after mounting empty", async () => {
    const wrapper = mount(BarChart, {
      props: { id: "procs", series: [] },
    });
    expect(vi.getTimerCount()).toBe(0);

    await wrapper.setProps({
      series: [{ name: "chrome.exe", color: "#a78bfa", data: [800] }],
    });
    // Intro starts from 0% and finishes at 100%.
    expect((wrapper.find(".bar-fill").element as HTMLElement).style.width).toBe("0%");

    vi.advanceTimersByTime(1_000);
    await wrapper.vm.$nextTick();
    expect((wrapper.find(".bar-fill").element as HTMLElement).style.width).toBe("100%");
    wrapper.unmount();
  });

  it("plays PieChart intro once and does not reset arcs on live updates", async () => {
    const wrapper = mount(PieChart, {
      props: {
        id: "procs-pie",
        series: [
          { name: "chrome.exe", color: "#a78bfa", y: 600 },
          { name: "code.exe", color: "#8470b6", y: 400 },
        ],
      },
    });

    vi.advanceTimersByTime(1_100);
    await wrapper.vm.$nextTick();

    const dashLengths = () =>
      wrapper
        .findAll(".donut-arc")
        .map((el) => parseFloat((el.attributes("stroke-dasharray") ?? "0").split(" ")[0]));
    expect(dashLengths().every((len) => len > 0)).toBe(true);

    // Live update reorders slices and adds another: arcs stay drawn rather than collapsing to 0.
    await wrapper.setProps({
      series: [
        { name: "code.exe", color: "#8470b6", y: 700 },
        { name: "chrome.exe", color: "#a78bfa", y: 200 },
        { name: "node.exe", color: "#c6b8e8", y: 100 },
      ],
    });
    expect(dashLengths().every((len) => len > 0)).toBe(true);
    expect(vi.getTimerCount()).toBe(0);
    wrapper.unmount();
  });

  it("formats BarChart and PieChart as percentages when unit is %", async () => {
    const bar = mount(BarChart, {
      props: {
        id: "cpu-procs",
        unit: "%",
        series: [{ name: "rustc", color: "#a78bfa", data: [24.55] }],
      },
    });
    const pie = mount(PieChart, {
      props: {
        id: "cpu-pie",
        unit: "%",
        series: [{ name: "rustc", color: "#a78bfa", y: 24.55 }],
      },
    });

    vi.advanceTimersByTime(1_100);
    await bar.vm.$nextTick();
    await pie.vm.$nextTick();

    expect(bar.find(".bar-value").text()).toBe("24.6%");
    expect(pie.find(".donut-center-value").text()).toBe("24.6%");

    bar.unmount();
    pie.unmount();
  });

  it("seeds RealtimeLineChart from initialPoints and redraws when timeframe changes", async () => {
    const now = Date.now();
    const wrapper = mount(RealtimeLineChart, {
      props: {
        dataPoint: 40,
        yAxisRange: [0, 100],
        windowMs: 30_000,
        initialPoints: [
          { time: now - 20_000, value: 15 },
          { time: now - 10_000, value: 30 },
        ],
        seedVersion: 1,
      },
    });

    vi.advanceTimersByTime(100);
    await wrapper.vm.$nextTick();
    // Both paths are populated immediately without waiting for two local samples.
    const lineD = wrapper.find(".paths path:nth-child(2)").attributes("d") ?? "";
    expect(lineD.length).toBeGreaterThan(0);

    await wrapper.setProps({ windowMs: 300_000 });
    vi.advanceTimersByTime(100);
    await wrapper.vm.$nextTick();
    expect(wrapper.find(".paths path:nth-child(2)").attributes("d")?.length).toBeGreaterThan(0);

    wrapper.unmount();
  });

  it("freezes timers when paused, supports hover crosshair, and resumes cleanly", async () => {
    const now = Date.now();
    const wrapper = mount(RealtimeLineChart, {
      props: {
        dataPoint: 45,
        yAxisRange: [0, 100],
        unit: "%",
        windowMs: 30_000,
        paused: false,
        initialPoints: [
          { time: now - 20_000, value: 20 },
          { time: now - 10_000, value: 60 },
        ],
      },
    });

    vi.advanceTimersByTime(100);
    await wrapper.vm.$nextTick();
    expect(wrapper.find(".rt-stats").text()).toContain("peak");

    await wrapper.setProps({ paused: true });
    await wrapper.vm.$nextTick();
    expect(vi.getTimerCount()).toBe(0);

    // Hover over the hit surface shows crosshair + tooltip; mouseleave hides it.
    const hit = wrapper.find(".chart-hit");
    await hit.trigger("mousemove", { clientX: 150, clientY: 100 });
    expect(wrapper.find(".chart-crosshair").attributes("style") ?? "").not.toContain("display: none");
    expect(wrapper.find(".tip-val").text()).toContain("%");

    await hit.trigger("mouseleave");
    expect(wrapper.find(".chart-crosshair").attributes("style") ?? "").toContain("display: none");

    await wrapper.setProps({ paused: false });
    await wrapper.vm.$nextTick();
    expect(vi.getTimerCount()).toBeGreaterThan(0);

    wrapper.unmount();
  });

  it("redraws Temps-mode RealtimeLineChart on °C ↔ °F switch (live and paused)", async () => {
    const now = Date.now();
    let unit: "c" | "f" = "c";
    const getSeed = () =>
      unit === "f"
        ? [
            { time: now - 20_000, value: 140 },
            { time: now - 10_000, value: 158 },
          ]
        : [
            { time: now - 20_000, value: 60 },
            { time: now - 10_000, value: 70 },
          ];

    const wrapper = mount(RealtimeLineChart, {
      props: {
        dataPoint: 65,
        yAxisRange: [0, 100],
        unit: "°C",
        decimals: 0,
        windowMs: 30_000,
        paused: false,
        getInitialPoints: getSeed,
      },
    });

    vi.advanceTimersByTime(100);
    await wrapper.vm.$nextTick();
    expect(wrapper.find(".rt-value").text()).toBe("65");
    expect(wrapper.find(".rt-unit").text()).toBe("°C");
    expect(wrapper.find(".rt-stats").text()).toContain("°C");

    // Switch live chart to °F and check converted header, summary, and path.
    unit = "f";
    await wrapper.setProps({
      dataPoint: 149,
      yAxisRange: [30, 225],
      unit: "°F",
    });
    await wrapper.vm.$nextTick();
    expect(wrapper.find(".rt-value").text()).toBe("149");
    expect(wrapper.find(".rt-unit").text()).toBe("°F");
    expect(wrapper.find(".rt-stats").text()).toContain("°F");
    expect(wrapper.find(".paths path:nth-child(2)").attributes("d")?.length).toBeGreaterThan(0);

    // Pause, then switch back to °C — paused redraw must re-seed in °C.
    await wrapper.setProps({ paused: true });
    unit = "c";
    await wrapper.setProps({
      dataPoint: 65,
      yAxisRange: [0, 100],
      unit: "°C",
    });
    await wrapper.vm.$nextTick();
    expect(vi.getTimerCount()).toBe(0);
    expect(wrapper.find(".rt-value").text()).toBe("70");
    expect(wrapper.find(".rt-unit").text()).toBe("°C");
    expect(wrapper.find(".rt-stats").text()).toContain("avg 65 · peak 70 °C");

    wrapper.unmount();
  });

  it("handles missing temperature sensors (null) cleanly in °F without out-of-bounds dots", async () => {
    const wrapper = mount(RealtimeLineChart, {
      props: {
        dataPoint: null,
        yAxisRange: [30, 225],
        unit: "°F",
        decimals: 0,
        windowMs: 30_000,
        paused: false,
      },
    });

    vi.advanceTimersByTime(1_200);
    await wrapper.vm.$nextTick();

    expect(wrapper.find(".rt-value").text()).toBe("n/a");
    expect(wrapper.find(".rt-unit").exists()).toBe(false);
    expect(wrapper.find(".rt-stats").exists()).toBe(false);
    expect(wrapper.find(".paths path:nth-child(2)").attributes("d") ?? "").toBe("");
    // Head halo and head dot stay hidden when no points are plotted.
    const circles = wrapper.findAll("svg > g > circle");
    expect(circles.length).toBe(2);
    for (const c of circles) {
      expect(c.attributes("style") ?? "").toContain("display: none");
    }

    // Even if an extreme reading arrives outside [30, 225], valueScale clamps
    // cy inside the plot area [0, height] rather than drawing over X-axis ticks.
    const now = Date.now();
    await wrapper.setProps({
      dataPoint: 10,
      initialPoints: [
        { time: now - 10_000, value: 10 },
        { time: now - 2_000, value: 10 },
      ],
      seedVersion: 2,
    });
    vi.advanceTimersByTime(100);
    await wrapper.vm.$nextTick();

    const plotHeight = 220 - 8 - 22; // height - margin.top - margin.bottom
    const headDot = wrapper.findAll("svg > g > circle")[1];
    const cy = parseFloat(headDot.attributes("cy") ?? "NaN");
    expect(cy).toBeGreaterThanOrEqual(0);
    expect(cy).toBeLessThanOrEqual(plotHeight);

    wrapper.unmount();
  });
});
