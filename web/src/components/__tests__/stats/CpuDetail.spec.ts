import { describe, it, expect } from "vitest";
import { mount } from "@vue/test-utils";
import CpuDetail from "../../stats/CpuDetail.vue";

describe("CpuDetail", () => {
  const testProps = {
    detail: {
      temp: 25,
      usage: 15,
      freq: 1500,
      cores: 4,
    },
  };

  const getWrapper = () =>
    mount(CpuDetail, {
      props: testProps,
      global: { stubs: { "font-awesome-icon": true } },
    });

  it("renders properly", () => {
    const testSubject = getWrapper();

    expect(testSubject.exists()).toBeTruthy();
    expect(testSubject.props()).toEqual(testProps);
    const text = testSubject.text();
    expect(text).toContain(`${testProps.detail.usage}%`);
    expect(text).toContain(`${testProps.detail.freq} MHz`);
    expect(text).toContain(`${testProps.detail.cores} vCPU`);
    expect(text).toContain("TEMP25.0°C");
  });

  it("names the processor when the collector says what it is", () => {
    expect(getWrapper().text()).not.toContain("MODEL");
    const testSubject = mount(CpuDetail, {
      props: { detail: { ...testProps.detail, name: "Intel Core i7-11700" } },
      global: { stubs: { "font-awesome-icon": true } },
    });
    expect(testSubject.text()).toContain("MODELIntel Core i7-11700");
  });

  it("shows n/a without a temperature sensor", () => {
    const testSubject = mount(CpuDetail, {
      props: { detail: { ...testProps.detail, temp: 0 } },
      global: { stubs: { "font-awesome-icon": true } },
    });
    expect(testSubject.text()).toContain("TEMPn/a");
  });

  it("expands per-core bars when toggled", async () => {
    const testSubject = mount(CpuDetail, {
      props: { detail: { ...testProps.detail, per_core: [12.5, 88.0, 4.0, 95.0] } },
      global: { stubs: { "font-awesome-icon": true } },
    });
    expect(testSubject.find(".core-grid").exists()).toBe(false);
    await testSubject.find(".cores-toggle").trigger("click");
    const cells = testSubject.findAll(".core-cell");
    expect(cells).toHaveLength(4);
    expect(cells[0].text()).toContain("C0");
    expect(cells[0].text()).toContain("13%");
    expect(cells[3].classes()).toContain("usage-critical");
  });

  it("shows physical/logical core split and temperature source tooltip when provided", () => {
    const testSubject = mount(CpuDetail, {
      props: {
        detail: {
          ...testProps.detail,
          cores: 16,
          physical_cores: 8,
          temp_source: "HWiNFO",
        },
      },
      global: { stubs: { "font-awesome-icon": true } },
    });
    expect(testSubject.text()).toContain("8C / 16T");
    expect(testSubject.html()).toContain('title="Source: HWiNFO"');
  });
});
