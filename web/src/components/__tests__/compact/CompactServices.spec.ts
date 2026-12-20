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
});
