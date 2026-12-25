import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { defineComponent, h } from "vue";
import { mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { useProbes } from "../useProbes";
import { useAuthStore } from "@/stores/auth";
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

  function mountProbes(pinia?: ReturnType<typeof createPinia>) {
    let exposed!: ReturnType<typeof useProbes>;
    const Host = defineComponent({
      setup() {
        exposed = useProbes();
        return () => h("div");
      },
    });
    const wrapper = mount(Host, pinia ? { global: { plugins: [pinia] } } : undefined);
    return { wrapper, ...exposed };
  }

  beforeEach(() => {
    vi.useFakeTimers();
    hide(false);
    fetchMock.mockReset();
    vi.stubGlobal("fetch", fetchMock);
  });

  afterEach(() => {
    setActivePinia(undefined);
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

  it("parses optional TLS expiry, uptime and history fields and handles 401 via auth store", async () => {
    fetchMock.mockImplementationOnce(() =>
      probesResponse([
        {
          name: "API",
          url: "https://example.com",
          ok: true,
          status_code: 200,
          expected_status: "200, 204",
          latency_ms: 35,
          error: null,
          tls_expiry_days: 12,
          uptime_percent: 98.5,
          history_ms: [30, 35, null],
        },
      ]),
    );
    const { wrapper, state } = mountProbes();
    await settle();
    expect(state.value[0].expectedStatus).toBe("200, 204");
    expect(state.value[0].tlsExpiryDays).toBe(12);
    expect(state.value[0].uptimePercent).toBe(98.5);
    expect(state.value[0].historyMs).toEqual([30, 35, null]);
    wrapper.unmount();

    const pinia = createPinia();
    setActivePinia(pinia);
    fetchMock.mockImplementationOnce(() => Promise.resolve(new Response(null, { status: 401 })));
    const authMount = mountProbes(pinia);
    await settle();
    const auth = useAuthStore(pinia);
    expect(auth.required).toBe(true);
    expect(auth.authenticated).toBe(false);
    expect(authMount.state.value).toEqual([]);
    authMount.wrapper.unmount();
  });

  it("stops all polling and clock timers when no probes are configured and resumes on manual refresh", async () => {
    fetchMock.mockImplementationOnce(() => probesResponse([]));
    const { wrapper, state, overall, loaded, refresh } = mountProbes();
    expect(loaded.value).toBe(false);
    expect(overall.value).toEqual({ tone: "pending", label: "Checking" });

    await settle();
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(loaded.value).toBe(true);
    expect(state.value).toEqual([]);
    expect(overall.value).toEqual({ tone: "idle", label: "Not configured" });
    // Zero background timers while empty.
    expect(vi.getTimerCount()).toBe(0);

    // Advancing time or toggling tab visibility does not poll when unconfigured.
    await vi.advanceTimersByTimeAsync(config.services.pollInterval * 3);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    hide(true);
    hide(false);
    await settle();
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(vi.getTimerCount()).toBe(0);

    // Manual refresh picks up newly added checks and starts timers cleanly.
    fetchMock.mockImplementation(() =>
      probesResponse([
        { name: "API", url: "https://api.example.com", ok: true, status_code: 200, latency_ms: 25, error: null },
      ]),
    );
    await refresh();
    await settle();
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(state.value).toHaveLength(1);
    expect(overall.value).toEqual({ tone: "operational", label: "All Operational" });
    expect(vi.getTimerCount()).toBe(2);

    // Clearing all checks later stops both timers and returns to the idle state.
    fetchMock.mockImplementationOnce(() => probesResponse([]));
    await vi.advanceTimersByTimeAsync(config.services.pollInterval);
    await settle();
    expect(fetchMock).toHaveBeenCalledTimes(3);
    expect(state.value).toEqual([]);
    expect(overall.value).toEqual({ tone: "idle", label: "Not configured" });
    expect(vi.getTimerCount()).toBe(0);

    wrapper.unmount();
    expect(vi.getTimerCount()).toBe(0);
  });
});
