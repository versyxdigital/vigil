import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { useSystemStore } from "@/stores/system";
import CompactDashboard from "../../compact/CompactDashboard.vue";

function stubProbesFetch() {
  vi.stubGlobal(
    "fetch",
    vi.fn().mockResolvedValue(
      new Response(JSON.stringify({ probes: [] }), {
        status: 200,
        headers: { "content-type": "application/json" },
      }),
    ),
  );
}

function seedSystem(withDetails = true) {
  const system = useSystemStore();
  system.live = true;
  system.data = {
    platform: { distro: "Windows 11 Pro", kernel: "10.0.26200", uptime: "1 day, 2 hrs" },
    cpu: {
      name: "Intel Core i7-11700",
      freq: 3600,
      temp: 48,
      usage: 34.2,
      cores: 4,
      per_core: withDetails ? [12.0, 84.0, 96.5, 4.0] : undefined,
    },
    mem: { total: 32, used: 16, free: 16, percent: 50 },
    disk: { total: 500, used: 250, free: 250, percent: 50 },
    disks: [],
    disk_io: { read_bytes_per_sec: 0, write_bytes_per_sec: 0, read_iops: 0, write_iops: 0 },
    network: { rx_bytes_per_sec: 900_000, tx_bytes_per_sec: 120_000 },
    network_interfaces: withDetails
      ? [
          {
            name: "Ethernet",
            rx_bytes_per_sec: 850_000,
            tx_bytes_per_sec: 110_000,
            speed_mbps: 2500,
            error_in: 0,
            error_out: 0,
            dropin: 0,
            dropout: 0,
          },
          {
            name: "Tailscale",
            rx_bytes_per_sec: 50_000,
            tx_bytes_per_sec: 10_000,
            error_in: 1,
            error_out: 0,
            dropin: 2,
            dropout: 0,
          },
        ]
      : [],
    processes: [],
    processes_by_cpu: [],
  } as unknown as typeof system.data;
  system.realtime = {
    ...system.realtime,
    cpu: system.data.cpu,
    mem: system.data.mem,
    disk: system.data.disk,
    disk_io: system.data.disk_io,
    network: system.data.network,
    network_interfaces: system.data.network_interfaces,
  };
}

describe("CompactDashboard drawers", () => {
  beforeEach(() => {
    window.localStorage.clear();
    stubProbesFetch();
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    window.localStorage.clear();
    setActivePinia(undefined);
  });

  it("toggles per-core CPU and network interface drawers and persists them in localStorage", async () => {
    const pinia = createPinia();
    setActivePinia(pinia);
    seedSystem(true);

    const wrapper = mount(CompactDashboard, {
      global: { plugins: [pinia], stubs: ["FontAwesomeIcon", "SparkLine"] },
    });

    // Collapsed by default: zero core cells or interface rows rendered.
    expect(wrapper.findAll(".core-cell")).toHaveLength(0);
    expect(wrapper.findAll(".iface-row")).toHaveLength(0);

    // Expand CPU per-core grid.
    const cpuButton = wrapper.find('button[aria-label="Show per-core CPU usage"]');
    expect(cpuButton.exists()).toBe(true);
    await cpuButton.trigger("click");

    const cells = wrapper.findAll(".core-cell");
    expect(cells).toHaveLength(4);
    expect(cells[0].text()).toContain("C0");
    expect(cells[0].text()).toContain("12%");
    expect(cells[1].classes()).toContain("usage-warning");
    expect(cells[2].classes()).toContain("usage-critical");
    expect(window.localStorage.getItem("vigil:compact-cpu-cores-open")).toBe("1");

    // Expand Network interfaces list.
    const netButton = wrapper.find('button[aria-label="Show network interfaces"]');
    expect(netButton.exists()).toBe(true);
    expect(netButton.text()).toContain("2 adapters");
    await netButton.trigger("click");

    const ifaces = wrapper.findAll(".iface-row");
    expect(ifaces).toHaveLength(2);
    expect(ifaces[0].text()).toContain("Ethernet");
    expect(ifaces[0].text()).toContain("2.5 Gbps");
    expect(ifaces[1].text()).toContain("Tailscale");
    expect(ifaces[1].text()).toContain("2 drop · 1 err");
    expect(window.localStorage.getItem("vigil:compact-net-interfaces-open")).toBe("1");
    wrapper.unmount();

    // Remount restores both expanded drawers automatically from localStorage.
    const restored = mount(CompactDashboard, {
      global: { plugins: [pinia], stubs: ["FontAwesomeIcon", "SparkLine"] },
    });
    expect(restored.findAll(".core-cell")).toHaveLength(4);
    expect(restored.findAll(".iface-row")).toHaveLength(2);
    restored.unmount();
  });

  it("hides expand buttons when per-core CPU or network interfaces are unavailable", () => {
    const pinia = createPinia();
    setActivePinia(pinia);
    seedSystem(false);

    const wrapper = mount(CompactDashboard, {
      global: { plugins: [pinia], stubs: ["FontAwesomeIcon", "SparkLine"] },
    });

    expect(wrapper.find('button[aria-label="Show per-core CPU usage"]').exists()).toBe(false);
    expect(wrapper.find('button[aria-label="Show network interfaces"]').exists()).toBe(false);
    wrapper.unmount();
  });

  it("formats CPU, GPU, and drive temperatures in Fahrenheit when tempUnit store is 'f'", async () => {
    const { useTempUnitStore } = await import("@/stores/tempUnit");
    const pinia = createPinia();
    setActivePinia(pinia);
    seedSystem(false);
    const system = useSystemStore();
    system.realtime.gpu = {
      name: "NVIDIA GeForce RTX 3070",
      usage: 30,
      temp: 60,
      mem: { total: 8, used: 2, free: 6, percent: 25 },
    };
    system.realtime.disks = [
      {
        device: "C:\\",
        mountpoint: "C:\\",
        fstype: "NTFS",
        total: 500,
        used: 200,
        free: 300,
        percent: 40,
        temp: 40,
      },
    ];
    const tempUnit = useTempUnitStore();
    tempUnit.set("f");

    const wrapper = mount(CompactDashboard, {
      global: { plugins: [pinia], stubs: ["FontAwesomeIcon", "SparkLine"] },
    });

    expect(wrapper.text()).toContain("118 °F");
    expect(wrapper.text()).toContain("140 °F");
    expect(wrapper.text()).toContain("104 °F");
    wrapper.unmount();
  });
});
