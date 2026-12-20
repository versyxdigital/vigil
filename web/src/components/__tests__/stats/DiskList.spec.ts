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
});
