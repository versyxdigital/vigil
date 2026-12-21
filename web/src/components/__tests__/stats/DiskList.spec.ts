import { describe, it, expect } from "vitest";
import { mount } from "@vue/test-utils";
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
});
