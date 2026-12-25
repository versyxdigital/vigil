import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createPinia, setActivePinia } from "pinia";

type MediaChangeHandler = (event: { matches: boolean }) => void;

function mockMatchMedia(initialDark: boolean) {
  let matches = initialDark;
  const listeners: MediaChangeHandler[] = [];
  const fn = vi.fn().mockImplementation((query: string) => ({
    media: query,
    get matches() {
      return matches;
    },
    addEventListener: (_type: string, cb: MediaChangeHandler) => {
      listeners.push(cb);
    },
    removeEventListener: vi.fn(),
  }));
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: fn,
  });
  return {
    setDark(dark: boolean) {
      matches = dark;
      for (const cb of listeners) cb({ matches: dark });
    },
  };
}

/** Loads the store afresh, inside the full dashboard's window or in a
 *  browser. */
async function store(framed: boolean, osDark = true) {
  vi.resetModules();
  const media = mockMatchMedia(osDark);
  const postMessage = vi.fn();
  if (framed) (window as unknown as { ipc: unknown }).ipc = { postMessage };
  const { useThemeStore } = await import("../theme");
  const theme = useThemeStore();
  theme.load();
  postMessage.mockClear();
  return { theme, postMessage, media };
}

describe("theme store", () => {
  beforeEach(() => setActivePinia(createPinia()));
  afterEach(() => {
    delete (window as unknown as { ipc?: unknown }).ipc;
    delete document.body.dataset.theme;
  });

  it("starts dark and cycles dark -> light -> auto -> dark", async () => {
    const { theme } = await store(false, false);
    expect(theme.theme).toBe("dark");
    expect(document.body.dataset.theme).toBe("dark");

    theme.toggle();
    expect(theme.theme).toBe("light");
    expect(theme.active).toBe("light");
    expect(document.body.dataset.theme).toBe("light");

    theme.toggle();
    expect(theme.theme).toBe("auto");
    expect(theme.active).toBe("light");
    expect(document.body.dataset.theme).toBe("light");

    theme.toggle();
    expect(theme.theme).toBe("dark");
    expect(theme.active).toBe("dark");
    expect(document.body.dataset.theme).toBe("dark");
  });

  it("follows live matchMedia changes in standalone browser Auto mode", async () => {
    const { theme, media } = await store(false, true);

    theme.choose("auto");
    expect(theme.theme).toBe("auto");
    expect(theme.active).toBe("dark");

    media.setDark(false);
    expect(theme.active).toBe("light");
    expect(document.body.dataset.theme).toBe("light");

    media.setDark(true);
    expect(theme.active).toBe("dark");
    expect(document.body.dataset.theme).toBe("dark");

    // Explicit Dark ignores subsequent OS colour-scheme flips.
    theme.choose("dark");
    media.setDark(false);
    expect(theme.active).toBe("dark");

    // Re-creating Pinia without reloading the module still routes matchMedia
    // events to the active store rather than a stale closure reference.
    setActivePinia(createPinia());
    const { useThemeStore } = await import("../theme");
    const fresh = useThemeStore();
    fresh.load();
    fresh.choose("auto");
    media.setDark(true);
    expect(fresh.active).toBe("dark");
    media.setDark(false);
    expect(fresh.active).toBe("light");
  });

  it("tells the window when chosen or toggled across all three modes", async () => {
    const { theme, postMessage } = await store(true, false);

    theme.toggle();
    expect(postMessage).toHaveBeenLastCalledWith("theme:light");
    theme.toggle();
    expect(postMessage).toHaveBeenLastCalledWith("theme:auto");
    theme.toggle();
    expect(postMessage).toHaveBeenLastCalledWith("theme:dark");

    theme.choose("auto");
    expect(postMessage).toHaveBeenLastCalledWith("theme:auto");
  });

  it("can be set from the window (including Auto active override) without answering back", async () => {
    const { theme, postMessage, media } = await store(true, true);

    theme.set("light");
    expect(document.body.dataset.theme).toBe("light");
    expect(theme.active).toBe("light");
    expect(postMessage).not.toHaveBeenCalled();

    // Native host's authoritative AppsUseLightTheme active override wins cleanly.
    theme.set("auto", "light");
    expect(theme.theme).toBe("auto");
    expect(theme.active).toBe("light");
    expect(document.body.dataset.theme).toBe("light");
    expect(postMessage).not.toHaveBeenCalled();

    // Framed WebView2 ignores standalone matchMedia changes (waits for native vigil:theme).
    media.setDark(true);
    expect(theme.active).toBe("light");
  });
});
