<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { config } from "@/config";
import { useThemeStore } from "@/stores/theme";
import { useTempUnitStore } from "@/stores/tempUnit";
import { useSystemStore } from "@/stores/system";
import { useControlStore } from "@/stores/control";
import { useAuthStore } from "@/stores/auth";
import { useWindowFrame } from "@/composables/useWindowFrame";
import { useCompactLayout } from "@/composables/useCompactLayout";
import type { ConnectionStatus } from "@/interfaces/types/ConnectionTypes";
import type { ServiceState } from "@/composables/useProbes";
import type { Incident } from "@/composables/useEvents";
import { buildDiagnosticsJson, buildDiagnosticsMarkdown } from "@/utilities/diagnostics";
import PageHeader from "@/components/PageHeader.vue";
import SiteLogo from "@/components/SiteLogo.vue";

const theme = useThemeStore();
const tempUnit = useTempUnitStore();
const system = useSystemStore();
const control = useControlStore();
const auth = useAuthStore();
const frame = useWindowFrame();
const { compact } = useCompactLayout();

const exportOpen = ref(false);
const exportCopied = ref(false);
const exportBusy = ref(false);
let copiedTimer: ReturnType<typeof setTimeout> | null = null;
let updateFollowupTimer: ReturnType<typeof setTimeout> | null = null;

const updatePillText = computed(() => {
  const u = control.update;
  if (!u || !control.hasActionableUpdate) return "";
  const ver = u.release?.version || u.staged?.version || "";
  if (u.phase === "ready") return ver ? `Install v${ver}` : "Install update";
  if (u.phase === "downloading") return ver ? `Downloading v${ver}…` : "Downloading…";
  return ver ? `v${ver}` : "Update";
});

watch(
  () => control.available,
  (avail) => {
    if (!avail) return;
    if (control.update === null) {
      control.refreshUpdate().catch(() => {});
    }
    // One-shot follow-up right after the collector's 5 s startup update check.
    if (updateFollowupTimer !== null) clearTimeout(updateFollowupTimer);
    updateFollowupTimer = setTimeout(() => {
      if (control.available && (!control.update || control.update.phase === "idle" || control.update.phase === "checking")) {
        control.refreshUpdate().catch(() => {});
      }
    }, 7000);
  },
  { immediate: true },
);

const canExport = computed(() => Boolean(system.data?.cpu) && !auth.locked);

function closeExportOnOutsideClick(event: MouseEvent) {
  if (!exportOpen.value) return;
  const target = event.target as Element | null;
  if (!target?.closest(".export-wrap")) exportOpen.value = false;
}

function closeExportOnEscape(event: KeyboardEvent) {
  if (event.key === "Escape") exportOpen.value = false;
}

onMounted(() => {
  document.addEventListener("click", closeExportOnOutsideClick);
  document.addEventListener("keydown", closeExportOnEscape);
});

onBeforeUnmount(() => {
  document.removeEventListener("click", closeExportOnOutsideClick);
  document.removeEventListener("keydown", closeExportOnEscape);
  if (copiedTimer !== null) clearTimeout(copiedTimer);
  if (updateFollowupTimer !== null) clearTimeout(updateFollowupTimer);
});

