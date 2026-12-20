import { describe, it, expect } from "vitest";
import { mount } from "@vue/test-utils";
import PlatformDetail from "../../stats/PlatformDetail.vue";

describe("PlatformDetail", () => {
  const testProps = {
    detail: {
      distro: "distribution info",
      kernel: "here is the kernel",
      uptime: "test the uptime pls",
    },
  };

  const getWrapper = () =>
    mount(PlatformDetail, {
      props: testProps,
    });

  it("renders properly", () => {
    const testSubject = getWrapper();

    expect(testSubject.exists()).toBeTruthy();
    expect(testSubject.props()).toEqual(testProps);
    const text = testSubject.text();
    expect(text).toContain(testProps.detail.distro);
    expect(text).toContain(testProps.detail.kernel);
    expect(text).toContain(testProps.detail.uptime);
    expect(text).not.toContain("POWER");
    expect(text).not.toContain("PSI");
  });

  it("shows battery power and Linux PSI when contention is present", () => {
    const wrapper = mount(PlatformDetail, {
      props: {
        ...testProps,
        battery: {
          percent: 76,
          state: "discharging",
          ac_plugged: false,
          time_remaining_mins: 135,
        },
        pressure: {
          cpu_some_avg10: 2.5,
          mem_some_avg10: 0.4,
          mem_full_avg10: 0.1,
          io_some_avg10: 6.0,
          io_full_avg10: 1.2,
        },
      },
    });
    const text = wrapper.text();
    expect(text).toContain("POWER76% · Battery · 2h 15m");
    expect(text).toContain("PSICPU 2.5% · MEM 0.4% · IO 6.0%");
  });

  it("hides PSI when stall averages round to zero and ignores non-finite battery", () => {
    const wrapper = mount(PlatformDetail, {
      props: {
        ...testProps,
        battery: {
          percent: Number.NaN,
          state: "unknown",
          ac_plugged: false,
        },
        pressure: {
          cpu_some_avg10: 0.04,
          mem_some_avg10: 0.01,
          mem_full_avg10: 0,
          io_some_avg10: 0,
          io_full_avg10: 0,
        },
      },
    });
    expect(wrapper.text()).not.toContain("PSI");
    expect(wrapper.text()).not.toContain("POWER");
  });
});
