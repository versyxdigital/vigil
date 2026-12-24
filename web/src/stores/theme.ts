import { defineStore } from "pinia";
import { useWindowFrame } from "@/composables/useWindowFrame";

export type ThemeMode = "dark" | "light" | "auto";
export type ActiveTheme = "dark" | "light";

const body = <HTMLBodyElement>document.querySelector("body");

function isThemeMode(value: unknown): value is ThemeMode {
  return value === "dark" || value === "light" || value === "auto";
}

function isActiveTheme(value: unknown): value is ActiveTheme {
  return value === "dark" || value === "light";
}

function systemPrefersDark(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return true;
  }
  return window.matchMedia("(prefers-color-scheme: dark)").matches;
}

function resolveActive(mode: ThemeMode, activeOverride?: ActiveTheme): ActiveTheme {
  if (mode === "dark" || mode === "light") return mode;
  if (isActiveTheme(activeOverride)) return activeOverride;
  return systemPrefersDark() ? "dark" : "light";
}

function nextThemeMode(mode: ThemeMode): ThemeMode {
  if (mode === "dark") return "light";
  if (mode === "light") return "auto";
  return "dark";
}

// One module-level listener so standalone browsers follow OS colour-scheme
// schedules live while in Auto mode (in WebView2, native `vigil:theme`
// broadcasts from `WM_SETTINGCHANGE` are authoritative).
let mediaListening = false;

export const useThemeStore = defineStore("theme", {
  state: () => ({
    theme: <ThemeMode | null>null,
    active: <ActiveTheme | undefined>(isActiveTheme(body.dataset.theme) ? body.dataset.theme : undefined),
  }),
  actions: {
    load() {
      // Default new visitors to the dark theme.
      // Existing visitors with a saved preference (dark, light or auto) are
      // restored by Pinia persist before this runs, so this only kicks in on
      // first load with nothing in localStorage.
      const mode: ThemeMode = isThemeMode(this.theme) ? this.theme : "dark";
      const frame = useWindowFrame();
      // Inside WebView2, `start_in_theme` seeds both `theme` and `active`
      // from Windows' `AppsUseLightTheme` before scripts run.
      const seededActive =
        frame.framed.value && mode === "auto" && isActiveTheme(this.active)
          ? this.active
          : undefined;
      const active = resolveActive(mode, seededActive);

      body.dataset.theme = active;
      this.theme = mode;
      this.active = active;

      if (!mediaListening && typeof window !== "undefined" && typeof window.matchMedia === "function") {
        const mq = window.matchMedia("(prefers-color-scheme: dark)");
        if (typeof mq.addEventListener === "function") {
          mediaListening = true;
          mq.addEventListener("change", (event) => {
            try {
              const store = useThemeStore();
              if (!useWindowFrame().framed.value && store.theme === "auto") {
                store.set("auto", event.matches ? "dark" : "light");
              }
            } catch {
              // No active Pinia instance (e.g. teardown); ignore.
            }
          });
        }
      }
    },
    /** Selects an explicit theme mode and notifies the native host window. */
    choose(mode: ThemeMode) {
      this.set(mode);
      // In the full dashboard's window, the compact window and Settings keep
      // the same theme mode (see src/compact/ and src/window.rs). In a
      // browser this does nothing.
      useWindowFrame().ask(`theme:${mode}`);
    },
    /** Cycles Dark -> Light -> Auto -> Dark (used by the `T` shortcut). */
    toggle() {
      const current: ThemeMode = isThemeMode(this.theme) ? this.theme : "dark";
      this.choose(nextThemeMode(current));
    },
    /** Applies a theme mode (and optional host-resolved active palette)
     *  without posting back over WebView2 IPC. */
    set(mode: ThemeMode, activeOverride?: ActiveTheme) {
      const active = resolveActive(mode, activeOverride);
      this.theme = mode;
      body.dataset.theme = active;
      this.active = active;
    },
    getActiveTheme(): ActiveTheme {
      return isActiveTheme(body.dataset.theme) ? body.dataset.theme : "dark";
    },
  },
  persist: {
    storage: localStorage,
    pick: ["theme", "active"],
  },
});
