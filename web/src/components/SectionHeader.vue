<script setup lang="ts">
defineProps<{
  title: string;
  subtitle?: string;
  icon?: string;
}>();
</script>

<template>
  <div class="section-header">
    <div class="d-flex align-items-center gap-3">
      <div v-if="icon" class="header-icon">
        <font-awesome-icon :icon="icon" />
      </div>
      <div>
        <div class="header-title">{{ title }}</div>
        <div v-if="subtitle" class="header-sub">{{ subtitle }}</div>
      </div>
    </div>
    <div v-if="$slots.right" class="header-right">
      <slot name="right" />
    </div>
  </div>
</template>

<style scoped>
.section-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 0.6rem 1rem;
  color: var(--text-primary);
  position: relative;
  overflow: hidden;
  border-bottom: 1px solid var(--border-subtle);
  gap: 0.6rem;
}
.header-icon {
  width: 30px;
  height: 30px;
  border-radius: 8px;
  display: flex;
  align-items: center;
  justify-content: center;
  font-size: var(--fs-body);
  flex-shrink: 0;
  color: var(--text-secondary);
  background: var(--bg-elevated);
}
.header-title {
  font-family: "IBM Plex Sans", "Inter", system-ui, sans-serif;
  font-weight: 600;
  font-size: var(--fs-body);
  letter-spacing: 0.06em;
  line-height: 1.15;
  text-transform: uppercase;
}
.header-sub {
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  color: var(--text-muted);
  letter-spacing: 0.08em;
  margin-top: 2px;
  text-transform: uppercase;
}

.header-right {
  position: relative;
  z-index: 1;
}

@media (max-width: 575.98px) {
  .section-header { padding: 0.75rem 0.9rem; }
  .header-icon { width: 30px; height: 30px; font-size: var(--fs-body); }
  .header-title { font-size: var(--fs-body); }
}
</style>