async function fetchSnapshotExtras(): Promise<{
  probes: ServiceState[];
  incidents: Incident[];
  unauthorized: boolean;
}> {
  const base = config.api.urls.http.replace(/\/$/, "");
  const slowMs = config.services.thresholds.slow;
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 1500);
  try {
    const [probesRes, eventsRes] = await Promise.allSettled([
      fetch(`${base}/probes`, { cache: "no-store", credentials: "same-origin", signal: controller.signal }),
      fetch(`${base}/events?limit=20`, { cache: "no-store", credentials: "same-origin", signal: controller.signal }),
    ]);
    if (
      (probesRes.status === "fulfilled" && probesRes.value.status === 401) ||
      (eventsRes.status === "fulfilled" && eventsRes.value.status === 401)
    ) {
      auth.requireAuth();
      return { probes: [], incidents: [], unauthorized: true };
    }
    let probes: ServiceState[] = [];
    if (probesRes.status === "fulfilled" && probesRes.value.ok) {
      const body = (await probesRes.value.json()) as {
        probes?: Array<{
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
        }>;
      };
      if (Array.isArray(body.probes)) {
        probes = body.probes.map((p) => ({
          name: p.name,
          url: p.url,
          status: !p.ok ? "offline" : p.latency_ms >= slowMs ? "slow" : "online",
          latency: p.latency_ms,
          statusCode: p.status_code,
          expectedStatus:
            typeof p.expected_status === "string" && p.expected_status.trim()
              ? p.expected_status.trim()
              : null,
          error: p.error,
          checkedAt: Date.now(),
          tlsExpiryDays: typeof p.tls_expiry_days === "number" ? p.tls_expiry_days : null,
          uptimePercent: typeof p.uptime_percent === "number" ? p.uptime_percent : null,
          historyMs: Array.isArray(p.history_ms) ? p.history_ms : [],
        }));
      }
    }
    let incidents: Incident[] = [];
    if (eventsRes.status === "fulfilled" && eventsRes.value.ok) {
      const body = (await eventsRes.value.json()) as { events?: Incident[] };
      if (Array.isArray(body.events)) incidents = body.events;
    }
    return { probes, incidents, unauthorized: false };
  } finally {
    clearTimeout(timer);
  }
}

async function copyDiagnosticsMarkdown() {
  if (exportBusy.value || !canExport.value) return;
  exportBusy.value = true;
  exportOpen.value = false;
  try {
    const { probes, incidents, unauthorized } = await fetchSnapshotExtras();
    if (unauthorized) return;
    const md = buildDiagnosticsMarkdown({
      system: system.data,
      realtime: system.realtime,
      live: system.live,
      probes,
      incidents,
      version: control.status?.version,
      generatedAt: new Date().toISOString(),
    });
    let ok = false;
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(md);
      ok = true;
    } else {
      const ta = document.createElement("textarea");
      ta.value = md;
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      ok = document.execCommand("copy");
      document.body.removeChild(ta);
    }
    if (ok) {
      exportCopied.value = true;
      if (copiedTimer !== null) clearTimeout(copiedTimer);
      copiedTimer = setTimeout(() => {
        exportCopied.value = false;
      }, 2000);
    }
  } catch {
    // Clipboard denied or unavailable; fail silently without disrupting live UI.
  } finally {
    exportBusy.value = false;
  }
}

