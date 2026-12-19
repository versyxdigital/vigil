import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { defineComponent, h } from "vue";
import { mount } from "@vue/test-utils";
import { useProbes } from "../useProbes";
import { config } from "@/config";

function hide(hidden: boolean) {
  Object.defineProperty(document, "hidden", { configurable: true, value: hidden });
  document.dispatchEvent(new Event("visibilitychange"));
}

function probesResponse(probes: Array<Record<string, unknown>>) {
  return Promise.resolve(
    new Response(JSON.stringify({ probes }), {
      status: 200,
      headers: { "content-type": "application/json" },
    }),
  );
}

async function settle() {
  for (let i = 0; i < 10; i++) await Promise.resolve();
}

describe("useProbes", () => {
  const fetchMock = vi.fn();

  function mountProbes() {
    let exposed!: ReturnType<typeof useProbes>;
    const Host = defineComponent({
      setup() {
        exposed = useProbes();
        return () => h("div");
      },
    });
    const wrapper = mount(Host);
    return { wrapper, ...exposed };
  }

  beforeEach(() => {
    vi.useFakeTimers();
    hide(false);
    fetchMock.mockReset();
    vi.stubGlobal("fetch", fetchMock);
  });

  afterEach(() => {
    hide(false);
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("pauses polling and clock timers while hidden and refreshes when returning stale", async () => {
    fetchMock.mockImplementation(() =>
      probesResponse([
        { name: "API", url: "https://example.com", ok: true, status_code: 200, latency_ms: 42, error: null },
      ]),
    );
    const { wrapper, state, overall } = mountProbes();
    await settle();

    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(state.value[0].status).toBe("online");
    expect(overall.value).toEqual({ tone: "operational", label: "All Operational" });

    // Hiding stops both the poll interval and the 1 s clock.
    hide(true);
    expect(vi.getTimerCount()).toBe(0);
    await vi.advanceTimersByTimeAsync(config.services.pollInterval * 3);
    expect(fetchMock).toHaveBeenCalledTimes(1);

    // Returning after more than pollInterval triggers an immediate refresh.
    hide(false);
    await settle();
    expect(fetchMock).toHaveBeenCalledTimes(2);

    // A brief hide/show inside pollInterval resumes timers without an extra fetch.
    hide(true);
    await vi.advanceTimersByTimeAsync(5_000);
    hide(false);
    await settle();
    expect(fetchMock).toHaveBeenCalledTimes(2);

    wrapper.unmount();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("aborts an in-flight request on unmount without writing an offline row", async () => {
    let receivedSignal: AbortSignal | undefined;
    let rejectFetch!: (reason?: unknown) => void;
    fetchMock.mockImplementationOnce((_url: string, init?: RequestInit) => {
      receivedSignal = init?.signal ?? undefined;
      return new Promise((_resolve, reject) => {
        rejectFetch = reject;
      });
    });

    const { wrapper, state } = mountProbes();
    expect(receivedSignal?.aborted).toBe(false);

    wrapper.unmount();
    expect(receivedSignal?.aborted).toBe(true);

    rejectFetch(new DOMException("Aborted", "AbortError"));
    await settle();
    expect(state.value).toEqual([]);
  });
});
