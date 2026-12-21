import { defineStore } from "pinia";
import { config } from "@/config";
import type {
  ControlStatus,
  LogLine,
  OpenTarget,
  ServerAction,
  Settings,
  TestAlertRequest,
  UpdatePrefsRequest,
  UpdateSnapshot,
} from "@/interfaces/Control";

/** How many log lines the page keeps, to match what the collector keeps. */
export const MAX_LOG_LINES = 2000;

const base = `${config.api.urls.http.replace(/\/$/, "")}/control`;

/** What the collector said was wrong, in its own words. */
export class ControlError extends Error {
  readonly status?: number;
  constructor(message: string, status?: number) {
    super(message);
    this.status = status;
  }
}

const pendingDetect = new WeakMap<object, Promise<boolean>>();

async function call<T>(path: string, init?: RequestInit): Promise<T> {
  let response: Response;
  try {
    response = await fetch(`${base}${path}`, {
      cache: "no-store",
      ...init,
      headers: { accept: "application/json", ...init?.headers },
    });
  } catch {
    throw new ControlError("Vigil isn't answering. It may have been closed.");
  }
  const text = await response.text();
  let body: unknown = null;
  try {
    body = text ? JSON.parse(text) : null;
  } catch {
    // Not JSON: the public server answering instead of the private listener.
  }
  if (!response.ok) {
    const message =
      body && typeof body === "object" && "error" in body
        ? String((body as { error: unknown }).error)
        : `The request failed (${response.status}).`;
    throw new ControlError(message, response.status);
  }
  return body as T;
}

function send<T>(path: string, method: "POST" | "PUT", payload?: unknown) {
  return call<T>(path, {
    method,
    headers: payload === undefined ? {} : { "content-type": "application/json" },
    body: payload === undefined ? undefined : JSON.stringify(payload),
  });
}

export const useControlStore = defineStore("control", {
  state: () => ({
    /** Whether this page has a Settings page at all. Null until asked. */
    available: <boolean | null>null,
    status: <ControlStatus | null>null,
    settings: <Settings | null>null,
    update: <UpdateSnapshot | null>null,
    logs: <LogLine[]>[],
    newestLog: 0,
  }),
  getters: {
    hasActionableUpdate(state): boolean {
      const u = state.update;
      if (!u) return false;
      if (u.phase === "downloading" || u.phase === "ready" || u.phase === "installing") {
        return true;
      }
      if (u.phase === "available" && u.release) {
        const skipped = u.skipped_version?.replace(/^v/i, "").trim().toLowerCase();
        const ver = u.release.version.replace(/^v/i, "").trim().toLowerCase();
        return !skipped || skipped !== ver;
      }
      return false;
    },
  },
  actions: {
    /**
     * Finds out whether the control API is here. It is only on the
     * collector's private listener: the full dashboard's window's, or one
     * opened for development (VIGIL_CONTROL_PORT and VIGIL_CONTROL_TOKEN).
     * A browser on the public server gets a 404 and never sees a Settings
     * button.
     */
    async detect(): Promise<boolean> {
      if (this.available !== null) return this.available;
      const pending = pendingDetect.get(this.$state);
      if (pending) return pending;
      const request = (async () => {
        try {
          const status = await call<ControlStatus | null>("/status");
          this.available = !!status && typeof status.version === "string";
          if (this.available) this.status = status;
          return this.available;
        } catch (error) {
          // Only cache a permanent "no" when a listener answered definitively
          // (404 on the public server, 401/403 without a valid session). A
          // transient network or 5xx error leaves ``available`` unknown so a
          // later try can succeed once Vigil is back.
          if (error instanceof ControlError && error.status !== undefined && error.status < 500) {
            this.available = false;
          }
          return false;
        } finally {
          pendingDetect.delete(this.$state);
        }
      })();
      pendingDetect.set(this.$state, request);
      return request;
    },
    async refreshStatus() {
      this.status = await call<ControlStatus>("/status");
    },
    async loadSettings() {
      this.settings = await call<Settings>("/settings");
    },
    /** Saves the given keys and applies them to the running server. */
    async save(changes: Partial<Settings>) {
      const result = await send<{ settings: Settings; status: ControlStatus }>(
        "/settings",
        "PUT",
        changes,
      );
      this.settings = result.settings;
      this.status = result.status;
    },
    async server(action: ServerAction) {
      try {
        this.status = await send<ControlStatus>(`/server/${action}`, "POST");
      } catch (error) {
        // A failed start leaves a reason in the status worth showing.
        await this.refreshStatus().catch(() => {});
        throw error;
      }
    },
    async pollLogs() {
      const { lines, newest } = await call<{ lines: LogLine[]; newest: number }>(
        `/logs?after=${this.newestLog}`,
      );
      // The collector started again from line 1: start again here too.
      if (newest < this.newestLog) this.logs = [];
      if (lines.length > 0) {
        this.logs = [...this.logs, ...lines].slice(-MAX_LOG_LINES);
      }
      this.newestLog = newest;
    },
    open(target: OpenTarget) {
      return send<null>(`/open/${target}`, "POST");
    },
    async testAlert(payload?: TestAlertRequest): Promise<string> {
      const result = await send<{ message: string }>("/alerts/test", "POST", payload);
      return result?.message || "Test alert sent.";
    },
    async snoozeAlerts(minutes: number): Promise<ControlStatus> {
      this.status = await send<ControlStatus>("/alerts/snooze", "POST", { minutes });
      return this.status;
    },
    async refreshUpdate(): Promise<UpdateSnapshot> {
      this.update = await call<UpdateSnapshot>("/update");
      return this.update;
    },
    async checkUpdates(): Promise<UpdateSnapshot> {
      this.update = await send<UpdateSnapshot>("/update/check", "POST");
      return this.update;
    },
    async downloadUpdate(): Promise<UpdateSnapshot> {
      this.update = await send<UpdateSnapshot>("/update/download", "POST");
      return this.update;
    },
    async cancelUpdate(): Promise<UpdateSnapshot> {
      this.update = await send<UpdateSnapshot>("/update/cancel", "POST");
      return this.update;
    },
    async installUpdate(): Promise<UpdateSnapshot> {
      this.update = await send<UpdateSnapshot>("/update/install", "POST");
      return this.update;
    },
    async setUpdatePrefs(payload: UpdatePrefsRequest): Promise<UpdateSnapshot> {
      this.update = await send<UpdateSnapshot>("/update/prefs", "PUT", payload);
      return this.update;
    },
    openUpdateFolder() {
      return send<null>("/update/open-folder", "POST");
    },
    quit() {
      return send<null>("/quit", "POST");
    },
  },
});
