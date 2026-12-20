import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { mount } from "@vue/test-utils";
import { useAuthStore } from "../auth";
import { useSystemStore } from "../system";
import { useLoadingStore } from "../loading";
import AuthGate from "@/components/AuthGate.vue";

function jsonResponse(body: unknown, status = 200) {
  return Promise.resolve(
    new Response(JSON.stringify(body), {
      status,
      headers: { "content-type": "application/json" },
    }),
  );
}

describe("useAuthStore", () => {
  const fetchMock = vi.fn();

  beforeEach(() => {
    setActivePinia(createPinia());
    fetchMock.mockReset();
    vi.stubGlobal("fetch", fetchMock);
  });

  afterEach(() => {
    setActivePinia(undefined);
    vi.unstubAllGlobals();
  });

  it("reads /auth/status and locks the UI without flipping loader.loaded before data arrives", async () => {
    const auth = useAuthStore();
    const system = useSystemStore();
    const loading = useLoadingStore();
    const stopSpy = vi.spyOn(system, "stop");

    fetchMock.mockReturnValueOnce(jsonResponse({ required: true, authenticated: false }));
    await auth.checkStatus();

    expect(auth.required).toBe(true);
    expect(auth.authenticated).toBe(false);
    expect(auth.locked).toBe(true);
    expect(stopSpy).toHaveBeenCalled();
    // Regression check for Blocker #1: loader.loaded must stay false while
    // system.data is unpopulated so DashboardView never dereferences undefined.
    expect(loading.loaded).toBe(false);
    // system.connect must refuse to start polling/sockets while locked.
    system.connect({ websocket: false });
    expect(system.running).toBe(false);
  });

  it("exchanges a valid token via POST /auth, respects server required flag, and logs out cleanly", async () => {
    const auth = useAuthStore();
    const system = useSystemStore();
    const connectSpy = vi.spyOn(system, "connect").mockImplementation(() => {});

    auth.requireAuth();
    expect(auth.locked).toBe(true);

    // Rejects blank input without calling fetch.
    expect(await auth.login("   ")).toBe(false);
    expect(auth.error).toContain("API token");
    expect(fetchMock).not.toHaveBeenCalled();

    // 401 shows a clear invalid-token message.
    fetchMock.mockReturnValueOnce(jsonResponse({ error: "Authentication required." }, 401));
    expect(await auth.login("wrong")).toBe(false);
    expect(auth.authenticated).toBe(false);
    expect(auth.error).toBe("Invalid API token.");

    // 200 unlocks and reconnects, respecting server's required flag.
    fetchMock.mockReturnValueOnce(jsonResponse({ required: true, authenticated: true }, 200));
    expect(await auth.login("  valid-token  ")).toBe(true);
    expect(auth.required).toBe(true);
    expect(auth.authenticated).toBe(true);
    expect(auth.error).toBe("");
    expect(connectSpy).toHaveBeenCalledWith({ websocket: true });

    // DELETE /auth returns 200 JSON { required: true, authenticated: false }.
    const stopSpy = vi.spyOn(system, "stop");
    fetchMock.mockReturnValueOnce(jsonResponse({ required: true, authenticated: false }, 200));
    await auth.logout();
    expect(auth.locked).toBe(true);
    expect(stopSpy).toHaveBeenCalled();

    // If token was cleared server-side, DELETE /auth unlocks instead of trapping user.
    fetchMock.mockReturnValueOnce(jsonResponse({ required: false, authenticated: true }, 200));
    await auth.logout();
    expect(auth.required).toBe(false);
    expect(auth.authenticated).toBe(true);
    expect(auth.locked).toBe(false);
  });

  it("renders AuthGate modal and submits the entered token", async () => {
    const pinia = createPinia();
    setActivePinia(pinia);
    const auth = useAuthStore(pinia);
    const system = useSystemStore(pinia);
    vi.spyOn(system, "connect").mockImplementation(() => {});
    auth.requireAuth();

    fetchMock.mockReturnValueOnce(jsonResponse({ required: true, authenticated: true }, 200));
    const wrapper = mount(AuthGate, {
      global: {
        plugins: [pinia],
        stubs: ["FontAwesomeIcon"],
      },
    });
    const input = wrapper.find("#vigil-api-token");
    await input.setValue("my-token");
    await wrapper.find("form").trigger("submit");
    for (let i = 0; i < 10; i++) await Promise.resolve();

    expect(auth.locked).toBe(false);
    wrapper.unmount();
  });
});
