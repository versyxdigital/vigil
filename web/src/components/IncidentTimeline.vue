<script setup lang="ts">
import { computed } from "vue";
import SectionHeader from "@/components/SectionHeader.vue";
import type { Incident } from "@/composables/useEvents";

const props = defineProps<{
  events: Incident[];
  activeCount: number;
  severity: "ok" | "warning" | "critical";
  now: number;
  snoozedUntilMs?: number | null;
}>();

const muteLabel = computed(() => {
  const until = props.snoozedUntilMs;
  if (!until || until <= props.now) return "";
  const mins = Math.max(1, Math.ceil((until - props.now) / 60_000));
  if (mins >= 60) {
    const h = Math.floor(mins / 60);
    const m = mins % 60;
    return m > 0 ? `Muted · ${h}h ${m}m` : `Muted · ${h}h`;
  }
  return `Muted · ${mins}m`;
});

function formatRelative(startedMs: number, nowMs: number): string {
  const diffSec = Math.max(0, Math.floor((nowMs - startedMs) / 1000));
  if (diffSec < 60) return `${diffSec}s ago`;
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return `${mins}m ago`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return `${hrs}h ${mins % 60}m ago`;
  return new Date(startedMs).toLocaleDateString();
}

function formatDuration(incident: Incident, nowMs: number): string {
  const end = incident.active ? nowMs : (incident.resolved_ms ?? incident.started_ms);
  const secs = Math.max(0, Math.floor((end - incident.started_ms) / 1000));
  const label =
    secs < 60
      ? `${secs}s`
      : secs < 3600
        ? `${Math.floor(secs / 60)}m ${secs % 60}s`
        : `${Math.floor(secs / 3600)}h ${Math.floor((secs % 3600) / 60)}m`;
  return incident.active ? `ongoing · ${label}` : `lasted ${label}`;
}

function formatProcValue(value: number): string {
  if (!Number.isFinite(value)) return "0";
  return Number.isInteger(value) ? String(value) : value.toFixed(1);
}
</script>

<template>
  <div class="card panel-card">
    <SectionHeader
      title="Recent Incidents"
      subtitle="Sustained threshold breaches and service outages"
      icon="fa-solid fa-bell"
    >
      <template #right>
        <div class="incident-header-pills">
          <span v-if="muteLabel" class="incident-summary-pill pill-warn">
            <font-awesome-icon icon="fa-solid fa-bell-slash" />
            {{ muteLabel }}
          </span>
          <span
            class="incident-summary-pill"
            :class="
              activeCount > 0
                ? severity === 'critical'
                  ? 'pill-crit'
                  : 'pill-warn'
                : 'pill-ok'
            "
          >
            <span class="pill-dot"></span>
            {{
              activeCount === 0
                ? "All clear"
                : activeCount === 1
                  ? "1 active"
                  : `${activeCount} active`
            }}
          </span>
        </div>
      </template>
    </SectionHeader>
    <div class="panel-body p-0">
      <div v-if="events.length === 0" class="incident-empty">No incidents recorded yet.</div>
      <ul v-else class="incident-list">
        <li
          v-for="item in events"
          :key="item.id"
          class="incident-row"
          :class="{
            'is-active': item.active,
            'is-crit': item.active && item.severity === 'critical',
            'is-warn': item.active && item.severity === 'warning',
          }"
        >
          <div class="incident-main">
            <span
              class="incident-badge"
              :class="
                !item.active
                  ? 'badge-resolved'
                  : item.severity === 'critical'
                    ? 'badge-crit'
                    : 'badge-warn'
              "
            >
              {{ !item.active ? "Resolved" : item.severity === "critical" ? "Critical" : "Warning" }}
            </span>
            <span class="incident-message">{{ item.message }}</span>
            <span class="incident-time">
              {{ formatRelative(item.started_ms, now) }} · {{ formatDuration(item, now) }}
            </span>
          </div>
          <div v-if="item.top_processes.length > 0" class="incident-procs">
            <span class="procs-label">At onset</span>
            <span
              v-for="proc in item.top_processes"
              :key="`${item.id}-${proc.pid}-${proc.name}`"
              class="proc-chip"
            >
              {{ proc.name }}
              <strong>{{ formatProcValue(proc.value) }}{{ proc.unit }}</strong>
            </span>
          </div>
        </li>
      </ul>
    </div>
  </div>
</template>

<style scoped>
.incident-header-pills {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
  flex-wrap: wrap;
}
.incident-summary-pill {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
  padding: 0.25rem 0.65rem;
  border-radius: 999px;
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  font-weight: 700;
  letter-spacing: 0.1em;
  text-transform: uppercase;
  background: var(--bg-elevated);
}
.pill-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: currentColor;
}
.pill-ok { color: var(--status-ok); }
.pill-warn { color: var(--status-warn); }
.pill-crit { color: var(--status-crit); }

.incident-empty {
  padding: 0.9rem 1rem;
  font-size: var(--fs-caption);
  color: var(--text-muted);
}

.incident-list {
  list-style: none;
  margin: 0;
  padding: 0;
  max-height: 18rem;
  overflow-y: auto;
}

.incident-row {
  padding: 0.6rem 0.9rem;
  border-bottom: 1px solid var(--border-subtle);
  display: flex;
  flex-direction: column;
  gap: 0.35rem;
}
.incident-row:last-child { border-bottom: none; }
.incident-row.is-crit {
  background: color-mix(in srgb, var(--status-crit) 6%, transparent);
}
.incident-row.is-warn {
  background: color-mix(in srgb, var(--status-warn) 6%, transparent);
}

.incident-main {
  display: flex;
  align-items: center;
  gap: 0.55rem;
  flex-wrap: wrap;
}

.incident-badge {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  font-weight: 700;
  letter-spacing: 0.08em;
  text-transform: uppercase;
  padding: 0.12rem 0.45rem;
  border-radius: 4px;
  flex-shrink: 0;
}
.badge-crit {
  color: var(--status-crit);
  background: color-mix(in srgb, var(--status-crit) 16%, transparent);
}
.badge-warn {
  color: var(--status-warn);
  background: color-mix(in srgb, var(--status-warn) 16%, transparent);
}
.badge-resolved {
  color: var(--status-ok);
  background: color-mix(in srgb, var(--status-ok) 14%, transparent);
}

.incident-message {
  color: var(--text-primary);
  font-size: var(--fs-body);
  font-weight: 500;
  flex: 1 1 16rem;
}

.incident-time {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  color: var(--text-muted);
  white-space: nowrap;
}

.incident-procs {
  display: flex;
  align-items: center;
  gap: 0.4rem;
  flex-wrap: wrap;
  padding-left: 0.1rem;
}
.procs-label {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  text-transform: uppercase;
  letter-spacing: 0.1em;
  color: var(--text-dim);
}
.proc-chip {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  color: var(--text-secondary);
  background: var(--bg-elevated);
  border: 1px solid var(--border-subtle);
  border-radius: 4px;
  padding: 0.1rem 0.4rem;
}
.proc-chip strong {
  color: var(--text-primary);
  font-weight: 600;
  margin-left: 0.2rem;
}
</style>
