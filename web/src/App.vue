<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch, watchEffect } from "vue";
import { RouterView, useRoute } from "vue-router";
import SiteNavbar from "./components/SiteNavbar.vue";
import SiteFooter from "./components/SiteFooter.vue";
import PageLoading from "@/components/PageLoading.vue";
import AuthGate from "@/components/AuthGate.vue";
import { useThemeStore } from "./stores/theme";
import { useTempUnitStore } from "./stores/tempUnit";
import { useControlStore } from "./stores/control";
import { useSystemStore } from "./stores/system";
import { useAuthStore } from "./stores/auth";
import { useWindowFrame } from "@/composables/useWindowFrame";
import { useCompactLayout } from "@/composables/useCompactLayout";

const theme = useThemeStore();
theme.load();
const tempUnit = useTempUnitStore();
tempUnit.load();
const system = useSystemStore();
const auth = useAuthStore();

const route = useRoute();
const authLocked = computed(() => auth.locked && route.name !== "settings");

// In the full dashboard's window the navbar is the window's title bar and
// the page scrolls beneath it (see "The full dashboard's window" in
// main.scss). Set before anything is drawn so the layout doesn't jump.
const { framed } = useWindowFrame();
if (framed.value) document.documentElement.classList.add("vigil-window");
// Made narrow, the window is tighter still: a slimmer bar and no footer
// (see useCompactLayout).
const { compact } = useCompactLayout();
watchEffect(() => document.documentElement.classList.toggle("vigil-compact", compact.value));
const body = ref<HTMLElement | null>(null);
// A new page starts at its top, as it would in a browser.
watch(
  () => route.name,
  () => body.value?.scrollTo({ top: 0 }),
);

// The native host changed theme mode or Windows broadcast a live Auto theme
// switch: follow it without posting back over IPC.
function followTheme(event: Event) {
  const detail = (event as CustomEvent<unknown>).detail;
  if (detail === "dark" || detail === "light" || detail === "auto") {
    theme.set(detail);
    return;
  }
  if (detail && typeof detail === "object") {
    const payload = detail as { mode?: unknown; active?: unknown };
    if (payload.mode === "dark" || payload.mode === "light" || payload.mode === "auto") {
      const active =
        payload.active === "dark" || payload.active === "light" ? payload.active : undefined;
      theme.set(payload.mode, active);
    }
  }
}

// The native host changed the display temperature unit: follow without
// posting back over IPC.
function followTempUnit(event: Event) {
  const detail = (event as CustomEvent<unknown>).detail;
  if (detail === "c" || detail === "f") {
    tempUnit.set(detail);
  }
}

// A page that is left stops the live feed and any try at opening it
// again. One the browser brings back from its back/forward cache starts
// again where it was.
let resumeFeed = false;
function pageHidden() {
  resumeFeed = system.running;
  system.stop();
}
function pageShown(event: PageTransitionEvent) {
  if (event.persisted && resumeFeed) {
    system.connect({ websocket: system.connectionType === "websocket" });
  }
}

onMounted(() => {
  window.addEventListener("vigil:theme", followTheme);
  window.addEventListener("vigil:temp-unit", followTempUnit);
  window.addEventListener("pagehide", pageHidden);
  window.addEventListener("pageshow", pageShown);
  // Shows the Settings button where there is a control API to change
  // settings with.
  useControlStore().detect();
  // On remote browser connections, check whether public API token auth is
  // enabled so the sign-in gate and Sign Out button stay in sync.
  if (!framed.value) void auth.checkStatus();
  // The page itself no longer scrolls there, so the part that does takes
  // the keyboard: Page Down and the arrow keys work without a click first.
  if (framed.value) body.value?.focus();
});
onBeforeUnmount(() => {
  window.removeEventListener("vigil:theme", followTheme);
  window.removeEventListener("vigil:temp-unit", followTempUnit);
  window.removeEventListener("pagehide", pageHidden);
  window.removeEventListener("pageshow", pageShown);
});
</script>

<template>
  <SiteNavbar :inert="authLocked" />
  <!-- The overlay waits for the dashboard's first data; Settings has none
       to wait for, and the auth gate takes precedence when locked. -->
  <PageLoading v-if="route.name === 'dashboard' && !auth.locked" />
  <AuthGate v-if="authLocked" />
  <div ref="body" class="app-body" :inert="authLocked" :tabindex="framed ? -1 : undefined">
    <main class="page-wrapper d-flex flex-column position-relative">
      <RouterView />
    </main>
    <SiteFooter />
  </div>
</template>
