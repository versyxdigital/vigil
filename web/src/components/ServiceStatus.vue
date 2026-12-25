<script setup lang="ts">
import { computed, getCurrentInstance } from "vue";
import type { Pinia } from "pinia";
import SectionHeader from "@/components/SectionHeader.vue";
import { serviceLabel as labelFor, useProbes, type ServiceState } from "@/composables/useProbes";
import { useWindowFrame } from "@/composables/useWindowFrame";
import { useControlStore } from "@/stores/control";
import { config } from "@/config";

const LATENCY_SCALE_MS = 1500;
const SLOW_MS = config.services.thresholds.slow;

const pinia = getCurrentInstance()?.appContext.config.globalProperties.$pinia as
  | Pinia
  | undefined;
const control = pinia ? useControlStore(pinia) : null;
const { framed, ask } = useWindowFrame();
const { state, overall, now, loaded, refreshing, refresh } = useProbes();

const subtitle = computed(() => {
  if (!loaded.value) return "Checking…";
  if (state.value.length === 0) return "No checks configured";
  return `${state.value.length} monitored`;
});
const canOpenControlSettings = computed(() => !framed.value && Boolean(control?.available));

function openNativeSettings() {
  ask("settings");
}

function isWebUrl(url: string): boolean {
  return /^https?:\/\//i.test(url);
}

function isTcpUrl(url: string): boolean {
  return /^tcp:\/\//i.test(url);
}

function codeBadgeClass(svc: ServiceState): string {
  if (svc.status === "offline") return "code-mismatch";
  if (svc.statusCode == null) return "";
  if (svc.expectedStatus && svc.statusCode >= 400) return "code-2xx";
  return `code-${Math.floor(svc.statusCode / 100)}xx`;
}

function codeBadgeTitle(svc: ServiceState): string | undefined {
  if (svc.statusCode == null) return undefined;
  if (svc.status === "offline") {
    const expected = svc.expectedStatus?.trim() || null;
    const err = svc.error?.trim() || null;
    if (err && (!expected || err !== `expected ${expected}`)) {
      return `HTTP ${svc.statusCode} (${err})`;
    }
    if (expected) {
      return `HTTP ${svc.statusCode} (expected ${expected})`;
    }
    return `HTTP ${svc.statusCode}`;
  }
  if (svc.expectedStatus) {
    return `HTTP ${svc.statusCode} (matches expected ${svc.expectedStatus})`;
  }
  return `HTTP ${svc.statusCode}`;
}

function offlineDetail(svc: ServiceState): string {
  return svc.error || (svc.statusCode != null ? `HTTP ${svc.statusCode}` : "no response");
}

function tlsTone(days: number): "ok" | "warn" | "crit" {
  if (days <= 3) return "crit";
  if (days <= 14) return "warn";
  return "ok";
}

function tlsLabel(days: number): string {
  if (days < 0) return "TLS expired";
  return `TLS ${days}d`;
}

function tlsTitle(days: number): string {
  if (days < 0) return `Leaf TLS certificate expired ${-days} day(s) ago`;
  if (days === 0) return "Leaf TLS certificate expires today";
  return `Leaf TLS certificate expires in ${days} day(s)`;
}

function historyBarClass(ms: number | null): string {
  if (ms === null) return "is-down";
  return ms >= SLOW_MS ? "is-slow" : "is-ok";
}

function historyBarTitle(ms: number | null): string {
  return ms === null ? "Offline" : `${ms} ms`;
}

function latencyPercent(ms: number | null): number {
  if (ms == null) return 0;
  return Math.min(100, Math.max(3, (ms / LATENCY_SCALE_MS) * 100));
}

