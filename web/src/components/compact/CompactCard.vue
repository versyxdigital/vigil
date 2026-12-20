<script setup lang="ts">
/**
 * One row of the compact dashboard: what it is on the left, how it has
 * been lately in the middle, what it reads now on the right.
 */
import type { UsageBand } from "@/utilities/usage";

withDefaults(
  defineProps<{
    title: string;
    /** What the part is called (the processor's model, say), written
     *  small after the title in whatever room the line has left. */
    name?: string;
    /** Optional coloured tag on the heading line (e.g. drive temperature). */
    tag?: string;
    tagColor?: string;
    icon?: string;
    band?: UsageBand;
    /** The reading, already formatted, and its unit. */
    value?: string;
    unit?: string;
    /** Override the default ``${title} utilisation: ${band}`` tooltip. */
    valueTitle?: string;
    /** A share from 0 to 100, drawn as a thin bar along the bottom. */
    bar?: number;
    /** Override the default ``${title} used`` progressbar accessible label. */
    barLabel?: string;
    /** Whether pressing the header row toggles the optional ``#drawer`` slot. */
    expandable?: boolean;
    expanded?: boolean;
    expandLabel?: string;
  }>(),
  {
    name: undefined,
    tag: undefined,
    tagColor: undefined,
    icon: undefined,
    band: undefined,
    value: undefined,
    unit: undefined,
    valueTitle: undefined,
    bar: undefined,
    barLabel: undefined,
    expandable: false,
    expanded: false,
    expandLabel: undefined,
  },
);

defineEmits<{
  toggle: [];
}>();
</script>

<template>
  <section class="compact-card" :class="[band && `usage-${band}`, { 'is-expandable': expandable }]">
    <component
      :is="expandable ? 'button' : 'div'"
      :type="expandable ? 'button' : undefined"
      class="card-row"
      :class="{ 'card-row-btn': expandable }"
      :aria-expanded="expandable ? expanded : undefined"
      :aria-label="expandable ? expandLabel : undefined"
      @click="expandable && $emit('toggle')"
    >
      <div class="card-icon">
        <slot name="icon">
          <font-awesome-icon v-if="icon" :icon="icon" />
        </slot>
      </div>
      <div class="card-text">
        <div class="card-heading">
          <div class="card-title" :title="title">{{ title }}</div>
          <div v-if="name" class="card-name" :title="name">{{ name }}</div>
          <div v-if="tag" class="card-tag" :style="tagColor ? { color: tagColor } : undefined">{{ tag }}</div>
        </div>
        <div v-if="$slots.sub" class="card-sub"><slot name="sub" /></div>
      </div>
      <div v-if="$slots.spark" class="card-spark" :class="{ wide: value === undefined }">
        <slot name="spark" />
      </div>
      <div
        v-if="value !== undefined"
        class="card-value"
        :title="valueTitle ?? (band ? `${title} utilisation: ${band}` : undefined)"
      >
        <span class="value-number">{{ value }}</span>
        <span v-if="unit" class="value-unit">{{ unit }}</span>
      </div>
      <div v-else-if="$slots.aside" class="card-aside"><slot name="aside" /></div>
      <font-awesome-icon
        v-if="expandable"
        class="card-chevron"
        :icon="expanded ? 'fa-solid fa-arrow-up' : 'fa-solid fa-arrow-down'"
      />
    </component>
    <div
      v-if="bar !== undefined"
      class="card-bar"
      role="progressbar"
      :aria-label="barLabel ?? `${title} used`"
      aria-valuemin="0"
      aria-valuemax="100"
      :aria-valuenow="Math.round(bar)"
      :aria-valuetext="band ? `${bar}% · ${band}` : undefined"
    >
      <div class="card-bar-fill" :style="{ width: Math.min(100, Math.max(0, bar)) + '%' }"></div>
    </div>
    <div v-if="$slots.drawer" class="card-drawer">
      <slot name="drawer" />
    </div>
  </section>
