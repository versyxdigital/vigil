import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createPinia, setActivePinia } from "pinia";

async function loadStore(framed: boolean) {
  vi.resetModules();
  const postMessage = vi.fn();
  if (framed) (window as unknown as { ipc: unknown }).ipc = { postMessage };
  const { useTempUnitStore } = await import("../tempUnit");
  const store = useTempUnitStore();
  store.load();
  postMessage.mockClear();
  return { store, postMessage };
}

describe("tempUnit store", () => {
  beforeEach(() => setActivePinia(createPinia()));
  afterEach(() => {
    delete (window as unknown as { ipc?: unknown }).ipc;
  });

  it("defaults to Celsius and toggles cleanly in a browser", async () => {
    const { store, postMessage } = await loadStore(false);
    expect(store.unit).toBe("c");

    store.toggle();
    expect(store.unit).toBe("f");
    store.toggle();
    expect(store.unit).toBe("c");
    expect(postMessage).not.toHaveBeenCalled();
  });

  it("posts WebView2 IPC when chosen or toggled inside the desktop window", async () => {
    const { store, postMessage } = await loadStore(true);

    store.choose("f");
    expect(store.unit).toBe("f");
    expect(postMessage).toHaveBeenLastCalledWith("temp-unit:f");

    store.toggle();
    expect(store.unit).toBe("c");
    expect(postMessage).toHaveBeenLastCalledWith("temp-unit:c");
  });

  it("applies host updates via set() without echoing back over IPC", async () => {
    const { store, postMessage } = await loadStore(true);

    store.set("f");
    expect(store.unit).toBe("f");
    expect(postMessage).not.toHaveBeenCalled();

    store.set("c");
    expect(store.unit).toBe("c");
    expect(postMessage).not.toHaveBeenCalled();
  });
});
