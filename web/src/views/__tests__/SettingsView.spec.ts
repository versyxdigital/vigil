import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import SettingsView from "../SettingsView.vue";
import type { ControlStatus, Settings } from "@/interfaces/Control";

function jsonResponse(body: unknown, status = 200) {
  return Promise.resolve(
    new Response(JSON.stringify(body), {
      status,
      headers: { "content-type": "application/json" },
    }),
  );
}

const mockStatus: ControlStatus = {
  version: "0.4.0",
  serving: true,
  listen: "127.0.0.1:4500",
  url: "http://127.0.0.1:4500",
  address: "localhost",
  port: 4500,
  address_from_cli: false,
  port_from_cli: false,
  error: null,
  connections: { active: 1, max: 20 },
  uptime_secs: 120,
  paths: { settings: "C:\\Vigil\\settings.json", log: "C:\\Vigil\\app.log" },
  log_level_locked: false,
};

function mockSettings(overrides: Partial<Settings> = {}): Settings {
  return {
    logging_enabled: true,
    log_level: "info",
    address: "localhost",
    port_number: 4500,
    max_ws_connections: 20,
    ws_push_interval: 1,
    probes: [
      { name: "First", url: "https://first.example" },
      { name: "Second", url: "https://second.example" },
    ],
    probe_timeout: 5,
    ...overrides,
  };
}

async function settle() {
  for (let i = 0; i < 15; i++) await Promise.resolve();
}

