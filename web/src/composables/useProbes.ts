/**
 * The service checks: what the collector's probes last found, asked for
 * again every half minute while a component is using them.
 */
import { computed, getCurrentInstance, onBeforeUnmount, onMounted, ref, watch } from "vue";
import type { Pinia } from "pinia";
import { config } from "@/config";
import { useAuthStore } from "@/stores/auth";

export type ServiceStatusName = "pending" | "online" | "slow" | "offline";

interface ProbeResult {
  name: string;
  url: string;
  ok: boolean;
  status_code: number | null;
  expected_status?: string | null;
  latency_ms: number;
  error: string | null;
  tls_expiry_days?: number | null;
  uptime_percent?: number | null;
  history_ms?: Array<number | null>;
}

export interface ServiceState {
  name: string;
  url: string;
  status: ServiceStatusName;
  latency: number | null;
  statusCode: number | null;
  expectedStatus: string | null;
  error: string | null;
  checkedAt: number | null;
  tlsExpiryDays: number | null;
  uptimePercent: number | null;
  historyMs: Array<number | null>;
}

export interface ServicesOverall {
  tone: "pending" | "idle" | "operational" | "degraded" | "down";
  label: string;
}

const { pollInterval, thresholds } = config.services;
const probesUrl = `${config.api.urls.http.replace(/\/$/, "")}/probes`;

function classify(p: ProbeResult): ServiceStatusName {
  if (!p.ok) return "offline";
  return p.latency_ms >= thresholds.slow ? "slow" : "online";
}

export function serviceLabel(status: ServiceStatusName): string {
  return status === "online"
    ? "Online"
    : status === "slow"
      ? "Slow"
      : status === "offline"
        ? "Offline"
        : "Checking";
}

export function useProbes() {
  const pinia = getCurrentInstance()?.appContext.config.globalProperties.$pinia as
    | Pinia
    | undefined;
  const auth = pinia ? useAuthStore(pinia) : null;
  const state = ref<ServiceState[]>([]);
  const loaded = ref(false);
  const refreshing = ref(false);
  const now = ref(Date.now());

  let pollTimer: ReturnType<typeof setInterval> | null = null;
  let clockTimer: ReturnType<typeof setInterval> | null = null;
  let inFlight: AbortController | null = null;
  let lastCompletedAt = 0;
  let disposed = false;

  const isLocked = () => Boolean(auth?.locked);

  async function refresh() {
    if (disposed || document.hidden || isLocked()) return;
    inFlight?.abort();
    const controller = new AbortController();
    inFlight = controller;
    refreshing.value = true;
    try {
      const response = await fetch(probesUrl, {
        cache: "no-store",
        credentials: "same-origin",
        signal: controller.signal,
      });
      if (response.status === 401) {
        auth?.requireAuth();
        return;
      }
      if (!response.ok) throw new Error(`probes endpoint returned ${response.status}`);
      const body = (await response.json()) as { probes: ProbeResult[] };
      if (disposed || controller.signal.aborted) return;
      const checkedAt = Date.now();
      lastCompletedAt = checkedAt;
      now.value = checkedAt;
      const list = Array.isArray(body.probes) ? body.probes : [];
      state.value = list.map((p) => ({
        name: p.name,
        url: p.url,
        status: classify(p),
        latency: p.latency_ms,
        statusCode: p.status_code,
        expectedStatus:
          typeof p.expected_status === "string" && p.expected_status.trim()
            ? p.expected_status.trim()
            : null,
        error: p.error,
        checkedAt,
        tlsExpiryDays:
          typeof p.tls_expiry_days === "number" && Number.isFinite(p.tls_expiry_days)
            ? p.tls_expiry_days
            : null,
        uptimePercent:
          typeof p.uptime_percent === "number" && Number.isFinite(p.uptime_percent)
            ? p.uptime_percent
            : null,
        historyMs: Array.isArray(p.history_ms) ? p.history_ms : [],
      }));
      loaded.value = true;
      if (state.value.length === 0) {
        // Zero probes configured: stay completely idle with no background timers.
        stopTimers();
      } else {
        startTimers();
      }
    } catch (err) {
      if (disposed || controller.signal.aborted) return;
      const checkedAt = Date.now();
      lastCompletedAt = checkedAt;
      now.value = checkedAt;
      state.value = [
        {
          name: "probe service",
          url: probesUrl,
          status: "offline",
          latency: null,
          statusCode: null,
          expectedStatus: null,
          error: err instanceof Error ? err.message : "unreachable",
          checkedAt,
          tlsExpiryDays: null,
          uptimePercent: null,
          historyMs: [],
        },
      ];
      loaded.value = true;
      startTimers();
    } finally {
      if (inFlight === controller) {
        inFlight = null;
        refreshing.value = false;
      }
    }
  }

  const overall = computed<ServicesOverall>(() => {
    if (!loaded.value) {
      return { tone: "pending", label: "Checking" };
    }
    if (state.value.length === 0) {
      return { tone: "idle", label: "Not configured" };
    }
    if (state.value.every((s) => s.status === "pending")) {
      return { tone: "pending", label: "Checking" };
    }
    const offline = state.value.filter((s) => s.status === "offline").length;
    const slow = state.value.filter((s) => s.status === "slow").length;
    if (offline > 0) {
      return {
        tone: "down",
        label: offline === state.value.length ? "All Down" : `${offline} Down`,
      };
    }
    if (slow > 0) return { tone: "degraded", label: "Degraded" };
    return { tone: "operational", label: "All Operational" };
  });

  function stopTimers() {
    if (pollTimer !== null) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
    if (clockTimer !== null) {
      clearInterval(clockTimer);
      clockTimer = null;
    }
  }

  function startTimers() {
    if (disposed || document.hidden || isLocked()) return;
    if (loaded.value && state.value.length === 0) return;
    if (pollTimer === null) {
      pollTimer = setInterval(() => void refresh(), pollInterval);
    }
    if (clockTimer === null) {
      clockTimer = setInterval(() => {
        now.value = Date.now();
      }, 1000);
    }
  }

  function resumeIfActive() {
    if (loaded.value && state.value.length === 0) return;
    now.value = Date.now();
    if (lastCompletedAt === 0 || Date.now() - lastCompletedAt >= pollInterval) {
      void refresh();
    } else {
      startTimers();
    }
  }

  function onVisibilityChange() {
    if (disposed) return;
    if (document.hidden || isLocked()) {
      stopTimers();
      inFlight?.abort();
      inFlight = null;
      refreshing.value = false;
    } else {
      resumeIfActive();
    }
  }

  if (auth) {
    watch(
      () => auth.locked,
      (locked) => {
        if (disposed) return;
        if (locked) {
          stopTimers();
          inFlight?.abort();
          inFlight = null;
          refreshing.value = false;
        } else if (!document.hidden) {
          resumeIfActive();
        }
      },
    );
  }

  onMounted(() => {
    document.addEventListener("visibilitychange", onVisibilityChange);
    if (!document.hidden && !isLocked()) {
      void refresh();
    }
  });

  onBeforeUnmount(() => {
    disposed = true;
    document.removeEventListener("visibilitychange", onVisibilityChange);
    stopTimers();
    inFlight?.abort();
    inFlight = null;
    refreshing.value = false;
  });

  return { state, overall, now, loaded, refreshing, refresh };
}
