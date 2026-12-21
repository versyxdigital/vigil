import { afterEach, describe, expect, it, vi } from "vitest";
import { HttpError, HttpMaker } from "@/plugins/http";

describe("HttpMaker", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("rejects with the request's own error when the collector can't be reached", async () => {
    const http = new HttpMaker();
    const failure = new TypeError("Failed to fetch");
    vi.stubGlobal("fetch", vi.fn().mockRejectedValue(failure));
    await expect(http.get("system")).rejects.toBe(failure);
  });

  it("hands back the answer and appends query params when the request works", async () => {
    const http = new HttpMaker();
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      status: 200,
      json: async () => ({ ok: true }),
    });
    vi.stubGlobal("fetch", fetchMock);

    const answer = await http.get<{ ok: boolean }>("history", { params: { points: 900 } });
    expect(answer.data).toEqual({ ok: true });
    expect(answer.status).toBe(200);
    expect(fetchMock).toHaveBeenCalledWith(
      expect.stringMatching(/\/history\?points=900$/),
      expect.objectContaining({
        method: "GET",
        credentials: "same-origin",
        cache: "no-store",
      }),
    );
  });

  it("throws an HttpError carrying response status on non-2xx answers", async () => {
    const http = new HttpMaker();
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue({
        ok: false,
        status: 401,
        json: async () => ({ error: "unauthorised" }),
      }),
    );
    await expect(http.get("system")).rejects.toMatchObject({
      name: "HttpError",
      response: { status: 401 },
    });
    await expect(http.get("system")).rejects.toBeInstanceOf(HttpError);
  });
});