describe("SettingsView", () => {
  const fetchMock = vi.fn();

  function routeFetch(settings: Settings = mockSettings()) {
    fetchMock.mockImplementation((url: string) => {
      if (url.endsWith("/control/status")) return jsonResponse(mockStatus);
      if (url.endsWith("/control/settings")) return jsonResponse(settings);
      if (url.includes("/control/logs")) {
        return jsonResponse({ lines: [{ seq: 1, text: "INFO started" }], newest: 1 });
      }
      return jsonResponse({}, 404);
    });
  }

  function mountSettings() {
    const pinia = createPinia();
    setActivePinia(pinia);
    return mount(SettingsView, {
      global: {
        plugins: [pinia],
        stubs: ["FontAwesomeIcon"],
      },
    });
  }

  beforeEach(() => {
    vi.useFakeTimers();
    fetchMock.mockReset();
    vi.stubGlobal("fetch", fetchMock);
  });

  afterEach(() => {
    setActivePinia(undefined);
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("recovers from a failed initial load on the next poll", async () => {
    // First mount fails because Vigil isn't answering yet.
    fetchMock.mockRejectedValue(new TypeError("Failed to fetch"));
    const wrapper = mountSettings();
    await settle();

    expect(wrapper.find(".settings-banner").exists()).toBe(true);
    expect(wrapper.findAll(".panel-card")).toHaveLength(0);

    // Vigil comes back: the next 2 s poll loads settings, populates forms and clears the banner.
    routeFetch(mockSettings({ port_number: 4600 }));
    await vi.advanceTimersByTimeAsync(2_000);
    await settle();

    expect(wrapper.find(".settings-banner").exists()).toBe(false);
    expect(wrapper.findAll(".panel-card").length).toBeGreaterThanOrEqual(5);
    expect((wrapper.find("#settings-port").element as HTMLInputElement).value).toBe("4500");
    wrapper.unmount();
  });

  it("normalises WARN to WARNING in the log level selector", async () => {
    routeFetch(mockSettings({ log_level: "warn" }));
    const wrapper = mountSettings();
    await settle();

    const select = wrapper.find("select.s-select").element as HTMLSelectElement;
    expect(select.value).toBe("WARNING");
    wrapper.unmount();
  });

  it("pauses follow when the user scrolls up in the log and resumes at the bottom", async () => {
    routeFetch();
    const wrapper = mountSettings();
    await settle();

    const followInput = wrapper
      .findAll("label.s-switch")
      .find((label) => label.text().includes("Follow"))!
      .find("input").element as HTMLInputElement;
    expect(followInput.checked).toBe(true);

    const logBox = wrapper.find(".log-view");
    Object.defineProperty(logBox.element, "scrollHeight", { configurable: true, value: 1000 });
    Object.defineProperty(logBox.element, "clientHeight", { configurable: true, value: 200 });
    Object.defineProperty(logBox.element, "scrollTop", {
      configurable: true,
      writable: true,
      value: 300,
    });

    await logBox.trigger("scroll");
    expect(followInput.checked).toBe(false);

    // Scrolling back within the bottom edge turns Follow back on.
    logBox.element.scrollTop = 796;
    await logBox.trigger("scroll");
    expect(followInput.checked).toBe(true);
    wrapper.unmount();
  });

  it("keeps the remaining row element intact when an earlier service check is removed", async () => {
    routeFetch();
    const wrapper = mountSettings();
    await settle();

    const beforeRows = wrapper.findAll(".check-row");
    expect(beforeRows).toHaveLength(2);
    const secondInputEl = beforeRows[1].find("input.check-name").element;

    await beforeRows[0].find("button").trigger("click");

    const afterRows = wrapper.findAll(".check-row");
    expect(afterRows).toHaveLength(1);
    expect((afterRows[0].find("input.check-name").element as HTMLInputElement).value).toBe(
      "Second",
    );
    // Stable row keys preserve the second row's DOM element rather than reusing the first's.
    expect(afterRows[0].find("input.check-name").element).toBe(secondInputEl);
    wrapper.unmount();
  });

  it("displays Vigil's own footprint in About when reported by status", async () => {
    fetchMock.mockImplementation((url: string) => {
      if (url.endsWith("/control/status")) {
        return jsonResponse({
          ...mockStatus,
          footprint: { last_tick_ms: 2.0, avg_tick_ms: 1.8, rss_mib: 18.4, cpu_percent: 0.23 },
        });
      }
      if (url.endsWith("/control/settings")) return jsonResponse(mockSettings());
      if (url.includes("/control/logs")) return jsonResponse({ lines: [], newest: 0 });
      return jsonResponse({}, 404);
    });
    const wrapper = mountSettings();
    await settle();

    expect(wrapper.text()).toContain("1.8 ms tick · 18.4 MiB RAM · 0.23% CPU");
    wrapper.unmount();
  });

  it("saves edited thresholds and sends a test alert", async () => {
    const saved = mockSettings();
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url.endsWith("/control/status")) return jsonResponse(mockStatus);
      if (url.endsWith("/control/settings") && init?.method === "PUT") {
        const body = JSON.parse(String(init.body));
        return jsonResponse({
          settings: { ...saved, ...body },
          status: mockStatus,
        });
      }
      if (url.endsWith("/control/settings")) return jsonResponse(saved);
      if (url.endsWith("/control/alerts/test") && init?.method === "POST") {
        return jsonResponse({ message: "Test alert sent to webhook." });
      }
      if (url.includes("/control/logs")) return jsonResponse({ lines: [], newest: 0 });
      return jsonResponse({}, 404);
    });

    const wrapper = mountSettings();
    await settle();

    // Edit CPU utilisation warning threshold and save.
    const cpuWarn = wrapper.find("#u-cpu-w");
    await cpuWarn.setValue("72");
    await cpuWarn.trigger("input");
    const thresholdForm = cpuWarn.element.closest("form")!;
    await wrapper
      .findAll("form")
      .find((f) => f.element === thresholdForm)!
      .trigger("submit");
    await settle();

    const putCall = fetchMock.mock.calls.find(
      ([url, init]) => String(url).endsWith("/control/settings") && init?.method === "PUT",
    );
    expect(putCall).toBeTruthy();
    expect(JSON.parse(String(putCall![1].body)).usage_thresholds.cpu.warning).toBe(72);

    // Click Send test and assert the collector's response is shown.
    const testBtn = wrapper
      .findAll("button")
      .find((b) => b.text().includes("Send test"))!;
    await testBtn.trigger("click");
    await settle();

    expect(wrapper.text()).toContain("Test alert sent to webhook.");
    wrapper.unmount();
  });

  it("validates tcp:// probe addresses and saves the public API token", async () => {
    const saved = mockSettings({ api_token: "" });
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url.endsWith("/control/status")) return jsonResponse(mockStatus);
      if (url.endsWith("/control/settings") && init?.method === "PUT") {
        const body = JSON.parse(String(init.body));
        return jsonResponse({
          settings: { ...saved, ...body },
          status: mockStatus,
        });
      }
      if (url.endsWith("/control/settings")) return jsonResponse(saved);
      if (url.includes("/control/logs")) return jsonResponse({ lines: [], newest: 0 });
      return jsonResponse({}, 404);
    });

    const wrapper = mountSettings();
    await settle();

    // Update first check URL to a valid tcp://host:port target and save.
    const urlInput = wrapper.find("input.check-url");
    await urlInput.setValue("tcp://127.0.0.1:5432");
    await urlInput.trigger("input");
    const checksForm = urlInput.element.closest("form")!;
    await wrapper
      .findAll("form")
      .find((f) => f.element === checksForm)!
      .trigger("submit");
    await settle();

    const checksPut = fetchMock.mock.calls.find(
      ([url, init]) =>
        String(url).endsWith("/control/settings") &&
        init?.method === "PUT" &&
        String(init.body).includes("tcp://127.0.0.1:5432"),
    );
    expect(checksPut).toBeTruthy();

    // Save a public API token.
    const tokenInput = wrapper.find("#settings-api-token");
    await tokenInput.setValue("my-secret-token-42");
    await tokenInput.trigger("input");
    const authForm = tokenInput.element.closest("form")!;
    await wrapper
      .findAll("form")
      .find((f) => f.element === authForm)!
      .trigger("submit");
    await settle();

    const tokenPut = fetchMock.mock.calls.find(
      ([url, init]) =>
        String(url).endsWith("/control/settings") &&
        init?.method === "PUT" &&
        String(init.body).includes("my-secret-token-42"),
    );
    expect(tokenPut).toBeTruthy();
    wrapper.unmount();
  });
});