function relTime(ts: number | null): string {
  if (ts == null) return "";
  const sec = Math.max(0, Math.floor((now.value - ts) / 1000));
  if (sec < 5) return "just now";
  if (sec < 60) return `${sec}s ago`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min}m ago`;
  const hr = Math.floor(min / 60);
  return `${hr}h ago`;
}
</script>

<template>
  <div class="card panel-card">
    <SectionHeader
      title="Service Status"
      :subtitle="subtitle"
      icon="fa-solid fa-heart-pulse"
    >
      <template #right>
        <span class="overall-pill" :class="`tone-${overall.tone}`">
          <span class="overall-pill-dot"></span>
          {{ overall.label }}
        </span>
      </template>
    </SectionHeader>

    <div class="service-list">
      <div v-if="!loaded" class="service-empty" role="status">
        <span class="empty-title">Checking configured services…</span>
      </div>
      <div v-else-if="state.length === 0" class="service-empty">
        <div class="empty-icon" aria-hidden="true">
          <font-awesome-icon icon="fa-solid fa-heart-pulse" />
        </div>
        <div class="empty-title">No service checks configured</div>
        <p class="empty-desc">
          Monitor HTTP, HTTPS or TCP endpoints for availability, latency and TLS expiry.
        </p>
        <div class="empty-actions">
          <button
            v-if="framed"
            type="button"
            class="empty-btn empty-btn-primary"
            @click="openNativeSettings"
          >
            <font-awesome-icon icon="fa-solid fa-gear" />
            <span>Configure in Settings</span>
          </button>
          <RouterLink
            v-else-if="canOpenControlSettings"
            to="/settings"
            class="empty-btn empty-btn-primary"
          >
            <font-awesome-icon icon="fa-solid fa-gear" />
            <span>Configure in Settings</span>
          </RouterLink>
          <button
            type="button"
            class="empty-btn"
            :disabled="refreshing"
            @click="refresh"
          >
            <font-awesome-icon icon="fa-solid fa-arrow-rotate-right" />
            <span>{{ refreshing ? "Checking…" : "Recheck" }}</span>
          </button>
        </div>
        <p v-if="!framed && !canOpenControlSettings" class="empty-hint">
          Add entries under <code>probes</code> in <code>settings.json</code> or in Vigil Settings.
        </p>
      </div>
      <div
        v-for="(svc, idx) in state"
        :key="`${svc.name}\0${svc.url}\0${idx}`"
        class="service-row"
        :class="`is-${svc.status}`"
      >

        <div class="service-info">
          <div class="d-flex align-items-center gap-2 flex-wrap">
            <span class="status-dot" :class="`dot-${svc.status}`"></span>
            <span class="service-name">{{ svc.name }}</span>
            <span
              v-if="svc.statusCode != null"
              class="code-badge"
              :class="codeBadgeClass(svc)"
              :title="codeBadgeTitle(svc)"
              >{{ svc.statusCode }}</span
            >
            <span v-else-if="isTcpUrl(svc.url)" class="code-badge code-tcp">TCP</span>
            <span
              v-if="svc.tlsExpiryDays != null"
              class="meta-badge"
              :class="`tls-${tlsTone(svc.tlsExpiryDays)}`"
              :title="tlsTitle(svc.tlsExpiryDays)"
              >{{ tlsLabel(svc.tlsExpiryDays) }}</span
            >
            <span
              v-if="svc.uptimePercent != null"
              class="meta-badge uptime-badge"
              :title="`Rolling uptime across recent checks`"
              >{{ svc.uptimePercent.toFixed(1) }}%</span
            >
            <span class="status-label">{{ labelFor(svc.status) }}</span>
          </div>
          <a
            v-if="isWebUrl(svc.url)"
            :href="svc.url"
            target="_blank"
            rel="noopener noreferrer"
            class="service-url"
            >{{ svc.url }}</a
          >
          <span v-else class="service-url is-plain">{{ svc.url }}</span>
        </div>

        <div class="service-metrics">
          <div class="latency-readout">
            <template v-if="svc.status === 'pending'">
              <span class="latency-pending">—</span>
            </template>
            <template v-else-if="svc.status === 'offline'">
              <span class="latency-error" :title="offlineDetail(svc)">
                {{ offlineDetail(svc) }}
              </span>
            </template>
            <template v-else>
              <span class="latency-value">{{ svc.latency }}</span>
              <span class="latency-unit">ms</span>
            </template>
          </div>
          <div
            v-if="svc.historyMs && svc.historyMs.length >= 2"
            class="history-strip"
            aria-label="Recent check history"
          >
            <span
              v-for="(sample, idx) in svc.historyMs"
              :key="idx"
              class="history-tick"
              :class="historyBarClass(sample)"
              :title="historyBarTitle(sample)"
            ></span>
          </div>
          <div
            v-else-if="svc.status === 'online' || svc.status === 'slow'"
            class="latency-bar"
          >
            <div
              class="latency-bar-fill"
              :style="{ width: latencyPercent(svc.latency) + '%' }"
            ></div>
          </div>
          <div class="checked-at" v-if="svc.checkedAt">
            {{ relTime(svc.checkedAt) }}
          </div>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
/* ---------- Card fills column height; rows distribute evenly ---------- */
.card.panel-card {
  display: flex;
  flex-direction: column;
}
.service-list {
  flex: 1 1 auto;
  display: flex;
  flex-direction: column;
  /* Container query context — rows restack based on the card's own width,
     not the viewport width, so the layout adapts whether the card is in a
     col-lg-6 slot or full-width on mobile. */
  container-type: inline-size;
  container-name: services;
}
.service-list .service-row {
  /* Basis = content size, so a row never shrinks below what it needs to
     render. flex-grow is still 1 so if the card is taller than the sum of
     content heights, the surplus is distributed evenly across rows. */
  flex: 1 1 auto;
}

/* Narrow card: stack the row vertically so info/metrics don't squeeze. */
@container services (max-width: 480px) {
  .service-list .service-row {
    /* Override the equal-share flex from the wide layout so each row sizes
       to its (now taller) content instead of clipping. */
    flex: 0 0 auto;
    flex-direction: column;
    align-items: stretch;
    gap: 0.6rem;
    padding: 0.85rem 1rem;
  }
  .service-metrics {
    text-align: left;
    min-width: 0;
  }
  .latency-bar {
    margin-left: 0;
    width: 100%;
  }
  .latency-value { font-size: var(--fs-heading); }
  .service-url { margin-left: 0; }
}

/* ---------- Overall pill (header right) ---------- */
.overall-pill {
  display: inline-flex;
  align-items: center;
  gap: 0.5rem;
  padding: 0.4rem 0.85rem;
  border-radius: 999px;
  font-size: var(--fs-micro);
  font-weight: 700;
  letter-spacing: 0.12em;
  text-transform: uppercase;
  background: var(--bg-elevated);
}
.overall-pill-dot {
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: currentColor;
}
.tone-operational { color: var(--status-ok); }
.tone-degraded    { color: var(--status-warn); }
.tone-down        { color: var(--status-crit); }
.tone-pending     { color: var(--text-dim); }
.tone-idle        { color: var(--text-muted); }

/* ---------- Empty state ---------- */
.service-empty {
  flex: 1 1 auto;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  text-align: center;
  gap: 0.45rem;
  padding: 1.5rem 1.4rem;
}
.empty-icon {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 32px;
  height: 32px;
  border-radius: 8px;
  background: var(--bg-elevated);
  color: var(--text-muted);
  font-size: 0.9rem;
  margin-bottom: 0.1rem;
}
.empty-title {
  font-size: var(--fs-body);
  font-weight: 600;
  color: var(--text-secondary);
}
.empty-desc {
  margin: 0;
  max-width: 38ch;
  font-size: var(--fs-caption);
  color: var(--text-muted);
  line-height: 1.45;
}
.empty-actions {
  display: flex;
  align-items: center;
  justify-content: center;
  flex-wrap: wrap;
  gap: 0.5rem;
  margin-top: 0.35rem;
}
.empty-btn {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
  padding: 0.35rem 0.7rem;
  border-radius: 6px;
  border: 1px solid var(--border-default);
  background: var(--bg-elevated);
  color: var(--text-secondary);
  font-size: var(--fs-caption);
  font-weight: 600;
  text-decoration: none;
  cursor: pointer;
  transition: background 0.15s ease, border-color 0.15s ease, color 0.15s ease;
}
.empty-btn:hover:not(:disabled) {
  background: var(--bg-hover);
  color: var(--text-primary);
}
.empty-btn:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}
.empty-btn:focus-visible {
  outline: 2px solid var(--accent-ink);
  outline-offset: 2px;
}
.empty-btn-primary {
  background: var(--accent);
  border-color: var(--accent);
  color: var(--accent-on);
}
.empty-btn-primary:hover:not(:disabled) {
  background: var(--accent-highlight);
  border-color: var(--accent-highlight);
  color: var(--accent-on);
}
.empty-hint {
  margin: 0.25rem 0 0;
  font-size: var(--fs-micro);
  color: var(--text-dim);
}
.empty-hint code {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: inherit;
  color: var(--text-muted);
  background: var(--bg-elevated);
  padding: 0.05rem 0.3rem;
  border-radius: 4px;
}

/* ---------- Rows ---------- */
.service-list {
  background: var(--bg-surface);
}

.service-row {
  position: relative;
  display: flex;
  align-items: center;
  gap: 1rem;
  padding: 1rem 1.4rem;
  border-bottom: 1px solid var(--border-subtle);
  transition: background 0.18s ease;
}
.service-row:last-child { border-bottom: none; }
.service-row:hover { background: var(--bg-hover); }

.service-info { flex: 1 1 auto; min-width: 0; }

.status-dot {
  width: 10px; height: 10px;
  border-radius: 50%;
  flex-shrink: 0;
}
.dot-online  { background: var(--status-ok); }
.dot-slow    { background: var(--status-warn); }
.dot-offline { background: var(--status-crit); }
.dot-pending { background: var(--text-muted); }

.service-name { font-weight: 600; font-size: var(--fs-body); color: var(--text-secondary); }

.code-badge {
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro); font-weight: 600;
  padding: 2px 7px; border-radius: 5px;
  letter-spacing: 0.04em;
}
.code-1xx { background: var(--bg-elevated); color: var(--status-info); }
.code-2xx { background: var(--bg-elevated); color: var(--status-ok); }
.code-3xx { background: var(--bg-elevated); color: var(--status-info); }
.code-4xx { background: var(--bg-elevated); color: var(--status-warn); }
.code-5xx { background: var(--bg-elevated); color: var(--status-crit); }
.code-mismatch {
  background: color-mix(in srgb, var(--status-crit) 14%, transparent);
  color: var(--status-crit);
  box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--status-crit) 35%, transparent);
}
.code-tcp { background: var(--bg-elevated); color: var(--status-info); }

.meta-badge {
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  font-weight: 600;
  padding: 2px 6px;
  border-radius: 5px;
  background: var(--bg-elevated);
  letter-spacing: 0.03em;
}
.uptime-badge { color: var(--text-muted); }
.tls-ok   { color: var(--text-muted); }
.tls-warn { color: var(--status-warn); }
.tls-crit { color: var(--status-crit); }

.status-label {
  font-size: var(--fs-micro); font-weight: 700;
  text-transform: uppercase;
  letter-spacing: 0.12em;
  color: var(--text-muted);
}
.is-online   .status-label { color: var(--status-ok); }
.is-slow     .status-label { color: var(--status-warn); }
.is-offline  .status-label { color: var(--status-crit); }

.service-url {
  display: inline-block;
  margin-top: 4px;
  margin-left: 18px;
  font-size: var(--fs-caption);
  color: var(--text-muted);
  text-decoration: none;
  word-break: break-all;
  transition: color 0.15s ease;
}
.service-url:hover { color: var(--accent-ink); text-decoration: underline; }
.service-url.is-plain:hover { color: var(--text-muted); text-decoration: none; }

.history-strip {
  display: inline-flex;
  align-items: center;
  justify-content: flex-end;
  gap: 2px;
  margin-top: 8px;
  height: 10px;
}
.history-tick {
  width: 3px;
  height: 100%;
  border-radius: 1.5px;
}
.history-tick.is-ok   { background: var(--status-ok); opacity: 0.85; }
.history-tick.is-slow { background: var(--status-warn); }
.history-tick.is-down { background: var(--status-crit); }

.service-metrics { flex: 0 0 auto; text-align: right; min-width: 130px; }

.latency-readout {
  font-feature-settings: "tnum";
  font-variant-numeric: tabular-nums;
  line-height: 1;
}
.latency-value { font-size: var(--fs-display); font-weight: 400; color: var(--text-primary); }
.latency-unit { font-size: var(--fs-caption); color: var(--text-muted); font-weight: 500; margin-left: 3px; }
.latency-pending { font-size: var(--fs-heading); color: var(--text-dim); font-weight: 600; }
.latency-error {
  font-size: var(--fs-caption); color: var(--status-crit); font-weight: 500;
  display: inline-block; max-width: 180px;
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}

.latency-bar {
  margin-top: 8px; height: 4px; width: 130px;
  margin-left: auto;
  background: var(--bg-elevated);
  border-radius: 999px; overflow: hidden;
}
.latency-bar-fill {
  height: 100%; border-radius: 999px;
  transition: width 0.5s ease, background 0.3s ease;
}
.is-online .latency-bar-fill { background: var(--status-ok); }
.is-slow   .latency-bar-fill { background: var(--status-warn); }

.checked-at {
  margin-top: 6px;
  font-size: var(--fs-micro);
  color: var(--text-dim);
  letter-spacing: 0.04em;
}

@media (max-width: 575.98px) {
  .service-row { padding: 0.85rem 1rem; gap: 0.75rem; }
  .service-metrics { min-width: 100px; }
  .latency-bar { width: 100px; }
  .latency-value { font-size: var(--fs-heading); }
}

</style>
