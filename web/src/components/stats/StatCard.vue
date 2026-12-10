<script setup lang="ts">
import { useLoadingStore } from "@/stores/loading";

defineProps<{
  title: string;
  icon?: string;
}>();

const loader = useLoadingStore();
</script>

<template>
  <div class="card stat-card panel-card flex-fill">
    <div class="stat-header">
      <div class="d-flex align-items-center gap-3">
        <div v-if="icon" class="stat-icon">
          <font-awesome-icon :icon="icon" />
        </div>
        <div class="stat-title">{{ title }}</div>
      </div>
    </div>
    <div class="stat-body">
      <slot v-if="loader.loaded" name="detail" />
      <div v-else class="stat-loading">Loading…</div>
    </div>
  </div>
</template>

<style scoped>
.stat-card {
  display: flex;
  flex-direction: column;
}

.stat-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 0.55rem 0.9rem;
  color: var(--text-primary);
  position: relative;
  overflow: hidden;
  border-bottom: 1px solid var(--border-subtle);
}
.stat-icon {
  width: 26px;
  height: 26px;
  border-radius: 7px;
  display: flex;
  align-items: center;
  justify-content: center;
  font-size: var(--fs-caption);
  flex-shrink: 0;
  color: var(--text-secondary);
  background: var(--bg-elevated);
}
.stat-title {
  font-family: "IBM Plex Sans", "Inter", system-ui, sans-serif;
  font-weight: 600;
  font-size: var(--fs-body);
  letter-spacing: 0.1em;
  text-transform: uppercase;
}

.stat-body {
  flex: 1;
  padding: 0.7rem 0.95rem 0.85rem;
  background: var(--bg-surface);
}
@media (max-width: 575.98px) {
  .stat-header { padding: 0.45rem 0.75rem; }
  .stat-icon { width: 24px; height: 24px; font-size: var(--fs-micro); }
  .stat-title { font-size: var(--fs-caption); }
  .stat-body { padding: 0.6rem 0.8rem 0.7rem; }
}

.stat-loading {
  color: var(--text-muted);
  font-size: var(--fs-caption);
}

body[data-theme="dark"] .stat-body {
  background: var(--bg-surface);
}
body[data-theme="dark"] .stat-loading {
  color: var(--text-dim);
}
</style>