</template>

<style scoped>
.compact-card {
  padding: 7px 10px;
  border-radius: 9px;
  background: var(--c-surface);
  border: 1px solid var(--c-border);
  min-width: 0;
  transition: border-color 0.15s ease;
}
.compact-card.is-expandable:hover {
  border-color: color-mix(in srgb, var(--c-accent) 35%, transparent);
}
.card-row {
  display: flex;
  align-items: center;
  gap: 9px;
  min-width: 0;
  height: 30px;
}
.card-row-btn {
  width: 100%;
  padding: 0;
  border: 0;
  background: transparent;
  color: inherit;
  font: inherit;
  text-align: left;
  cursor: pointer;
}
.card-row-btn:focus-visible {
  outline: 2px solid var(--c-accent);
  outline-offset: 2px;
  border-radius: 6px;
}
.card-chevron {
  flex: 0 0 auto;
  font-size: 9px;
  color: var(--c-dim);
  margin-left: -3px;
  transition: color 0.15s ease;
}
.compact-card.is-expandable:hover .card-chevron {
  color: var(--c-accent);
}
.card-drawer {
  margin: 7px -10px -7px;
  border-top: 1px solid var(--c-hair);
}
.card-icon {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: center;
  width: 26px;
  height: 26px;
  border-radius: 7px;
  font-size: 12px;
  color: var(--text-secondary);
  background: var(--bg-elevated);
}
.card-icon :deep(img) {
  width: 15px;
  height: 15px;
  object-fit: contain;
  filter: grayscale(1);
}
.card-text {
  flex: 1 1 auto;
  min-width: 0;
  display: flex;
  flex-direction: column;
  justify-content: center;
  gap: 2px;
}
.card-heading {
  display: flex;
  align-items: baseline;
  gap: 7px;
  min-width: 0;
}
/* The title keeps its width; the name takes what is left and is cut
   short where that isn't enough. */
.card-heading .card-title { flex: 0 1 auto; }
.card-name {
  flex: 0 1 auto;
  min-width: 0;
  font-size: 10px;
  font-weight: 500;
  line-height: 1.15;
  color: var(--c-muted);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.card-tag {
  flex: 0 0 auto;
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 10px;
  line-height: 1.15;
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}
.card-title {
  font-size: 11px;
  font-weight: 700;
  letter-spacing: 0.09em;
  line-height: 1.15;
  text-transform: uppercase;
  color: var(--c-text);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.card-sub {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 10.5px;
  line-height: 1.15;
  color: var(--c-muted);
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
/* Wider in a wider window, and the first thing to give way in a narrow
   one: the figures beside it matter more than its length. */
.card-spark {
  flex: 0 1000 clamp(96px, 26%, 320px);
  min-width: 44px;
  height: 26px;
}
.card-spark.wide { flex-basis: clamp(170px, 42%, 480px); }
.card-value {
  flex: 0 0 auto;
  min-width: 62px;
  text-align: right;
  white-space: nowrap;
  line-height: 1;
  font-variant-numeric: tabular-nums;
}
.value-number {
  font-family: "Lato", system-ui, sans-serif;
  font-size: 19px;
  font-weight: 300;
  letter-spacing: -0.01em;
  color: var(--c-text);
}
.usage-warning .value-number,
.usage-critical .value-number { color: var(--usage-tone); }
.value-unit {
  margin-left: 3px;
  font-size: 10px;
  font-weight: 500;
  color: var(--c-muted);
}
.card-aside {
  flex: 0 0 auto;
  text-align: right;
  white-space: nowrap;
}

.card-bar {
  height: 3px;
  margin-top: 6px;
  border-radius: 999px;
  background: var(--c-track);
  overflow: hidden;
}
.card-bar-fill {
  height: 100%;
  border-radius: inherit;
  background: var(--usage-tone, var(--accent-ink));
}
</style>
