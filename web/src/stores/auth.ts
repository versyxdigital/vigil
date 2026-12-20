import { defineStore } from "pinia";
import { config } from "@/config";
import { useSystemStore } from "./system";

const authBase = `${config.api.urls.http.replace(/\/$/, "")}/auth`;

let inflightStatus: Promise<void> | null = null;

async function parseAuthStatus(
  res: Response,
): Promise<{ required?: boolean; authenticated?: boolean } | null> {
  const ct = res.headers.get("content-type") ?? "";
  if (!ct.includes("application/json")) return null;
  try {
    const body = (await res.json()) as { required?: unknown; authenticated?: unknown };
    return {
      required: typeof body.required === "boolean" ? body.required : undefined,
      authenticated: typeof body.authenticated === "boolean" ? body.authenticated : undefined,
    };
  } catch {
    return null;
  }
}

export const useAuthStore = defineStore("auth", {
  state: () => ({
    /** True when the collector's public server enforces an ``api_token``. */
    required: false,
    /** True when the browser holds a valid session cookie (or auth is disabled). */
    authenticated: true,
    /** True once ``checkStatus`` has settled at least once in this session. */
    checked: false,
    busy: false,
    error: "",
  }),
  getters: {
    /** True when the public server requires a token and the browser is not signed in. */
    locked: (state) => state.required && !state.authenticated,
  },
  actions: {
    /** Called when any public API endpoint responds with HTTP 401. */
    requireAuth() {
      this.required = true;
      this.authenticated = false;
      this.checked = true;
      this.error = "";
      useSystemStore().stop();
    },
    /** Quietly checks whether public auth is enabled and already satisfied.
     *  Deduplicates concurrent calls during startup. */
    async checkStatus() {
      if (inflightStatus) return inflightStatus;
      let run: Promise<void> | null = null;
      run = (async () => {
        try {
          const res = await fetch(`${authBase}/status`, {
            cache: "no-store",
            credentials: "same-origin",
          });
          if (!res.ok) return;
          const body = await parseAuthStatus(res);
          if (!body || typeof body.required !== "boolean") return;
          this.required = body.required;
          this.authenticated = body.required ? Boolean(body.authenticated) : true;
          if (this.required && !this.authenticated) {
            useSystemStore().stop();
          }
        } catch {
          // Older collectors or offline startup: keep default state.
        } finally {
          this.checked = true;
          if (inflightStatus === run) inflightStatus = null;
        }
      })();
      inflightStatus = run;
      return run;
    },
    /** Exchanges a public API token for an HttpOnly SameSite=Strict cookie. */
    async login(token: string): Promise<boolean> {
      const trimmed = token.trim();
      if (!trimmed) {
        this.error = "Enter the API token configured on this Vigil instance.";
        return false;
      }
      this.busy = true;
      this.error = "";
      try {
        const res = await fetch(authBase, {
          method: "POST",
          credentials: "same-origin",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ token: trimmed }),
        });
        if (res.ok) {
          const body = await parseAuthStatus(res);
          this.required = body?.required ?? true;
          this.authenticated = this.required ? (body?.authenticated ?? true) : true;
          this.checked = true;
          this.error = "";
          const system = useSystemStore();
          system.connect({ websocket: system.connectionType !== "http" });
          return true;
        }
        if (res.status === 401) {
          this.error = "Invalid API token.";
          return false;
        }
        this.error = `Could not verify token (HTTP ${res.status}).`;
        return false;
      } catch {
        this.error = "Could not reach the Vigil server.";
        return false;
      } finally {
        this.busy = false;
      }
    },
    /** Clears the HttpOnly auth cookie and locks the UI if auth is still required. */
    async logout() {
      this.busy = true;
      let nextRequired = this.required;
      let nextAuthenticated = false;
      try {
        const res = await fetch(authBase, {
          method: "DELETE",
          credentials: "same-origin",
        });
        if (res.ok) {
          const body = await parseAuthStatus(res);
          if (body && typeof body.required === "boolean") {
            nextRequired = body.required;
            nextAuthenticated = body.required ? Boolean(body.authenticated) : true;
          }
        }
      } catch {
        // Even if the network request fails, lock the local UI state.
      } finally {
        this.busy = false;
        this.required = nextRequired;
        this.authenticated = nextRequired ? nextAuthenticated : true;
        this.error = "";
        if (this.required && !this.authenticated) {
          useSystemStore().stop();
        }
      }
    },
  },
});
