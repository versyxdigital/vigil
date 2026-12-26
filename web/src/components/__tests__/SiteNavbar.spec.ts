import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";

describe("SiteNavbar", () => {
  beforeEach(() => {
    vi.resetModules();
    localStorage.clear();
  });

  afterEach(() => {
    delete (window as Window & { ipc?: unknown }).ipc;
    vi.restoreAllMocks();
  });

  it("toggles temperature unit, notifies native host, and excludes .unit-segmented from drag", async () => {
    const postMessage = vi.fn();
    (window as Window & { ipc?: { postMessage: (msg: string) => void } }).ipc = { postMessage };

    const [{ default: SiteNavbar }, { useTempUnitStore }] = await Promise.all([
      import("../SiteNavbar.vue"),
      import("@/stores/tempUnit"),
    ]);

    const pinia = createPinia();
    setActivePinia(pinia);
    const tempUnit = useTempUnitStore();
    tempUnit.load();

    const wrapper = mount(SiteNavbar, {
      global: {
        plugins: [pinia],
        mocks: {
          $route: { name: "dashboard" },
        },
        stubs: {
          RouterLink: { template: "<a><slot /></a>" },
          FontAwesomeIcon: { template: "<span />" },
          SiteLogo: { template: "<span />" },
          PageHeader: { template: "<span />" },
        },
      },
    });

    const fButton = wrapper.find('button[aria-label="Fahrenheit"]');
    expect(fButton.exists()).toBe(true);

    // Mousedown inside .unit-segmented must not initiate a WebView2 title-bar drag.
    await fButton.trigger("mousedown", { button: 0 });
    expect(postMessage).not.toHaveBeenCalledWith("drag");

    // Clicking °F updates the store and notifies the native host.
    await fButton.trigger("click");
    expect(tempUnit.unit).toBe("f");
    expect(fButton.attributes("aria-checked")).toBe("true");
    expect(postMessage).toHaveBeenCalledWith("temp-unit:f");

    // Mousedown on an empty area of the framed navbar still starts a drag.
    await wrapper.find("nav.site-navbar").trigger("mousedown", { button: 0 });
    expect(postMessage).toHaveBeenCalledWith("drag");

    wrapper.unmount();
  });
});
