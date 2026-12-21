import { describe, expect, it } from "vitest";
import { mount } from "@vue/test-utils";
import IncidentTimeline from "../IncidentTimeline.vue";
import type { Incident } from "@/composables/useEvents";

describe("IncidentTimeline", () => {
  it("renders active and resolved incidents with top processes captured at onset", () => {
    const now = 1_700_000_120_000;
    const events: Incident[] = [
      {
        id: 2,
        metric: "cpu",
        target: "",
        severity: "critical",
        active: true,
        started_ms: now - 45_000,
        resolved_ms: null,
        peak: 97.4,
        threshold: 95,
        unit: "%",
        message: "CPU usage reached critical above 95% (peak 97.4%)",
        top_processes: [
          { pid: 101, name: "cargo", value: 61.5, unit: "%" },
          { pid: 102, name: "rustc", value: 28, unit: "%" },
        ],
      },
      {
        id: 1,
        metric: "probe",
        target: "API",
        severity: "critical",
        active: false,
        started_ms: now - 180_000,
        resolved_ms: now - 120_000,
        peak: 500,
        threshold: 0,
        unit: "",
        message: "Service API is down (HTTP 503)",
        top_processes: [],
      },
    ];

    const wrapper = mount(IncidentTimeline, {
      props: { events, activeCount: 1, severity: "critical", now },
      global: { stubs: { "font-awesome-icon": true } },
    });

    expect(wrapper.find(".incident-summary-pill").text()).toContain("1 active");
    expect(wrapper.find(".incident-summary-pill").classes()).toContain("pill-crit");
    const rows = wrapper.findAll(".incident-row");
    expect(rows).toHaveLength(2);
    expect(rows[0].text()).toContain("Critical");
    expect(rows[0].text()).toContain("ongoing · 45s");
    expect(rows[0].text()).toContain("cargo 61.5%");
    expect(rows[0].text()).toContain("rustc 28%");
    expect(rows[1].text()).toContain("Resolved");
    expect(rows[1].text()).toContain("lasted 1m 0s");
  });

  it("shows All clear when every incident has resolved", () => {
    const wrapper = mount(IncidentTimeline, {
      props: { events: [], activeCount: 0, severity: "ok", now: 1_700_000_000_000 },
      global: { stubs: { "font-awesome-icon": true } },
    });

    expect(wrapper.find(".incident-summary-pill").text()).toContain("All clear");
    expect(wrapper.text()).toContain("No incidents recorded yet.");
  });

  it("shows a Muted pill with remaining duration while alert snooze is active", () => {
    const now = 1_700_000_000_000;
    const wrapper = mount(IncidentTimeline, {
      props: {
        events: [],
        activeCount: 0,
        severity: "ok",
        now,
        snoozedUntilMs: now + 90 * 60_000,
      },
      global: { stubs: { "font-awesome-icon": true } },
    });

    expect(wrapper.text()).toContain("Muted · 1h 30m");
  });
});
