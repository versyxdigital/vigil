import { describe, expect, it } from "vitest";
import {
  MAX_EXPECTED_STATUS_ITEMS,
  MAX_EXPECTED_STATUS_LEN,
  normaliseExpectedStatus,
  validateExpectedStatus,
} from "../probe-status";

describe("probe-status", () => {
  it("normalises space-only values to undefined and trims surrounding ASCII spaces", () => {
    expect(normaliseExpectedStatus(undefined)).toBeUndefined();
    expect(normaliseExpectedStatus(null)).toBeUndefined();
    expect(normaliseExpectedStatus("")).toBeUndefined();
    expect(normaliseExpectedStatus("     ")).toBeUndefined();
    expect(normaliseExpectedStatus("  200, 204  ")).toBe("200, 204");
    // Non-space control whitespace is preserved so validation rejects it.
    expect(normaliseExpectedStatus("\t")).toBe("\t");
  });

  it("accepts blank, exact codes, comma lists, inclusive ranges and status classes", () => {
    for (const valid of [
      "",
      "   ",
      "200",
      "100",
      "599",
      "200, 204",
      "200-299",
      "200-299, 401, 405",
      "1xx",
      "2XX",
      "3xx, 404",
      "5xx",
      "200-200",
    ]) {
      expect(validateExpectedStatus(valid), valid).toBe("");
    }
  });

  it("rejects invalid tokens, control/non-ASCII whitespace, overlong padding, empty entries and over-cap lists", () => {
    expect(validateExpectedStatus("99")).toContain("100–599");
    expect(validateExpectedStatus("600")).toContain("100–599");
    expect(validateExpectedStatus("0200")).toContain("100–599");
    expect(validateExpectedStatus("6xx")).toContain("100–599");
    expect(validateExpectedStatus("0xx")).toContain("100–599");
    expect(validateExpectedStatus("ok")).toContain("100–599");
    expect(validateExpectedStatus("200-250-299")).toContain("100–599");
    expect(validateExpectedStatus("200\n")).toContain("100–599");
    expect(validateExpectedStatus("200,\n204")).toContain("100–599");
    expect(validateExpectedStatus("200\r\n-\r\n299")).toContain("100–599");
    expect(validateExpectedStatus("200,\t204")).toContain("100–599");
    expect(validateExpectedStatus("200,\u00a0204")).toContain("100–599");
    expect(validateExpectedStatus(`200,${" ".repeat(MAX_EXPECTED_STATUS_LEN)}204`)).toContain(
      String(MAX_EXPECTED_STATUS_LEN),
    );
    expect(validateExpectedStatus("300-200")).toContain("not exceed its end");
    expect(validateExpectedStatus("200,")).toContain("empty entries");
    expect(validateExpectedStatus(",200")).toContain("empty entries");
    expect(validateExpectedStatus("200,,204")).toContain("empty entries");

    const atCap = Array.from({ length: MAX_EXPECTED_STATUS_ITEMS }, (_, i) => String(200 + i)).join(
      ", ",
    );
    expect(validateExpectedStatus(atCap)).toBe("");

    const overCap = Array.from(
      { length: MAX_EXPECTED_STATUS_ITEMS + 1 },
      (_, i) => String(200 + i),
    ).join(", ");
    expect(validateExpectedStatus(overCap)).toContain(`at most ${MAX_EXPECTED_STATUS_ITEMS}`);

    // Upfront cap check takes precedence over invalid token errors, matching Rust.
    const overCapWithBad = `999, ${atCap}`;
    expect(validateExpectedStatus(overCapWithBad)).toContain(
      `at most ${MAX_EXPECTED_STATUS_ITEMS}`,
    );
  });
});
