import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { useControlStore } from "@/stores/control";

function stubProbes(probes: Array<Record<string, unknown>>) {
  return vi.fn().mockResolvedValue(
    new Response(JSON.stringify({ probes }), {
      status: 200,
      headers: { "content-type": "application/json" },
    }),
  );
}

describe("ServiceStatus", () => {
  beforeEach(() => {
    vi.resetModules();
    delete (window as unknown as { ipc?: unknown }).ipc;
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    delete (window as unknown as { ipc?: unknown }).ipc;
    setActivePinia(undefined);
  });

  it("renders a clean empty state with a settings.json hint in a public browser", async () => {
    const fetchMock = stubProbes([]);
    vi.stubGlobal("fetch", fetchMock);
    const pinia = createPinia();
    setActivePinia(pinia);
    useControlStore(pinia).available = false;

    const { default: ServiceStatus } = await import("../ServiceStatus.vue");
    const wrapper = mount(ServiceStatus, {
      global: { plugins: [pinia], stubs: ["FontAwesomeIcon", "RouterLink"] },
    });
    await flushPromises();

    expect(wrapper.find(".overall-pill").text()).toContain("Not configured");
    expect(wrapper.text()).toContain("No service checks configured");
    expect(wrapper.text()).toContain("settings.json");
    expect(wrapper.find(".empty-btn-primary").exists()).toBe(false);

    // Recheck triggers a fresh /probes fetch.
    await wrapper.find(".empty-btn").trigger("click");
    await flushPromises();
    expect(fetchMock).toHaveBeenCalledTimes(2);
    wrapper.unmount();
  });

  it("opens native Settings via WebView2 IPC from the empty state when framed", async () => {
    const postMessage = vi.fn();
    Object.assign(window, { ipc: { postMessage } });
    vi.stubGlobal("fetch", stubProbes([]));
    const pinia = createPinia();
    setActivePinia(pinia);

    const { default: ServiceStatus } = await import("../ServiceStatus.vue");
    const wrapper = mount(ServiceStatus, {
      global: { plugins: [pinia], stubs: ["FontAwesomeIcon", "RouterLink"] },
    });
    await flushPromises();

    const primary = wrapper.find("button.empty-btn-primary");
    expect(primary.exists()).toBe(true);
    expect(primary.text()).toContain("Configure in Settings");
    await primary.trigger("click");
    expect(postMessage).toHaveBeenCalledWith("settings");
    wrapper.unmount();
  });

  it("links to /settings from the empty state when the control API is available", async () => {
    vi.stubGlobal("fetch", stubProbes([]));
    const pinia = createPinia();
    setActivePinia(pinia);
    useControlStore(pinia).available = true;

    const { default: ServiceStatus } = await import("../ServiceStatus.vue");
    const wrapper = mount(ServiceStatus, {
      global: {
        plugins: [pinia],
        stubs: {
          FontAwesomeIcon: true,
          RouterLink: { props: ["to"], template: "<a :href=\"to\"><slot /></a>" },
        },
      },
    });
    await flushPromises();

    const link = wrapper.find("a.empty-btn-primary");
    expect(link.exists()).toBe(true);
    expect(link.attributes("href")).toBe("/settings");
    wrapper.unmount();
  });

  it("shows Checking while the initial or manual recheck fetch is in flight", async () => {
    let resolveInitial!: (res: Response) => void;
    let resolveRecheck!: (res: Response) => void;
    const fetchMock = vi
      .fn()
      .mockImplementationOnce(
        () =>
          new Promise<Response>((resolve) => {
            resolveInitial = resolve;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise<Response>((resolve) => {
            resolveRecheck = resolve;
          }),
      );
    vi.stubGlobal("fetch", fetchMock);
    const pinia = createPinia();
    setActivePinia(pinia);

    const { default: ServiceStatus } = await import("../ServiceStatus.vue");
    const wrapper = mount(ServiceStatus, {
      global: { plugins: [pinia], stubs: ["FontAwesomeIcon", "RouterLink"] },
    });

    // Initial in-flight state displays Checking before the first response resolves.
    expect(wrapper.find(".overall-pill").text()).toContain("Checking");
    expect(wrapper.text()).toContain("Checking configured services");

    resolveInitial(
      new Response(JSON.stringify({ probes: [] }), {
        status: 200,
        headers: { "content-type": "application/json" },
      }),
    );
    await flushPromises();

    // Clicking Recheck disables the button and shows "Checking…" until complete.
    const recheckBtn = wrapper.find("button.empty-btn");
    await recheckBtn.trigger("click");
    expect(recheckBtn.attributes("disabled")).toBeDefined();
    expect(recheckBtn.text()).toContain("Checking…");

    resolveRecheck(
      new Response(
        JSON.stringify({
          probes: [
            {
              name: "API",
              url: "https://api.example.com/health",
              ok: true,
              status_code: 200,
              latency_ms: 42,
              error: null,
            },
          ],
        }),
        {
          status: 200,
          headers: { "content-type": "application/json" },
        },
      ),
    );
    await flushPromises();
    expect(wrapper.find(".overall-pill").text()).toContain("Operational");
    expect(wrapper.text()).toContain("1 monitored");
    expect(wrapper.text()).toContain("API");
    wrapper.unmount();
  });

  it("highlights expected HTTP status mismatches and accepted custom codes accurately", async () => {
    vi.stubGlobal(
      "fetch",
      stubProbes([
        {
          name: "Auth Gate",
          url: "https://auth.example.com/private",
          ok: true,
          status_code: 401,
          expected_status: "401",
          latency_ms: 30,
          error: null,
        },
        {
          name: "Health API",
          url: "https://api.example.com/health",
          ok: false,
          status_code: 302,
          expected_status: "200",
          latency_ms: 45,
          error: "expected 200",
        },
        {
          name: "Origin",
          url: "https://origin.example.com",
          ok: false,
          status_code: 502,
          latency_ms: 80,
          error: null,
        },
        {
          name: "Loop",
          url: "https://loop.example.com",
          ok: false,
          status_code: 302,
          expected_status: "302",
          latency_ms: 90,
          error: "too many redirects",
        },
      ]),
    );
    const pinia = createPinia();
    setActivePinia(pinia);

    const { default: ServiceStatus } = await import("../ServiceStatus.vue");
    const wrapper = mount(ServiceStatus, {
      global: { plugins: [pinia], stubs: ["FontAwesomeIcon", "RouterLink"] },
    });
    await flushPromises();

    const rows = wrapper.findAll(".service-row");
    expect(rows).toHaveLength(4);

    // Accepted 401 renders ok (code-2xx) with expected tooltip.
    expect(rows[0].classes()).toContain("is-online");
    expect(rows[0].find(".code-badge").classes()).toContain("code-2xx");
    expect(rows[0].find(".code-badge").attributes("title")).toBe(
      "HTTP 401 (matches expected 401)",
    );

    // Mismatched 302 highlights critical badge and shows "expected 200".
    expect(rows[1].classes()).toContain("is-offline");
    expect(rows[1].find(".code-badge").classes()).toContain("code-mismatch");
    expect(rows[1].find(".code-badge").attributes("title")).toBe("HTTP 302 (expected 200)");
    expect(rows[1].find(".latency-error").text()).toBe("expected 200");

    // Default HTTP 502 failure without error string falls back to "HTTP 502" instead of "no response".
    expect(rows[2].classes()).toContain("is-offline");
    expect(rows[2].find(".code-badge").classes()).toContain("code-mismatch");
    expect(rows[2].find(".latency-error").text()).toBe("HTTP 502");

    // Non-mismatch redirect error keeps the real error in the badge tooltip instead of "(expected 302)".
    expect(rows[3].find(".code-badge").attributes("title")).toBe("HTTP 302 (too many redirects)");
    expect(rows[3].find(".latency-error").text()).toBe("too many redirects");

    wrapper.unmount();
  });
});
