/**
 * Polls the collector's in-memory incident ring (GET /events) while the page
 * is visible and ``enabled`` is true (pausing in hidden tabs and in the
 * compact layout where the incident timeline isn't rendered).
 */
import { getCurrentInstance, onBeforeUnmount, onMounted, ref, watch, type Ref } from "vue";
import type { Pinia } from "pinia";
import { config } from "@/config";
import { useAuthStore } from "@/stores/auth";

export interface IncidentProcess {
  pid: number;
  name: string;
  value: number;
  unit: string;
}

export interface Incident {
  id: number;
  metric: string;
  target: string;
  severity: "warning" | "critical";
  active: boolean;
  started_ms: number;
  resolved_ms: number | null;
  peak: number;
  threshold: number;
  unit: string;
  message: string;
  top_processes: IncidentProcess[];
}

export interface EventsResponse {
  now_ms?: number;
  active_count: number;
  severity: "ok" | "warning" | "critical";
  snoozed_until_ms?: number | null;
  events: Incident[];
}

const POLL_MS = 10_000;
const eventsUrl = `${config.api.urls.http.replace(/\/$/, "")}/events?limit=50`;

export function useEvents(enabled: Ref<boolean> = ref(true)) {
  const pinia = getCurrentInstance()?.appContext.config.globalProperties.$pinia as
    | Pinia
    | undefined;
  const auth = pinia ? useAuthStore(pinia) : null;
  const events = ref<Incident[]>([]);
  const activeCount = ref(0);
  const severity = ref<"ok" | "warning" | "critical">("ok");
  const snoozedUntilMs = ref<number | null>(null);
  const now = ref(Date.now());

  let pollTimer: ReturnType<typeof setInterval> | null = null;
  let inFlight: AbortController | null = null;
  let lastCompletedAt = 0;
  let clockOffsetMs = 0;
  let disposed = false;

  const isLocked = () => Boolean(auth?.locked);
  const isActive = () => !disposed && enabled.value && !document.hidden && !isLocked();

  async function refresh() {
    if (!isActive()) return;
    inFlight?.abort();
    const controller = new AbortController();
    inFlight = controller;
    try {
      const response = await fetch(eventsUrl, {
        cache: "no-store",
        credentials: "same-origin",
        signal: controller.signal,
      });
      if (response.status === 401) {
        auth?.requireAuth();
        return;
      }
      if (!response.ok) return;
      const body = (await response.json()) as Partial<EventsResponse> | null;
      if (disposed || controller.signal.aborted || !body || typeof body !== "object") return;
      events.value = Array.isArray(body.events) ? body.events : [];
      activeCount.value =
        typeof body.active_count === "number" && Number.isFinite(body.active_count)
          ? body.active_count
          : 0;
      severity.value =
        body.severity === "critical" || body.severity === "warning" ? body.severity : "ok";
      snoozedUntilMs.value =
        typeof body.snoozed_until_ms === "number" &&
        Number.isFinite(body.snoozed_until_ms) &&
        body.snoozed_until_ms > 0
          ? body.snoozed_until_ms
          : null;
      const doneAt = Date.now();
      if (typeof body.now_ms === "number" && Number.isFinite(body.now_ms) && body.now_ms > 0) {
        clockOffsetMs = body.now_ms - doneAt;
      }
      lastCompletedAt = doneAt;
      now.value = doneAt + clockOffsetMs;
    } catch {
      // Transient collector restarts are already surfaced by the live feed chip.
    } finally {
      if (inFlight === controller) inFlight = null;
    }
  }

  function stopTimers() {
    if (pollTimer !== null) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
  }

  function startTimers() {
    if (!isActive()) return;
    if (pollTimer === null) {
      pollTimer = setInterval(() => void refresh(), POLL_MS);
    }
  }

  function syncActivity() {
    if (disposed) return;
    if (!isActive()) {
      stopTimers();
      inFlight?.abort();
      inFlight = null;
    } else {
      now.value = Date.now() + clockOffsetMs;
      if (lastCompletedAt === 0 || Date.now() - lastCompletedAt >= POLL_MS) {
        void refresh();
      }
      startTimers();
    }
  }

  watch(enabled, () => syncActivity());
  if (auth) {
    watch(
      () => auth.locked,
      () => syncActivity(),
    );
  }

  onMounted(() => {
    document.addEventListener("visibilitychange", syncActivity);
    syncActivity();
  });

  onBeforeUnmount(() => {
    disposed = true;
    document.removeEventListener("visibilitychange", syncActivity);
    stopTimers();
    inFlight?.abort();
    inFlight = null;
  });

  return { events, activeCount, severity, snoozedUntilMs, now, refresh };
}