async function downloadDiagnosticsJson() {
  if (exportBusy.value || !canExport.value) return;
  exportBusy.value = true;
  exportOpen.value = false;
  try {
    const { probes, incidents, unauthorized } = await fetchSnapshotExtras();
    if (unauthorized) return;
    const now = new Date();
    const payload = buildDiagnosticsJson({
      system: system.data,
      realtime: system.realtime,
      live: system.live,
      probes,
      incidents,
      version: control.status?.version,
      generatedAt: now.toISOString(),
    });
    const stamp = now.toISOString().replace(/[-:]/g, "").replace(/\..+$/, "").replace("T", "-");
    const blob = new Blob([JSON.stringify(payload, null, 2)], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = url;
    link.download = `vigil-diagnostics-${stamp}.json`;
    document.body.appendChild(link);
    link.click();
    document.body.removeChild(link);
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  } finally {
    exportBusy.value = false;
  }
}

// What the status chip says for each state of the dashboard's data.
const pollSeconds = config.services.pollInterval / 1000;
const STATUS: Record<ConnectionStatus, { text: string; title: string }> = {
  live: { text: "LIVE", title: "Live readings are arriving" },
  connecting: { text: "CONNECTING", title: "Opening the live feed" },
  reconnecting: {
    text: "RECONNECTING",
    title: "The live feed was lost. Trying again, with the last snapshot shown meanwhile",
  },
  static: { text: "STATIC", title: `A snapshot, read again every ${pollSeconds} seconds` },
  offline: {
    text: "OFFLINE",
    title: `The snapshot couldn't be read again. Trying every ${pollSeconds} seconds`,
  },
};

// In the full dashboard's window this bar is the title bar: pressing an
// empty part of it moves the window, and a double press maximises it or
// puts it back.
function barPressed(event: MouseEvent) {
  if (!frame.framed.value || event.button !== 0) return;
  const target = event.target as Element | null;
  if (
    target?.closest(
      "a, button, input, label, .export-wrap, .theme-segmented, .unit-segmented, .window-buttons, .resize-edge",
    )
  ) {
    return;
  }
  frame.ask(event.detail === 2 ? "maximize" : "drag");
}
const node = computed(() => {
  const region = config.app.deployment.region;
  const instance = config.app.deployment.instance;
  if (!region && !instance) return null;
  return [region, instance].filter(Boolean).join(" · ").toUpperCase();
});
</script>

<template>
  <nav
    class="navbar navbar-expand-lg site-navbar"
    :class="{ 'is-window': frame.framed.value, 'is-compact': compact }"
    @mousedown="barPressed"
  >
    <div class="container-fluid py-2 nav-container">
      <RouterLink class="navbar-brand d-flex align-items-center gap-3" to="/">
        <SiteLogo />
        <!-- In the full dashboard's window the bar is a title bar: the mark
             alone. -->
        <PageHeader
          v-if="!frame.framed.value"
          :decor-title="config.app.name"
          :title="config.app.title"
          compact
        />
      </RouterLink>
      <button
        class="navbar-toggler"
        type="button"
        data-bs-toggle="collapse"
        data-bs-target="#navbarSupportedContent"
        aria-controls="navbarSupportedContent"
        aria-expanded="false"
        aria-label="Toggle navigation"
      >
        <span class="navbar-toggler-icon"></span>
      </button>
      <div class="collapse navbar-collapse" id="navbarSupportedContent">
        <ul class="navbar-nav me-auto mb-0"></ul>

        <div class="nav-controls">
          <!-- Status indicator: the mode chosen with the live switch, and
               whether its data is coming. -->
          <span
            v-if="$route.name !== 'settings'"
            class="status-indicator"
            :class="[`status-${system.status}`, { 'status-chip': !frame.framed.value }]"
            :title="STATUS[system.status].title"
            role="status"
          >
            <span class="status-dot" aria-hidden="true"></span>
            <span :class="{ 'visually-hidden': frame.framed.value }">{{ STATUS[system.status].text }}</span>
          </span>

          <!-- Node identifier -->
          <span v-if="node" class="node-chip" :title="node">
            <font-awesome-icon icon="fa-solid fa-server" class="node-icon" />
            <span class="node-text">{{ node }}</span>
          </span>

          <span class="control-divider" aria-hidden="true"></span>

          <!-- Diagnostics export (hidden in compact narrow frame) -->
          <div
            v-if="!compact && $route.name !== 'settings' && canExport"
            class="export-wrap"
          >
            <button
              type="button"
              class="nav-button"
              :class="{ 'is-copied': exportCopied }"
              :title="exportCopied ? 'Diagnostics copied' : 'Export diagnostics'"
              aria-label="Export diagnostics"
              :aria-expanded="exportOpen"
              :disabled="exportBusy"
              @click.stop="exportOpen = !exportOpen"
            >
              <font-awesome-icon
                :icon="exportCopied ? 'fa-solid fa-check' : 'fa-solid fa-clipboard'"
              />
            </button>
            <div v-if="exportOpen" class="export-menu" role="menu">
              <button
                type="button"
                class="export-item"
                role="menuitem"
                @click="copyDiagnosticsMarkdown"
              >
                <font-awesome-icon icon="fa-solid fa-copy" />
                <span>Copy Markdown</span>
              </button>
              <button
                type="button"
                class="export-item"
                role="menuitem"
                @click="downloadDiagnosticsJson"
              >
                <font-awesome-icon icon="fa-solid fa-download" />
                <span>Download JSON</span>
              </button>
            </div>
          </div>

          <!-- Sign out (shown only on remote sessions protected by api_token) -->
          <button
            v-if="auth.required && auth.authenticated && !frame.framed.value"
            type="button"
            class="nav-button"
            title="Sign out"
            aria-label="Sign out"
            @click="auth.logout()"
          >
            <font-awesome-icon icon="fa-solid fa-right-from-bracket" />
          </button>

          <!-- Update badge (shown when control API reports an actionable release) -->
          <button
            v-if="control.available && control.hasActionableUpdate && frame.framed.value && $route.name !== 'settings'"
            type="button"
            class="update-chip"
            :class="{ 'is-ready': control.update?.phase === 'ready' }"
            :title="`Vigil update ${updatePillText}`"
            @click="frame.ask('updates')"
          >
            <font-awesome-icon icon="fa-solid fa-download" />
            <span v-if="!compact">{{ updatePillText }}</span>
          </button>
          <RouterLink
            v-else-if="control.available && control.hasActionableUpdate && $route.name !== 'settings'"
            class="update-chip"
            :class="{ 'is-ready': control.update?.phase === 'ready' }"
            to="/settings#updates"
            :title="`Vigil update ${updatePillText}`"
          >
            <font-awesome-icon icon="fa-solid fa-download" />
            <span v-if="!compact">{{ updatePillText }}</span>
          </RouterLink>

          <!-- Settings: in the full dashboard's window, where it is a
               window of its own that the collector opens. -->
          <button
            v-if="control.available && frame.framed.value && $route.name !== 'settings'"
            type="button"
            class="nav-button"
            title="Settings"
            aria-label="Settings"
            @click="frame.ask('settings')"
          >
            <font-awesome-icon icon="fa-solid fa-gear" />
          </button>
          <!-- The same settings as a page, where there is no such window
               to ask for: a browser on a private listener, in development
               (VIGIL_CONTROL_PORT and VIGIL_CONTROL_TOKEN). -->
          <RouterLink
            v-else-if="control.available"
            class="nav-button"
            :to="$route.name === 'settings' ? '/' : '/settings'"
            :title="$route.name === 'settings' ? 'Back to the dashboard' : 'Settings'"
            :aria-label="$route.name === 'settings' ? 'Back to the dashboard' : 'Settings'"
          >
            <font-awesome-icon
              :icon="$route.name === 'settings' ? 'fa-solid fa-gauge-high' : 'fa-solid fa-gear'"
            />
          </RouterLink>

          <!-- Display temperature unit selector: °C / °F -->
          <div class="unit-segmented" role="radiogroup" aria-label="Temperature unit">
            <button
              type="button"
              role="radio"
              class="unit-segment"
              :class="{ 'is-active': tempUnit.unit === 'c' }"
              :aria-checked="tempUnit.unit === 'c'"
              title="Show temperatures in Celsius (°C)"
              aria-label="Celsius"
              @click="tempUnit.choose('c')"
            >
              °C
            </button>
            <button
              type="button"
              role="radio"
              class="unit-segment"
              :class="{ 'is-active': tempUnit.unit === 'f' }"
              :aria-checked="tempUnit.unit === 'f'"
              title="Show temperatures in Fahrenheit (°F)"
              aria-label="Fahrenheit"
              @click="tempUnit.choose('f')"
            >
              °F
            </button>
          </div>

          <!-- Theme mode selector: Dark / Light / Auto -->
          <div class="theme-segmented" role="radiogroup" aria-label="Theme">
            <button
              type="button"
              role="radio"
              class="theme-segment"
              :class="{ 'is-active': theme.theme === 'dark' }"
              :aria-checked="theme.theme === 'dark'"
              title="Dark theme (T)"
              aria-label="Dark theme"
              @click="theme.choose('dark')"
            >
              <font-awesome-icon icon="fa-solid fa-moon" />
            </button>
            <button
              type="button"
              role="radio"
              class="theme-segment"
              :class="{ 'is-active': theme.theme === 'light' }"
              :aria-checked="theme.theme === 'light'"
              title="Light theme (T)"
              aria-label="Light theme"
              @click="theme.choose('light')"
            >
              <font-awesome-icon icon="fa-solid fa-sun" />
            </button>
            <button
              type="button"
              role="radio"
              class="theme-segment"
              :class="{ 'is-active': theme.theme === 'auto' }"
              :aria-checked="theme.theme === 'auto'"
              :title="
                theme.theme === 'auto'
                  ? `Auto (${theme.active === 'dark' ? 'Dark' : 'Light'}) · Follow system theme (T)`
                  : 'Follow system theme (T)'
              "
              aria-label="Follow system theme"
              @click="theme.choose('auto')"
            >
              <font-awesome-icon icon="fa-solid fa-circle-half-stroke" />
            </button>
          </div>

          <!-- Connection mode toggle -->
          <label
            v-if="$route.name !== 'settings'"
            class="nav-toggle"
            title="Toggle live websocket"
            aria-label="Toggle live websocket"
          >
            <input
              type="checkbox"
              @change="system.toggle"
              :checked="system.connectionType === 'websocket'"
            />
            <span class="nav-toggle-track">
              <font-awesome-icon
                icon="fa-solid fa-bolt"
                class="track-icon track-icon-left"
              />
              <font-awesome-icon
                icon="fa-solid fa-pause"
                class="track-icon track-icon-right"
              />
              <span class="nav-toggle-thumb"></span>
            </span>
          </label>
        </div>
      </div>
    </div>

    <!-- The window's own buttons: the full dashboard's window has no title
         bar but this one. -->
    <template v-if="frame.framed.value">
      <div class="window-buttons">
        <button
          type="button"
          class="window-button"
          title="Minimise"
          aria-label="Minimise"
          @click="frame.ask('minimize')"
        >
          <svg viewBox="0 0 10 10" aria-hidden="true"><path d="M0 5.5h10" /></svg>
        </button>
        <button
          type="button"
          class="window-button"
          :title="frame.maximized.value ? 'Restore' : 'Maximise'"
          :aria-label="frame.maximized.value ? 'Restore' : 'Maximise'"
          @click="frame.ask('maximize')"
        >
          <svg v-if="frame.maximized.value" viewBox="0 0 10 10" aria-hidden="true">
            <path d="M2.5 2.5v-2h7v7h-2M0.5 2.5h7v7h-7z" />
          </svg>
          <svg v-else viewBox="0 0 10 10" aria-hidden="true">
            <path d="M0.5 0.5h9v9h-9z" />
          </svg>
        </button>
        <button
          type="button"
          class="window-button window-close"
          title="Close"
          aria-label="Close"
          @click="frame.ask('close')"
        >
          <svg viewBox="0 0 10 10" aria-hidden="true"><path d="M0.5 0.5l9 9M9.5 0.5l-9 9" /></svg>
        </button>
      </div>
      <!-- The sides and bottom of the window have Windows' own resize
           borders. The top edge is this bar, so it does the same job. -->
      <template v-if="!frame.maximized.value">
        <div class="resize-edge resize-top" @mousedown.left.prevent="frame.ask('resize:top')"></div>
        <div
          class="resize-edge resize-top-left"
          @mousedown.left.prevent="frame.ask('resize:top-left')"
        ></div>
        <div
          class="resize-edge resize-top-right"
          @mousedown.left.prevent="frame.ask('resize:top-right')"
        ></div>
      </template>
    </template>
  </nav>
</template>

<style scoped>
.site-navbar {
  background: var(--chrome-bg);
  color: var(--chrome-text);
  position: sticky;
  top: 0;
  z-index: 1030;
  border-bottom: 1px solid var(--chrome-edge);
}
.nav-container { position: relative; z-index: 1; }

.navbar-toggler {
  border-color: rgba(255, 255, 255, 0.15);
  padding: 0.35rem 0.55rem;
}
.navbar-toggler-icon {
  filter: invert(1);
  opacity: 0.8;
}

/* ---------- Right-side controls ---------- */
.nav-controls {
  display: flex;
  align-items: center;
  gap: 0.6rem;
  flex-wrap: wrap;
  justify-content: flex-end;
}

.control-divider {
  width: 1px;
  height: 22px;
  background: var(--chrome-edge);
  margin: 0 0.1rem;
}

/* ---------- Status chip ---------- */
.status-indicator {
  display: inline-flex;
  align-items: center;
  gap: 0.45rem;
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  font-weight: 700;
  letter-spacing: 0.16em;
  white-space: nowrap;
}
.status-chip {
  padding: 0.32rem 0.7rem;
  border: 1px solid var(--chrome-edge);
  border-radius: 6px;
}
.status-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: currentColor;
}
.status-live         { color: #34d399; }
.status-connecting   { color: var(--chrome-muted); }
.status-reconnecting { color: #f87171; }
.status-static       { color: #eab54f; }
.status-offline      { color: #f87171; }
/* ---------- Node identifier chip ---------- */
.node-chip {
  display: inline-flex;
  align-items: center;
  gap: 0.45rem;
  padding: 0.32rem 0.7rem;
  border-radius: 6px;
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  font-weight: 600;
  letter-spacing: 0.06em;
  color: var(--chrome-text);
  background: var(--chrome-control);
  border: 1px solid var(--chrome-control);
  max-width: 220px;
  overflow: hidden;
}
.node-icon { font-size: var(--fs-caption); color: var(--chrome-muted); flex-shrink: 0; }
.node-text { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }

/* ---------- Settings button ---------- */
.nav-button {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 30px;
  height: 24px;
  border-radius: 999px;
  color: var(--chrome-text);
  font-size: var(--fs-caption);
  background: var(--chrome-control);
  border: 1px solid var(--chrome-edge);
  transition: background 0.2s ease, border-color 0.2s ease, color 0.2s ease;
}
/* As a button rather than a link, it brings padding of its own. */
button.nav-button {
  padding: 0;
  font: inherit;
  cursor: pointer;
}
.nav-button:hover,
.nav-button:focus-visible {
  color: #ffffff;
  background: var(--chrome-edge);
  border-color: var(--chrome-accent);
}
.nav-button.is-copied {
  color: #34d399;
  border-color: #34d399;
}

.update-chip {
  display: inline-flex;
  align-items: center;
  gap: 0.35rem;
  height: 24px;
  padding: 0 0.55rem;
  border-radius: 999px;
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  font-weight: 600;
  color: #c4b5fd;
  background: rgba(139, 92, 246, 0.16);
  border: 1px solid rgba(139, 92, 246, 0.42);
  text-decoration: none;
  cursor: pointer;
  transition: background 0.2s ease, border-color 0.2s ease, color 0.2s ease;
}
.update-chip:hover,
.update-chip:focus-visible {
  color: #ffffff;
  background: rgba(139, 92, 246, 0.28);
  border-color: rgba(167, 139, 250, 0.75);
}
.update-chip.is-ready {
  color: #34d399;
  background: rgba(52, 211, 153, 0.14);
  border-color: rgba(52, 211, 153, 0.45);
}

.export-wrap {
  position: relative;
  display: inline-flex;
  align-items: center;
}
.export-menu {
  position: absolute;
  top: calc(100% + 6px);
  right: 0;
  z-index: 1080;
  min-width: 162px;
  padding: 4px;
  border-radius: 8px;
  background: var(--bg-surface);
  border: 1px solid var(--border-default);
  box-shadow: 0 12px 30px rgba(0, 0, 0, 0.35);
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.export-item {
  display: flex;
  align-items: center;
  gap: 0.55rem;
  width: 100%;
  padding: 0.45rem 0.65rem;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: var(--text-primary);
  font-size: var(--fs-caption);
  font-weight: 500;
  text-align: left;
  cursor: pointer;
}
.export-item:hover {
  background: var(--bg-hover);
  color: var(--accent-ink);
}

/* ---------- Title bar of the full dashboard's window ---------- */
/* One slim row, as on any desktop program: the mark on the left, then the
   dashboard's controls and the window's own buttons on the right. */
.site-navbar.is-window {
  --bar-height: 40px;
  /* Above the loading overlay: the window must always be movable and
     closable, whatever the page is doing. */
  z-index: 1060;
  flex: 0 0 auto;
  min-height: var(--bar-height);
  padding: 0;
  border-bottom-color: rgba(255, 255, 255, 0.06);
  user-select: none;
  box-shadow: none !important;
}
.is-window .nav-container {
  flex-wrap: nowrap;
  height: var(--bar-height);
  /* The right-hand side is the window buttons'. */
  padding: 0 calc(138px + 0.6rem) 0 0.75rem !important;
}
.is-window .navbar-brand {
  margin: 0;
  padding: 0;
}
.is-window .navbar-brand :deep(.site-logo) {
  width: 24px;
  height: 24px;
}
/* Never folds into a menu: the row is short enough at any window size. */
.is-window .navbar-toggler { display: none; }
.is-window .navbar-collapse {
  display: flex !important;
  flex-basis: auto;
  min-width: 0;
  padding-top: 0;
}
.is-window .nav-controls {
  flex-wrap: nowrap;
  justify-content: flex-end;
  gap: 0.5rem;
  min-width: 0;
}
.is-window .control-divider { display: block; height: 16px; }
.is-window .node-chip {
  padding: 0.2rem 0.55rem;
}
.is-window .node-chip { min-width: 0; }

.window-buttons {
  position: absolute;
  top: 0;
  right: 0;
  z-index: 2;
  display: flex;
}
.window-button {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 46px;
  height: var(--bar-height);
  padding: 0;
  border: 0;
  background: transparent;
  color: var(--chrome-text);
  transition: background 0.12s ease, color 0.12s ease;
}
.window-button svg {
  width: 10px;
  height: 10px;
  fill: none;
  stroke: currentColor;
  stroke-width: 1;
  shape-rendering: crispEdges;
}
.window-close svg { shape-rendering: geometricPrecision; }
.window-button:hover {
  background: var(--chrome-edge);
  color: #ffffff;
}
.window-button:active { background: rgba(255, 255, 255, 0.16); }
.window-button:focus-visible {
  outline: 2px solid var(--chrome-accent);
  outline-offset: -2px;
}
.window-close:hover {
  background: #c42b1c;
  color: #ffffff;
}
.window-close:active { background: #b3271a; }

.resize-edge {
  position: absolute;
  top: 0;
  z-index: 3;
}
.resize-top {
  left: 0;
  right: 0;
  height: 4px;
  cursor: ns-resize;
}
.resize-top-left,
.resize-top-right {
  width: 10px;
  height: 10px;
}
.resize-top-left {
  left: 0;
  cursor: nwse-resize;
}
.resize-top-right {
  right: 0;
  cursor: nesw-resize;
}

/* ---------- The bar of the narrow window ---------- */
/* Everything a size down, so the bar is in proportion to the compact
   dashboard beneath it (see useCompactLayout). */
.site-navbar.is-compact { --bar-height: 32px; }
.is-compact .nav-container {
  padding: 0 calc(108px + 0.2rem) 0 0.45rem !important;
}
.is-compact .navbar-brand :deep(.site-logo) {
  width: 20px;
  height: 20px;
}
.is-compact .nav-controls { gap: 0.2rem; }
.is-compact .control-divider { display: none; }
.is-compact .status-dot {
  width: 6px;
  height: 6px;
}
.is-compact .node-chip { display: none; }
.is-compact .update-chip {
  width: 22px;
  height: 20px;
  padding: 0;
  justify-content: center;
  font-size: 10px;
}
.is-compact .nav-button {
  width: 22px;
  height: 20px;
  font-size: 10px;
  background: rgba(255, 255, 255, 0.035);
  border-color: rgba(255, 255, 255, 0.06);
}
.is-compact .nav-button:hover,
.is-compact .nav-button:focus-visible {
  background: rgba(255, 255, 255, 0.09);
  border-color: rgba(255, 255, 255, 0.14);
}
.is-compact .nav-toggle-track {
  width: 36px;
  height: 20px;
  padding: 0 4px;
  background: rgba(255, 255, 255, 0.035);
  border-color: rgba(255, 255, 255, 0.06);
}
.is-compact .nav-toggle:hover .nav-toggle-track {
  background: rgba(255, 255, 255, 0.09);
  border-color: rgba(167, 139, 250, 0.45);
}
.is-compact .nav-toggle input:checked ~ .nav-toggle-track {
  border-color: rgba(167, 139, 250, 0.35);
}
.is-compact .track-icon { font-size: 8px; }
.is-compact .nav-toggle-thumb {
  width: 14px;
  height: 14px;
}
.is-compact .nav-toggle input:checked ~ .nav-toggle-track .nav-toggle-thumb {
  transform: translateX(16px);
}
.is-compact .theme-segmented,
.is-compact .unit-segmented {
  height: 20px;
  padding: 1px;
  background: rgba(255, 255, 255, 0.035);
  border-color: rgba(255, 255, 255, 0.06);
}
.is-compact .theme-segment {
  width: 18px;
  height: 16px;
  font-size: 9px;
}
.is-compact .unit-segment {
  min-width: 19px;
  padding: 0 2px;
  height: 16px;
  font-size: 9px;
}
.is-compact .window-button { width: 36px; }

/* ---------- Display unit & theme segmented controls ---------- */
.theme-segmented,
.unit-segmented {
  display: inline-flex;
  align-items: center;
  gap: 1px;
  height: 24px;
  padding: 2px;
  border-radius: 999px;
  background: var(--chrome-control);
  border: 1px solid var(--chrome-edge);
}
.theme-segment,
.unit-segment {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  height: 18px;
  padding: 0;
  border: 0;
  border-radius: 999px;
  background: transparent;
  color: var(--chrome-muted);
  font-size: var(--fs-micro);
  cursor: pointer;
  transition: background 0.16s ease, color 0.16s ease;
}
.theme-segment {
  width: 22px;
}
.unit-segment {
  min-width: 24px;
  padding: 0 4px;
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-weight: 700;
  line-height: 1;
}
.theme-segment:hover,
.unit-segment:hover {
  color: var(--chrome-text);
  background: rgba(255, 255, 255, 0.08);
}
.theme-segment.is-active,
.unit-segment.is-active {
  background: var(--chrome-selection);
  color: var(--chrome-accent);
}
.theme-segment:focus-visible,
.unit-segment:focus-visible {
  outline: 2px solid var(--chrome-accent);
  outline-offset: 1px;
}
/* ---------- Toggle switches ---------- */
.nav-toggle {
  position: relative;
  display: inline-flex;
  align-items: center;
  cursor: pointer;
  margin: 0;
}
.nav-toggle input {
  position: absolute;
  opacity: 0;
  pointer-events: none;
}

.nav-toggle-track {
  position: relative;
  display: inline-flex;
  align-items: center;
  justify-content: space-between;
  width: 50px;
  height: 24px;
  padding: 0 6px;
  border-radius: 999px;
  background: var(--chrome-control);
  border: 1px solid var(--chrome-edge);
  transition: background 0.2s ease, border-color 0.2s ease;
}
.nav-toggle:hover .nav-toggle-track {
  background: var(--chrome-edge);
  border-color: var(--chrome-accent);
}

.track-icon {
  font-size: var(--fs-micro);
  z-index: 1;
  transition: color 0.2s ease;
}
.track-icon-left  { color: var(--chrome-muted); }
.track-icon-right { color: var(--chrome-muted); }

.nav-toggle-thumb {
  position: absolute;
  top: 2px;
  left: 2px;
  width: 18px;
  height: 18px;
  background: var(--chrome-text);
  border-radius: 50%;
  transition: transform 0.25s cubic-bezier(0.34, 1.56, 0.64, 1);
}
.nav-toggle input:checked ~ .nav-toggle-track .nav-toggle-thumb {
  transform: translateX(26px);
}
.nav-toggle input:focus-visible ~ .nav-toggle-track {
  outline: 2px solid var(--chrome-accent);
  outline-offset: 2px;
}
.nav-toggle input:checked ~ .nav-toggle-track {
  background: var(--chrome-selection);
  border-color: var(--chrome-accent);
}
.nav-toggle input:checked ~ .nav-toggle-track .nav-toggle-thumb { background: var(--accent); }
.nav-toggle input:checked ~ .nav-toggle-track .track-icon-right { color: var(--accent-on); }

/* ---------- Mobile ---------- */
@media (max-width: 991.98px) {
  .navbar-collapse { padding-top: 0.75rem; }
  .nav-controls {
    justify-content: flex-start;
    gap: 0.5rem;
  }
  .control-divider { display: none; }
  .node-chip { max-width: 100%; }
}

@media (max-width: 575.98px) {
  .nav-container { padding: 0.5rem !important; }
  .navbar-brand { gap: 0 !important; }
  .status-chip,
  .node-chip {
    padding: 0.28rem 0.55rem;
    letter-spacing: 0.1em;
  }
}
</style>
