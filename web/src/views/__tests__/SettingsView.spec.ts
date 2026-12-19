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
});
