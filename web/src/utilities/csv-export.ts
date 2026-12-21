/**
 * Client-side CSV export for the dashboard's in-memory ``longHistory`` ring.
 * Runs wholly in the browser over data already received, adding zero load to
 * the collector.
 */

export interface LongHistoryExport {
  tsMs: number[];
  cpu: number[];
  cpuTemp: Array<number | null>;
  gpu: Array<number | null>;
  gpuTemp: Array<number | null>;
  memPercent: number[];
  memUsed: number[];
  diskRead: number[];
  diskWrite: number[];
  diskReadIops: number[];
  diskWriteIops: number[];
  rx: number[];
  tx: number[];
}

const HEADER = [
  "timestamp",
  "cpu_percent",
  "cpu_temp_c",
  "gpu_percent",
  "gpu_temp_c",
  "mem_percent",
  "mem_used_gib",
  "disk_read_bps",
  "disk_write_bps",
  "disk_read_iops",
  "disk_write_iops",
  "net_rx_bps",
  "net_tx_bps",
].join(",");

function cell(value: number | null | undefined, decimals?: number): string {
  if (typeof value !== "number" || !Number.isFinite(value)) return "";
  return decimals === undefined ? String(Math.round(value)) : value.toFixed(decimals);
}

/** Serialises ``history`` into an RFC 4180 CSV string with ISO 8601 timestamps. */
export function buildHistoryCsv(history: LongHistoryExport): string {
  const len = history.tsMs.length;
  const rows: string[] = [HEADER];
  for (let i = 0; i < len; i++) {
    const ts = history.tsMs[i];
    if (!Number.isFinite(ts)) continue;
    rows.push(
      [
        new Date(ts).toISOString(),
        cell(history.cpu[i], 2),
        cell(history.cpuTemp[i], 1),
        cell(history.gpu[i], 2),
        cell(history.gpuTemp[i], 1),
        cell(history.memPercent[i], 2),
        cell(history.memUsed[i], 2),
        cell(history.diskRead[i]),
        cell(history.diskWrite[i]),
        cell(history.diskReadIops[i]),
        cell(history.diskWriteIops[i]),
        cell(history.rx[i]),
        cell(history.tx[i]),
      ].join(","),
    );
  }
  return rows.join("\r\n") + "\r\n";
}

/** Builds a clean timestamped filename like ``vigil-history-20261221-143005.csv``. */
export function csvFilename(now = new Date()): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  const date = `${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}`;
  const time = `${pad(now.getHours())}${pad(now.getMinutes())}${pad(now.getSeconds())}`;
  return `vigil-history-${date}-${time}.csv`;
}

/** Triggers a browser download of the buffered history CSV. Returns ``false``
 *  when no samples have been buffered yet. */
export function downloadHistoryCsv(history: LongHistoryExport): boolean {
  if (history.tsMs.length === 0) return false;
  const csv = buildHistoryCsv(history);
  const blob = new Blob([csv], { type: "text/csv;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = csvFilename();
  document.body.appendChild(anchor);
  anchor.click();
  anchor.remove();
  URL.revokeObjectURL(url);
  return true;
}
