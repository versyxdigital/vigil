import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import CompactServices from "../../compact/CompactServices.vue";

const probesBody = {
  probes: [
    { name: "Site", url: "https://example.com", ok: true, status_code: 200, latency_ms: 42, error: null },
    { name: "Database", url: "tcp://db.local:5432", ok: true, status_code: null, latency_ms: 5, error: null },
  ],
};

function stubFetch(body: unknown) {
  vi.stubGlobal(
    "fetch",
    vi.fn().mockResolvedValue(
      new Response(JSON.stringify(body), {
        status: 200,
        headers: { "content-type": "application/json" },
      }),
    ),
  );
}

describe("CompactServices", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    window.localStorage.clear();
    setActivePinia(undefined);
  });

  it("remembers the expanded state across remounts, even when services appear later", async () => {
    stubFetch(probesBody);
    const pinia = createPinia();
    setActivePinia(pinia);

    const first = mount(CompactServices, {
      global: { plugins: [pinia], stubs: ["FontAwesomeIcon"] },
    });
    await flushPromises();
    expect(first.findAll(".service-row")).toHaveLength(0);

    await first.find(".head-button").trigger("click");
    expect(first.findAll(".service-row")).toHaveLength(2);
    expect(first.find(".head-button").attributes("aria-expanded")).toBe("true");
    first.unmount();

    // If services are temporarily empty on a later open, the preference is not lost.
    stubFetch({ probes: [] });
    const empty = mount(CompactServices, {
      global: { plugins: [pinia], stubs: ["FontAwesomeIcon"] },
    });
    await flushPromises();
    expect(empty.find(".compact-panel").exists()).toBe(false);
    empty.unmount();

    // Once services are present again, the container opens expanded automatically.
    stubFetch(probesBody);
    const restored = mount(CompactServices, {
      global: { plugins: [pinia], stubs: ["FontAwesomeIcon"] },
    });
    await flushPromises();
    expect(restored.findAll(".service-row")).toHaveLength(2);
    expect(restored.find(".head-button").attributes("aria-expanded")).toBe("true");
    restored.unmount();
  });

  it("surfaces expected-status mismatches with critical code pills and HTTP fallbacks", async () => {
    stubFetch({
      probes: [
        {
          name: "Site",
          url: "https://example.com",
          ok: true,
          status_code: 200,
          latency_ms: 24,
          error: null,
        },
        {
          name: "Health API",
          url: "https://api.example.com/health",
          ok: false,
          status_code: 302,
          expected_status: "200",
          latency_ms: 40,
          error: "expected 200",
        },
        {
          name: "Gateway",
          url: "https://gw.example.com",
          ok: false,
          status_code: 503,
          latency_ms: 60,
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
      ],
    });
    const pinia = createPinia();
    setActivePinia(pinia);

    const wrapper = mount(CompactServices, {
      global: { plugins: [pinia], stubs: ["FontAwesomeIcon"] },
    });
    await flushPromises();

    // Collapsed view auto-surfaces the offline rows while hiding the healthy row.
    const rows = wrapper.findAll(".service-row");
    expect(rows).toHaveLength(3);
    expect(rows[0].find(".code").classes()).toContain("is-mismatch");
    expect(rows[0].find(".code").attributes("title")).toBe("HTTP 302 (expected 200)");
    expect(rows[0].find(".latency.error").text()).toBe("expected 200");
    expect(rows[1].find(".code").classes()).toContain("is-mismatch");
    expect(rows[1].find(".latency.error").text()).toBe("HTTP 503");
    expect(rows[2].find(".code").attributes("title")).toBe("HTTP 302 (too many redirects)");
    expect(rows[2].find(".latency.error").text()).toBe("too many redirects");

    wrapper.unmount();
  });
});
