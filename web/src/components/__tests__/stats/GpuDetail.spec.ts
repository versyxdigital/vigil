import { describe, it, expect, vi } from "vitest";
import { mount } from "@vue/test-utils";
import * as colorMap from "@/utilities/color-map";
import GpuDetail from "../../stats/GpuDetail.vue";

describe("GpuDetail", () => {
  const detail = {
    name: "NVIDIA GeForce RTX 3070",
    usage: 23.8,
    temp: 54,
    mem: { total: 8, used: 2.6, free: 5.4, percent: 32.5 },
  };

  it("shows how busy the card is, its model, memory and temperature", () => {
    const testSubject = mount(GpuDetail, { props: { detail } });
    const text = testSubject.text();
    expect(text).toContain("23.8%");
    // The maker is left to the tooltip, which has the whole name.
    expect(text).toContain("MODELGeForce RTX 3070");
    expect(testSubject.find(".row-name").attributes("title")).toBe(detail.name);
    expect(text).toContain("VRAM2.6 / 8.0 GiB");
    expect(text).toContain("TEMP54.0°C");
  });

  it("shows n/a for a card whose driver gives no temperature", () => {
    const testSubject = mount(GpuDetail, { props: { detail: { ...detail, temp: 0 } } });
    expect(testSubject.text()).toContain("TEMPn/a");
  });

  it("shows a small card's memory in MiB", () => {
    const testSubject = mount(GpuDetail, {
      props: { detail: { ...detail, mem: { total: 0.5, used: 0.25, free: 0.25, percent: 50 } } },
    });
    expect(testSubject.text()).toContain("VRAM256.0 / 512.0 MiB");
  });

  it("shows a GPU switcher only when multiple GPUs are present", async () => {
    const single = mount(GpuDetail, { props: { detail, gpus: [detail], selectedIndex: 0 } });
    expect(single.find(".gpu-switcher").exists()).toBe(false);

    const secondary = { ...detail, name: "Intel UHD Graphics 770", usage: 4.0 };
    const multi = mount(GpuDetail, {
      props: { detail, gpus: [detail, secondary], selectedIndex: 0 },
    });
    const pills = multi.findAll(".gpu-pill");
    expect(pills).toHaveLength(2);
    await pills[1].trigger("click");
    expect(multi.emitted("select")).toEqual([[1]]);
  });

  it("shows optional power and fan rows only when reported", () => {
    expect(mount(GpuDetail, { props: { detail } }).text()).not.toContain("POWER");
    const both = mount(GpuDetail, {
      props: { detail: { ...detail, power_watts: 142.4, fan_rpm: 1450 } },
    });
    expect(both.text()).toContain("POWER / FAN142 W · 1450 RPM");
    const fanOnly = mount(GpuDetail, {
      props: { detail: { ...detail, fan_rpm: 1200 } },
    });
    expect(fanOnly.text()).toContain("FAN1200 RPM");
  });

  it("colours GPU temperature using configured tempThresholds", () => {
    const spy = vi.spyOn(colorMap, "mapTemperatureColor");
    mount(GpuDetail, { props: { detail: { ...detail, temp: 74 } } });
    expect(spy).toHaveBeenLastCalledWith(74, "gpu", undefined);
    expect(spy.mock.results.at(-1)?.value).toBe("var(--status-ok)");

    const custom = { gpu: { warning: 65, critical: 74 } };
    mount(GpuDetail, {
      props: {
        detail: { ...detail, temp: 74 },
        tempThresholds: custom,
      },
    });
    expect(spy).toHaveBeenLastCalledWith(74, "gpu", custom);
    expect(spy.mock.results.at(-1)?.value).toBe("var(--status-crit)");
    spy.mockRestore();
  });

  it("displays Fahrenheit when tempUnit is 'f' while evaluating bands in Celsius", () => {
    const spy = vi.spyOn(colorMap, "mapTemperatureColor");
    const wrapper = mount(GpuDetail, {
      props: {
        detail: { ...detail, temp: 85 },
        tempUnit: "f",
      },
    });
    expect(wrapper.text()).toContain("TEMP185.0°F");
    expect(spy).toHaveBeenLastCalledWith(85, "gpu", undefined);
    expect(spy.mock.results.at(-1)?.value).toBe("var(--status-warn)");
    spy.mockRestore();
  });
});
