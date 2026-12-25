<script setup lang="ts">
/**
 * The service checks in one line while all is well. Any check that isn't
 * well is listed under it, and a press on the line lists them all.
 */
import { computed, ref } from "vue";
import { serviceLabel, useProbes, type ServiceState } from "@/composables/useProbes";

const STORAGE_KEY = "vigil:compact-services-open";

function readExpanded(): boolean {
  try {
    return window.localStorage.getItem(STORAGE_KEY) === "1";
  } catch {
    return false;
  }
}

const { state, overall } = useProbes();
const open = ref(readExpanded());

function toggleOpen() {
  open.value = !open.value;
  try {
    window.localStorage.setItem(STORAGE_KEY, open.value ? "1" : "0");
  } catch {
    // Storage disabled or unavailable.
  }
}

const shown = computed(() =>
  open.value ? state.value : state.value.filter((s) => s.status === "offline" || s.status === "slow"),
);

function isWebUrl(url: string): boolean {
  return /^https?:\/\//i.test(url);
}

function isTcpUrl(url: string): boolean {
  return /^tcp:\/\//i.test(url);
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
</script>

<template>
  <section v-if="state.length > 0" class="compact-panel">
    <button type="button" class="panel-head head-button" :aria-expanded="open" @click="toggleOpen">
      <span class="panel-icon"><font-awesome-icon icon="fa-solid fa-heart-pulse" /></span>
      <span class="panel-title">Services</span>
      <span class="count">{{ state.length }}</span>
      <span class="overall" :class="`tone-${overall.tone}`">
        <span class="overall-dot"></span>{{ overall.label }}
      </span>
      <font-awesome-icon
        class="head-arrow"
        :icon="open ? 'fa-solid fa-arrow-up' : 'fa-solid fa-arrow-down'"
      />
    </button>
    <ul v-if="shown.length > 0" class="service-rows">
      <li
        v-for="(svc, idx) in shown"
        :key="`${svc.name}\0${svc.url}\0${idx}`"
        class="service-row"
        :class="`is-${svc.status}`"
      >
        <span class="dot" :title="serviceLabel(svc.status)"></span>
        <a
          v-if="isWebUrl(svc.url)"
          class="name"
          :href="svc.url"
          target="_blank"
          rel="noopener noreferrer"
          :title="svc.url"
          >{{ svc.name }}</a
        >
        <span v-else class="name is-plain" :title="svc.url">{{ svc.name }}</span>
        <span
          v-if="svc.statusCode != null"
          class="code"
          :class="{ 'is-mismatch': svc.status === 'offline' }"
          :title="codeBadgeTitle(svc)"
          >{{ svc.statusCode }}</span
        >
        <span v-else-if="isTcpUrl(svc.url)" class="code">TCP</span>
        <span v-if="svc.status === 'offline'" class="latency error" :title="offlineDetail(svc)">
          {{ offlineDetail(svc) }}
        </span>
        <span v-else-if="svc.status === 'pending'" class="latency">–</span>
        <span v-else class="latency">{{ svc.latency }}<span class="unit">ms</span></span>
      </li>
    </ul>
  </section>
</template>

<style scoped>
.head-button {
  width: 100%;
  border: 0;
  background: none;
  text-align: left;
  cursor: pointer;
}
.head-button:focus-visible {
  outline: 2px solid var(--c-accent);
  outline-offset: -2px;
  border-radius: 9px;
}
.count {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 10px;
  color: var(--c-muted);
}
.overall {
  margin-left: auto;
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 2px 7px;
  border-radius: 999px;
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 9px;
  font-weight: 700;
  letter-spacing: 0.1em;
  text-transform: uppercase;
  white-space: nowrap;
  color: var(--pill);
  background: color-mix(in srgb, var(--pill) 12%, transparent);
  box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--pill) 30%, transparent);
}
.overall-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: currentColor;
}
.overall.tone-operational { --pill: var(--c-ok); }
.overall.tone-degraded    { --pill: var(--c-warn); }
.overall.tone-down        { --pill: var(--c-crit); }
.overall.tone-pending     { --pill: var(--c-muted); }
.head-arrow {
  flex: 0 0 auto;
  font-size: 9px;
  color: var(--c-dim);
}

.service-rows {
  margin: 0;
  padding: 0;
  list-style: none;
}
.service-row {
  display: flex;
  align-items: center;
  gap: 8px;
  height: 22px;
  padding: 0 10px;
  border-top: 1px solid var(--c-hair);
  font-size: 11px;
  min-width: 0;
}
.dot {
  flex: 0 0 auto;
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--c-muted);
}
.is-online .dot  { background: var(--c-ok); }
.is-slow .dot    { background: var(--c-warn); }
.is-offline .dot { background: var(--c-crit); }
.name {
  flex: 1 1 auto;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-weight: 600;
  color: var(--c-text);
  text-decoration: none;
}
.name:hover { text-decoration: underline; }
.name.is-plain:hover { text-decoration: none; }
.code,
.latency {
  flex: 0 0 auto;
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-variant-numeric: tabular-nums;
}
.code {
  padding: 0 5px;
  border-radius: 4px;
  font-size: 9.5px;
  color: var(--c-muted);
  background: var(--c-track);
}
.code.is-mismatch {
  color: var(--c-crit);
  background: color-mix(in srgb, var(--c-crit) 14%, transparent);
  box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--c-crit) 35%, transparent);
}
.latency { color: var(--c-text); }
.latency.error {
  flex: 0 1 auto;
  min-width: 0;
  max-width: 55%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--c-crit);
}
.unit {
  margin-left: 2px;
  font-size: 9.5px;
  color: var(--c-muted);
}
</style>
