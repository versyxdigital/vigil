import { describe, it, expect, vi } from "vitest";
import { mount } from "@vue/test-utils";
import * as colorMap from "@/utilities/color-map";
import DiskList from "../../stats/DiskList.vue";

describe("DiskList", () => {
  it("shows drive temperatures only when reported", () => {
    const wrapper = mount(DiskList, {
      props: {
        disks: [
          {
            device: "C:\\",
            mountpoint: "C:\\",
            fstype: "NTFS",
            total: 500,
            used: 200,
            free: 300,
            percent: 40,
            temp: 39,
          },
          {
            device: "D:\\",
            mountpoint: "D:\\",
            fstype: "NTFS",
            total: 1000,
            used: 500,
            free: 500,
            percent: 50,
          },
        ],
      },
    });
    const temps = wrapper.findAll(".disk-temp");
    expect(temps).toHaveLength(1);
    expect(temps[0].text()).toBe("39 °C");
  });

  it("shows I/O saturation and await badge when drive busy% is active", () => {
    const wrapper = mount(DiskList, {
      props: {
        disks: [
          {
            device: "C:\\",
            mountpoint: "C:\\",
            fstype: "NTFS",
            total: 500,
            used: 200,
            free: 300,
            percent: 40,
            io: {
              read_bytes_per_sec: 1024,
              write_bytes_per_sec: 2048,
              read_iops: 5,
              write_iops: 10,
              busy_percent: 82.4,
              avg_await_ms: 4.2,
              queue_depth: 3,
            },
          },
        ],
      },
    });
    const badge = wrapper.find(".disk-io-badge");
    expect(badge.exists()).toBe(true);
    expect(badge.text()).toBe("82% busy · 4.2 ms");
    expect(badge.classes()).toContain("io-warning");
  });

  it("colours drive temperatures using configured tempThresholds", () => {
    const spy = vi.spyOn(colorMap, "mapDriveTemperatureColor");
    const disk = {
      device: "C:\\",
      mountpoint: "C:\\",
      fstype: "NTFS",
      total: 500,
      used: 200,
      free: 300,
      percent: 40,
      temp: 50,
    };
    mount(DiskList, { props: { disks: [disk] } });
    expect(spy).toHaveBeenLastCalledWith(50, undefined);
    expect(spy.mock.results.at(-1)?.value).toBe("var(--status-ok)");

    const custom = { disk: { warning: 48, critical: 55 } };
    mount(DiskList, {
      props: {
        disks: [disk],
        tempThresholds: custom,
      },
    });
    expect(spy).toHaveBeenLastCalledWith(50, custom);
    expect(spy.mock.results.at(-1)?.value).toBe("var(--status-warn)");
    spy.mockRestore();
  });

  it("displays Fahrenheit drive temperatures while keeping Celsius thresholds", () => {
    const spy = vi.spyOn(colorMap, "mapDriveTemperatureColor");
    const wrapper = mount(DiskList, {
      props: {
        disks: [
          {
            device: "C:\\",
            mountpoint: "C:\\",
            fstype: "NTFS",
            total: 500,
            used: 200,
            free: 300,
            percent: 40,
            temp: 58,
          },
        ],
        tempUnit: "f",
      },
    });
    expect(wrapper.find(".disk-temp").text()).toBe("136 °F");
    expect(spy).toHaveBeenLastCalledWith(58, undefined);
    expect(spy.mock.results.at(-1)?.value).toBe("var(--status-warn)");
    spy.mockRestore();
  });
});
