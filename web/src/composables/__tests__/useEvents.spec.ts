import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { defineComponent, ref } from "vue";
import { mount } from "@vue/test-utils";
import { useEvents } from "../useEvents";

function jsonResponse(body: unknown, status = 200) {
  return Promise.resolve(
    new Response(JSON.stringify(body), {
      status,
      headers: { "content-type": "application/json" },
    }),
  );
}

async function settle() {
  for (let i = 0; i < 10; i++) await Promise.resolve();
}

describe("useEvents", () => {
  const fetchMock = vi.fn();

  beforeEach(() => {
    vi.useFakeTimers();
    fetchMock.mockReset();
    vi.stubGlobal("fetch", fetchMock);
    Object.defineProperty(document, "hidden", { configurable: true, value: false });
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("pauses polling when hidden or disabled, aligns clock skew with now_ms, and handles malformed responses", async () => {
    const enabled = ref(true);
    const collectorNow = Date.now() + 60_000;
    fetchMock
      .mockImplementationOnce(() =>
        jsonResponse({
          now_ms: collectorNow,
          active_count: 1,
          severity: "warning",
          events: [
            {
              id: 1,
              metric: "cpu",
              target: "",
              severity: "warning",
              active: true,
              started_ms: collectorNow - 5_000,
              resolved_ms: null,
              peak: 85,
              threshold: 80,
              unit: "%",
              message: "CPU usage stayed above 80% (peak 85%)",
              top_processes: [],
            },
          ],
        }),
      )
      .mockImplementationOnce(() => jsonResponse({ events: "bad", active_count: null }));

    const Harness = defineComponent({
      setup() {
        return useEvents(enabled);
      },
      template: "<div />",
    });

    const wrapper = mount(Harness);
    await settle();
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(wrapper.vm.activeCount).toBe(1);
    expect(wrapper.vm.severity).toBe("warning");
    expect(Math.abs(wrapper.vm.now - collectorNow)).toBeLessThan(100);

    // Pausing via compact mode (enabled = false) suppresses polling ticks.
    enabled.value = false;
    await settle();
    await vi.advanceTimersByTimeAsync(25_000);
    expect(fetchMock).toHaveBeenCalledTimes(1);

    // Re-enabling triggers a catch-up poll and tolerates malformed payloads cleanly.
    enabled.value = true;
    await settle();
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(wrapper.vm.events).toEqual([]);
    expect(wrapper.vm.activeCount).toBe(0);
    expect(wrapper.vm.severity).toBe("ok");

    // Hiding the tab pauses polling as well.
    Object.defineProperty(document, "hidden", { configurable: true, value: true });
    document.dispatchEvent(new Event("visibilitychange"));
    await vi.advanceTimersByTimeAsync(25_000);
    expect(fetchMock).toHaveBeenCalledTimes(2);

    wrapper.unmount();
  });

  it("aborts in-flight requests on unmount", async () => {
    let seenSignal: AbortSignal | undefined;
    fetchMock.mockImplementation((_url: string, init?: RequestInit) => {
      seenSignal = init?.signal as AbortSignal | undefined;
      return new Promise(() => {});
    });

    const Harness = defineComponent({
      setup() {
        return useEvents();
      },
      template: "<div />",
    });

    const wrapper = mount(Harness);
    await settle();
    expect(seenSignal?.aborted).toBe(false);
    wrapper.unmount();
    expect(seenSignal?.aborted).toBe(true);
  });
});
