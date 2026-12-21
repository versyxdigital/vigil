import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { ControlError, MAX_LOG_LINES, useControlStore } from "../control";

function answer(status: number, body?: unknown) {
  return Promise.resolve(
    new Response(body === undefined ? null : JSON.stringify(body), { status }),
  );
}

const status = { version: "0.2.0", serving: true, port: 4500 };

describe("Control Store", () => {
  const fetchMock = vi.fn();

  beforeEach(() => {
    setActivePinia(createPinia());
    fetchMock.mockReset();
    vi.stubGlobal("fetch", fetchMock);
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("finds the control API where there is one", async () => {
    fetchMock.mockReturnValueOnce(answer(200, status));
    const control = useControlStore();

    expect(await control.detect()).toBe(true);
    expect(control.status).toEqual(status);
    // Asked once, however often the answer is wanted.
    expect(await control.detect()).toBe(true);
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("finds nothing in a browser", async () => {
    fetchMock.mockReturnValueOnce(answer(404));
    const control = useControlStore();

    expect(await control.detect()).toBe(false);
    expect(control.status).toBeNull();
    // A 404 is cached so the browser doesn't keep probing the public server.
    expect(await control.detect()).toBe(false);
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("shares one in-flight request when detect is called concurrently", async () => {
    let finish!: (res: Response) => void;
    fetchMock.mockReturnValueOnce(new Promise<Response>((resolve) => (finish = resolve)));
    const control = useControlStore();

    const first = control.detect();
    const second = control.detect();
    expect(fetchMock).toHaveBeenCalledTimes(1);

    finish(new Response(JSON.stringify(status), { status: 200 }));
    expect(await Promise.all([first, second])).toEqual([true, true]);
    expect(control.status).toEqual(status);
  });

  it("retries detect after a transient network or 5xx error", async () => {
    fetchMock
      .mockRejectedValueOnce(new TypeError("Failed to fetch"))
      .mockReturnValueOnce(answer(503))
      .mockReturnValueOnce(answer(200, status));
    const control = useControlStore();

    expect(await control.detect()).toBe(false);
    expect(control.available).toBeNull();

    expect(await control.detect()).toBe(false);
    expect(control.available).toBeNull();

    expect(await control.detect()).toBe(true);
    expect(control.available).toBe(true);
    expect(fetchMock).toHaveBeenCalledTimes(3);
  });

  it("sends only the changed keys and keeps what comes back", async () => {
    const saved = { port_number: 4600 };
    fetchMock.mockReturnValueOnce(answer(200, { settings: saved, status }));
    const control = useControlStore();

    await control.save({ port_number: 4600 });

    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toMatch(/\/control\/settings$/);
    expect(init.method).toBe("PUT");
    expect(JSON.parse(init.body)).toEqual({ port_number: 4600 });
    expect(control.settings).toEqual(saved);
    expect(control.status).toEqual(status);
  });

  it("reports the collector's own reason when a change is refused", async () => {
    fetchMock.mockReturnValueOnce(
      answer(409, { error: "Could not listen on 127.0.0.1:80." }),
    );
    const control = useControlStore();

    await expect(control.save({ port_number: 80 })).rejects.toThrow(
      new ControlError("Could not listen on 127.0.0.1:80."),
    );
    expect(control.settings).toBeNull();
  });

  it("appends new log lines and asks only for later ones", async () => {
    fetchMock
      .mockReturnValueOnce(answer(200, { lines: [{ seq: 1, text: "a" }], newest: 1 }))
      .mockReturnValueOnce(answer(200, { lines: [{ seq: 2, text: "b" }], newest: 2 }));
    const control = useControlStore();

    await control.pollLogs();
    await control.pollLogs();

    expect(fetchMock.mock.calls[1][0]).toMatch(/\/control\/logs\?after=1$/);
    expect(control.logs.map((line) => line.text)).toEqual(["a", "b"]);
  });

  it("keeps no more lines than the collector does", async () => {
    const lines = Array.from({ length: MAX_LOG_LINES + 5 }, (_, i) => ({
      seq: i + 1,
      text: `line ${i + 1}`,
    }));
    fetchMock.mockReturnValueOnce(answer(200, { lines, newest: lines.length }));
    const control = useControlStore();

    await control.pollLogs();

    expect(control.logs).toHaveLength(MAX_LOG_LINES);
    expect(control.logs[0].seq).toBe(6);
  });

  it("starts the log again when the collector has", async () => {
    fetchMock
      .mockReturnValueOnce(answer(200, { lines: [{ seq: 9, text: "old" }], newest: 9 }))
      .mockReturnValueOnce(answer(200, { lines: [{ seq: 1, text: "new" }], newest: 1 }));
    const control = useControlStore();

    await control.pollLogs();
    await control.pollLogs();

    expect(control.logs.map((line) => line.text)).toEqual(["new"]);
  });

  it("tracks update state across check, download, cancel, install, prefs and open-folder", async () => {
    const baseSnapshot = {
      current_version: "1.2.1",
      phase: "available" as const,
      check_on_launch: true,
      eligibility: "supported" as const,
      releases_url: "https://github.com/versyxdigital/vigil/releases",
      release: {
        version: "1.3.0",
        tag_name: "v1.3.0",
        name: "Vigil v1.3.0",
        body: "Release notes",
        published_at: "2026-12-20T00:00:00Z",
        html_url: "https://github.com/versyxdigital/vigil/releases/tag/v1.3.0",
        asset_name: "vigil.exe",
        asset_size: 4_000_000,
      },
      latest_version: "1.3.0",
      checked_at: 1797724800,
    };

    fetchMock
      .mockReturnValueOnce(answer(200, baseSnapshot))
      .mockReturnValueOnce(answer(200, { ...baseSnapshot, phase: "checking" }))
      .mockReturnValueOnce(answer(200, { ...baseSnapshot, phase: "downloading" }))
      .mockReturnValueOnce(answer(200, { ...baseSnapshot, phase: "available" }))
      .mockReturnValueOnce(
        answer(200, { ...baseSnapshot, skipped_version: "1.3.0", check_on_launch: false }),
      )
      .mockReturnValueOnce(answer(200, { ...baseSnapshot, phase: "installing" }))
      .mockReturnValueOnce(answer(204));

    const control = useControlStore();
    expect(control.hasActionableUpdate).toBe(false);

    await control.refreshUpdate();
    expect(control.hasActionableUpdate).toBe(true);
    expect(fetchMock.mock.calls[0][0]).toMatch(/\/control\/update$/);

    await control.checkUpdates();
    expect(fetchMock.mock.calls[1][0]).toMatch(/\/control\/update\/check$/);
    expect(fetchMock.mock.calls[1][1].method).toBe("POST");

    await control.downloadUpdate();
    expect(fetchMock.mock.calls[2][0]).toMatch(/\/control\/update\/download$/);
    expect(control.hasActionableUpdate).toBe(true);

    await control.cancelUpdate();
    expect(fetchMock.mock.calls[3][0]).toMatch(/\/control\/update\/cancel$/);

    await control.setUpdatePrefs({ check_on_launch: false, skip_version: "1.3.0" });
    expect(fetchMock.mock.calls[4][0]).toMatch(/\/control\/update\/prefs$/);
    expect(fetchMock.mock.calls[4][1].method).toBe("PUT");
    expect(JSON.parse(fetchMock.mock.calls[4][1].body)).toEqual({
      check_on_launch: false,
      skip_version: "1.3.0",
    });
    // Skipping the available version suppresses the actionable badge.
    expect(control.hasActionableUpdate).toBe(false);

    await control.installUpdate();
    expect(fetchMock.mock.calls[5][0]).toMatch(/\/control\/update\/install$/);

    await control.openUpdateFolder();
    expect(fetchMock.mock.calls[6][0]).toMatch(/\/control\/update\/open-folder$/);
    expect(fetchMock.mock.calls[6][1].method).toBe("POST");
  });

  it("snoozes and resumes alerts via POST /control/alerts/snooze", async () => {
    const muted = { ...status, alerts_snoozed_until_ms: 1_900_000_000_000 };
    fetchMock
      .mockReturnValueOnce(answer(200, muted))
      .mockReturnValueOnce(answer(200, status));
    const control = useControlStore();

    await control.snoozeAlerts(30);
    expect(fetchMock.mock.calls[0][0]).toMatch(/\/control\/alerts\/snooze$/);
    expect(fetchMock.mock.calls[0][1].method).toBe("POST");
    expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({ minutes: 30 });
    expect(control.status?.alerts_snoozed_until_ms).toBe(1_900_000_000_000);

    await control.snoozeAlerts(0);
    expect(JSON.parse(fetchMock.mock.calls[1][1].body)).toEqual({ minutes: 0 });
    expect(control.status?.alerts_snoozed_until_ms).toBeUndefined();
  });
});
