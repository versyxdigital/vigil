/**
 * Validation and normalisation for optional per-probe expected HTTP status
 * specifications. Mirrors ``parse_expected_status`` and
 * ``normalise_expected_status`` in ``src/config.rs`` word-for-word.
 */

export const MAX_EXPECTED_STATUS_ITEMS = 16;
export const MAX_EXPECTED_STATUS_LEN = 160;

const ERR_FORMAT =
  "Expected status must use HTTP codes 100–599, ranges (200-299) or classes (2xx).";

/** Trims surrounding ASCII spaces and turns blank strings into undefined. */
export function normaliseExpectedStatus(raw: string | null | undefined): string | undefined {
  const trimmed = (raw ?? "").replace(/^ +| +$/g, "");
  return trimmed.length > 0 ? trimmed : undefined;
}

function parseStatusCodeToken(raw: string): number | null {
  const token = raw.replace(/^ +| +$/g, "");
  if (!/^\d{3}$/.test(token)) return null;
  const code = Number(token);
  return code >= 100 && code <= 599 ? code : null;
}

/**
 * Validates an optional ``expected_status`` string. Returns an empty string
 * when blank (default 2xx–3xx) or valid, otherwise a plain-English error.
 */
export function validateExpectedStatus(spec: string): string {
  const trimmed = spec.replace(/^ +| +$/g, "");
  if (!trimmed) return "";

  if (trimmed.length > MAX_EXPECTED_STATUS_LEN) {
    return `Expected status can't be longer than ${MAX_EXPECTED_STATUS_LEN} characters.`;
  }
  if (!/^[0-9,\- xX]+$/.test(trimmed)) {
    return ERR_FORMAT;
  }

  const parts = trimmed.split(",");
  if (parts.length > MAX_EXPECTED_STATUS_ITEMS) {
    return `Expected status can list at most ${MAX_EXPECTED_STATUS_ITEMS} codes or ranges.`;
  }

  for (const rawPart of parts) {
    const token = rawPart.replace(/^ +| +$/g, "");
    if (!token) {
      return "Expected status can't contain empty entries (use e.g. 200, 204, 200-299 or 2xx).";
    }
    if (/^[1-5]xx$/i.test(token)) {
      continue;
    }
    const dash = token.indexOf("-");
    if (dash !== -1) {
      const start = parseStatusCodeToken(token.slice(0, dash));
      const end = parseStatusCodeToken(token.slice(dash + 1));
      if (start === null || end === null) return ERR_FORMAT;
      if (start > end) {
        return "Expected status range start must not exceed its end (e.g. 200-299).";
      }
      continue;
    }
    if (parseStatusCodeToken(token) === null) {
      return ERR_FORMAT;
    }
  }

  return "";
}
