import { defineStore } from "pinia";
import { useWindowFrame } from "@/composables/useWindowFrame";
import { isTempUnit, type TempUnit } from "@/utilities/temperature";

export const useTempUnitStore = defineStore("tempUnit", {
  state: () => ({
    unit: <TempUnit>"c",
  }),
  actions: {
    load() {
      // Pinia persist hydrates saved `unit` before this runs; normalise
      // unexpected or missing values back to canonical Celsius.
      this.unit = isTempUnit(this.unit) ? this.unit : "c";
    },
    /** Selects a display temperature unit and notifies the native WebView2 host. */
    choose(unit: TempUnit) {
      if (!isTempUnit(unit)) return;
      this.set(unit);
      // In the full dashboard's window, Compact, Settings, and the tray tooltip
      // follow (see src/window.rs). In a standalone browser this is a no-op.
      useWindowFrame().ask(`temp-unit:${unit}`);
    },
    /** Flips between Celsius and Fahrenheit. */
    toggle() {
      this.choose(this.unit === "f" ? "c" : "f");
    },
    /** Applies a display unit received from the native host without posting
     *  back over WebView2 IPC. */
    set(unit: TempUnit) {
      this.unit = isTempUnit(unit) ? unit : "c";
    },
  },
  persist: {
    storage: localStorage,
    pick: ["unit"],
  },
});
