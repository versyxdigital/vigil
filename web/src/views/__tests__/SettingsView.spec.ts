import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import SettingsView from "../SettingsView.vue";
import type { ControlStatus, Settings, UpdateSnapshot } from "@/interfaces/Control";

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
  for (let i = 0; i < 40; i++) await Promise.resolve();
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

  it("renders the Updates card across available, downloading, ready and error states", async () => {
    const release = {
      version: "1.3.0",
      tag_name: "v1.3.0",
      name: "Vigil v1.3.0",
      body: "## What's new\n- Self-update from GitHub Releases",
      published_at: "2026-12-20T12:00:00Z",
      html_url: "https://github.com/versyxdigital/vigil/releases/tag/v1.3.0",
      asset_name: "vigil.exe",
      asset_size: 8_388_608,
    };

    let currentUpdate: UpdateSnapshot = {
      current_version: "1.2.1",
      phase: "available",
      check_on_launch: true,
      eligibility: "supported",
      releases_url: "https://github.com/versyxdigital/vigil/releases",
      release,
      latest_version: "1.3.0",
      checked_at: 1797768300,
    };

    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url.endsWith("/control/status")) return jsonResponse(mockStatus);
      if (url.endsWith("/control/settings")) return jsonResponse(mockSettings());
      if (url.includes("/control/logs")) return jsonResponse({ lines: [], newest: 0 });
      if (url.endsWith("/control/update")) return jsonResponse(currentUpdate);
      if (url.endsWith("/control/update/download") && init?.method === "POST") {
        currentUpdate = {
          ...currentUpdate,
          phase: "downloading",
          progress: {
            stage: "downloading_binary",
            downloaded_bytes: 4_194_304,
            total_bytes: 8_388_608,
          },
        };
        return jsonResponse(currentUpdate);
      }
      if (url.endsWith("/control/update/cancel") && init?.method === "POST") {
        currentUpdate = { ...currentUpdate, phase: "available", progress: undefined };
        return jsonResponse(currentUpdate);
      }
      if (url.endsWith("/control/update/prefs") && init?.method === "PUT") {
        const body = JSON.parse(String(init.body));
        if (typeof body.check_on_launch === "boolean") {
          currentUpdate = { ...currentUpdate, check_on_launch: body.check_on_launch };
        }
        if ("skip_version" in body) {
          currentUpdate = {
            ...currentUpdate,
            skipped_version: body.skip_version ?? undefined,
          };
        }
        return jsonResponse(currentUpdate);
      }
      if (url.endsWith("/control/update/open-folder") && init?.method === "POST") {
        return jsonResponse(null, 204);
      }
      return jsonResponse({}, 404);
    });

    const wrapper = mountSettings();
    await settle();

    const section = wrapper.find("#updates");
    expect(section.exists()).toBe(true);
    expect(section.text()).toContain("v1.3.0");
    expect(section.text()).toContain("Self-update from GitHub Releases");

    // Start download and verify progressbar & bytes label render.
    const downloadBtn = section
      .findAll("button")
      .find((b) => b.text().includes("Download & update"))!;
    await downloadBtn.trigger("click");
    await settle();

    const bar = section.find('[role="progressbar"]');
    expect(bar.exists()).toBe(true);
    expect(bar.attributes("aria-valuenow")).toBe("50");
    expect(section.text()).toContain("4.0 MiB / 8.0 MiB (50%)");

    // Cancel returns to available.
    const cancelBtn = section.findAll("button").find((b) => b.text().includes("Cancel"))!;
    await cancelBtn.trigger("click");
    await settle();
    expect(section.find('[role="progressbar"]').exists()).toBe(false);

    // Skip version persists via PUT /control/update/prefs.
    const skipBtn = section.findAll("button").find((b) => b.text().includes("Skip v1.3.0"))!;
    await skipBtn.trigger("click");
    await settle();
    const skipCall = fetchMock.mock.calls.find(
      ([url, init]) => String(url).endsWith("/control/update/prefs") && init?.method === "PUT",
    );
    expect(skipCall).toBeTruthy();
    expect(JSON.parse(String(skipCall![1].body))).toEqual({ skip_version: "1.3.0" });

    // Ready state on a read-only folder offers Open folder and shows shortened SHA-256.
    currentUpdate = {
      ...currentUpdate,
      phase: "ready",
      eligibility: "read_only_directory",
      staged: {
        version: "1.3.0",
        staged_path: "C:\\Users\\test\\.vigil\\updates\\v1.3.0\\vigil.exe",
        sha256_hex: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        size_bytes: 8_388_608,
      },
    };
    await vi.advanceTimersByTimeAsync(2_000);
    await settle();

    expect(section.text()).toContain("01234567…abcdef");
    expect(section.text()).toContain("read-only");
    const openBtn = section.findAll("button").find((b) => b.text().includes("Open folder"))!;
    await openBtn.trigger("click");
    await settle();
    expect(
      fetchMock.mock.calls.some(([url]) => String(url).endsWith("/control/update/open-folder")),
    ).toBe(true);

    // Error state surfaces the collector's error message.
    currentUpdate = {
      ...currentUpdate,
      phase: "error",
      staged: undefined,
      error: "GitHub API rate limit reached.",
    };
    await vi.advanceTimersByTimeAsync(2_000);
    await settle();
    expect(section.find('[role="alert"]').text()).toContain("GitHub API rate limit reached.");

    wrapper.unmount();
  });

  it("mutes and resumes alerts from the Alerts panel", async () => {
    let currentStatus: ControlStatus = { ...mockStatus };
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url.endsWith("/control/status")) return jsonResponse(currentStatus);
      if (url.endsWith("/control/settings")) return jsonResponse(mockSettings());
      if (url.includes("/control/logs")) return jsonResponse({ lines: [], newest: 0 });
      if (url.endsWith("/control/alerts/snooze") && init?.method === "POST") {
        const body = JSON.parse(String(init.body));
        currentStatus = {
          ...mockStatus,
          alerts_snoozed_until_ms: body.minutes > 0 ? Date.now() + body.minutes * 60_000 : null,
        };
        return jsonResponse(currentStatus);
      }
      return jsonResponse({}, 404);
    });

    const wrapper = mountSettings();
    await settle();

    const muteBtn = wrapper.findAll("button").find((b) => b.text().includes("Mute 30 min"))!;
    await muteBtn.trigger("click");
    await settle();

    expect(wrapper.text()).toContain("Muted");
    expect(wrapper.text()).toContain("30 min");

    const resumeBtn = wrapper.findAll("button").find((b) => b.text().includes("Resume alerts"))!;
    await resumeBtn.trigger("click");
    await settle();

    expect(wrapper.text()).toContain("Alerts resumed.");
    expect(wrapper.findAll("button").some((b) => b.text().includes("Mute 30 min"))).toBe(true);
    wrapper.unmount();
  });

  it("saves minimal per-rule alert diffs, validates webhook authorisation, and forwards it on Send test", async () => {
    const saved = mockSettings({
      alerts: {
        enabled: true,
        desktop_notifications: true,
        sustain_seconds: 10,
        cooldown_seconds: 300,
        webhook_url: "https://ntfy.example/alerts",
        webhook_format: "ntfy",
        webhook_authorization: "",
      },
    });
    fetchMock.mockImplementation((url: string, init?: RequestInit) => {
      if (url.endsWith("/control/status")) return jsonResponse(mockStatus);
      if (url.endsWith("/control/settings") && init?.method === "PUT") {
        const body = JSON.parse(String(init.body));
        return jsonResponse({
          settings: {
            ...saved,
            alerts: {
              ...saved.alerts,
              ...body.alerts,
              rules: { ...(saved.alerts?.rules ?? {}), ...(body.alerts?.rules ?? {}) },
            },
          },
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

    // Masked Webhook Authorization toggles visibility cleanly.
    const authInput = wrapper.find("#alerts-webhook-auth");
    expect(authInput.attributes("type")).toBe("password");
    const revealBtn = wrapper.find('button[aria-label="Show authorisation header"]');
    await revealBtn.trigger("click");
    expect(authInput.attributes("type")).toBe("text");

    // Non-printable/non-ASCII or overlong webhook authorisation values are rejected.
    await authInput.setValue("Bearer\tbad");
    await authInput.trigger("input");
    expect(wrapper.text()).toContain("printable ASCII characters without line breaks");
    expect(authInput.attributes("aria-invalid")).toBe("true");

    await authInput.setValue("x".repeat(1025));
    await authInput.trigger("input");
    expect(wrapper.text()).toContain("1024 characters");
    expect(authInput.attributes("aria-invalid")).toBe("true");

    // Valid Bearer value clears validation error and forwards on Send test.
    await authInput.setValue("  Bearer tk_live_test  ");
    await authInput.trigger("input");
    expect(authInput.attributes("aria-invalid")).toBe("false");

    const testBtn = wrapper.findAll("button").find((b) => b.text().includes("Send test"))!;
    await testBtn.trigger("click");
    await settle();

    const testCall = fetchMock.mock.calls.find(
      ([url, init]) => String(url).endsWith("/control/alerts/test") && init?.method === "POST",
    );
    expect(testCall).toBeTruthy();
    expect(JSON.parse(String(testCall![1].body)).webhook_authorization).toBe("Bearer tk_live_test");

    // Expand Alert rules, disable two individual rules, and verify minimal alerts.rules patch.
    const disclosure = wrapper.find("button.rules-disclosure");
    expect(disclosure.attributes("aria-expanded")).toBe("false");
    expect(disclosure.text()).toContain("15/15 enabled");
    await disclosure.trigger("click");
    expect(disclosure.attributes("aria-expanded")).toBe("true");

    const swapToggle = wrapper
      .findAll("#alert-rules-grid label.s-switch")
      .find((l) => l.text().includes("Swap usage"))!
      .find("input");
    const tlsToggle = wrapper
      .findAll("#alert-rules-grid label.s-switch")
      .find((l) => l.text().includes("TLS expiry"))!
      .find("input");
    await swapToggle.setValue(false);
    await tlsToggle.setValue(false);
    expect(disclosure.text()).toContain("13/15 enabled");

    const alertsFormEl = authInput.element.closest("form")!;
    await wrapper
      .findAll("form")
      .find((f) => f.element === alertsFormEl)!
      .trigger("submit");
    await settle();

    const putCall = fetchMock.mock.calls.find(
      ([url, init]) => String(url).endsWith("/control/settings") && init?.method === "PUT",
    );
    expect(putCall).toBeTruthy();
    expect(JSON.parse(String(putCall![1].body))).toEqual({
      alerts: {
        webhook_authorization: "Bearer tk_live_test",
        rules: { swap: false, probe_tls: false },
      },
    });

    // Enable all restores 15/15 cleanly.
    const enableAllBtn = wrapper.findAll("button").find((b) => b.text().includes("Enable all"))!;
    await enableAllBtn.trigger("click");
    expect(disclosure.text()).toContain("15/15 enabled");
    wrapper.unmount();
  });

  it("validates and saves per-probe expected HTTP status codes while rejecting TCP expectations", async () => {
    const saved = mockSettings({
      probes: [
        { name: "API", url: "https://api.example.com/health", expected_status: "200" },
        { name: "DB", url: "tcp://127.0.0.1:5432" },
      ],
    });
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

    const rows = wrapper.findAll(".check-row");
    expect(rows).toHaveLength(2);
    const httpExpected = rows[0].find("input.check-expected");
    const tcpExpected = rows[1].find("input.check-expected");

    expect((httpExpected.element as HTMLInputElement).value).toBe("200");
    // Empty expected status on tcp:// is disabled.
    expect(tcpExpected.attributes("disabled")).toBeDefined();

    // Invalid spec blocks save and marks aria-invalid.
    await httpExpected.setValue("300-200");
    await httpExpected.trigger("input");
    expect(httpExpected.attributes("aria-invalid")).toBe("true");
    expect(wrapper.text()).toContain("not exceed its end");

    // Switching URL to tcp:// while expected_status is populated keeps field editable and reports TCP error.
    await httpExpected.setValue("200, 204");
    await rows[0].find("input.check-url").setValue("tcp://10.0.0.1:8080");
    expect(httpExpected.attributes("disabled")).toBeUndefined();
    expect(httpExpected.attributes("aria-invalid")).toBe("true");
    expect(wrapper.text()).toContain("only apply to http:// and https://");

    // Restoring HTTPS URL and saving emits trimmed expected_status and omits empty keys.
    await rows[0].find("input.check-url").setValue("https://api.example.com/health");
    await httpExpected.setValue("  200-299, 401  ");
    await httpExpected.trigger("input");
    expect(httpExpected.attributes("aria-invalid")).toBe("false");

    const checksForm = httpExpected.element.closest("form")!;
    await wrapper
      .findAll("form")
      .find((f) => f.element === checksForm)!
      .trigger("submit");
    await settle();

    const putCall = fetchMock.mock.calls.find(
      ([url, init]) => String(url).endsWith("/control/settings") && init?.method === "PUT",
    );
    expect(putCall).toBeTruthy();
    expect(JSON.parse(String(putCall![1].body))).toEqual({
      probes: [
        { name: "API", url: "https://api.example.com/health", expected_status: "200-299, 401" },
        { name: "DB", url: "tcp://127.0.0.1:5432" },
      ],
    });
    wrapper.unmount();
  });

  it("toggles display temperature unit in Thresholds while noting thresholds stay in °C", async () => {
    const { useTempUnitStore } = await import("@/stores/tempUnit");
    routeFetch();
    const wrapper = mountSettings();
    await settle();

    expect(wrapper.text()).toContain("always configured and evaluated in °C");
    const store = useTempUnitStore();
    expect(store.unit).toBe("c");

    const fBtn = wrapper.find('.unit-toggle button[role="radio"]:last-child');
    await fBtn.trigger("click");
    expect(store.unit).toBe("f");
    expect(fBtn.attributes("aria-checked")).toBe("true");
    wrapper.unmount();
  });
});
