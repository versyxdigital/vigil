import { describe, expect, it } from "vitest";
import { buildHistoryCsv, csvFilename } from "../csv-export";

describe("csv-export", () => {
  it("builds RFC 4180 CSV with ISO timestamps and empty cells for missing optional values", () => {
    const t0 = Date.UTC(2026, 5, 1, 12, 0, 0);
    const t1 = Date.UTC(2026, 5, 1, 12, 0, 1);
    const csv = buildHistoryCsv({
      tsMs: [t0, t1],
      cpu: [12.345, 50],
      cpuTemp: [48.2, null],
      gpu: [30.5, null],
      gpuTemp: [61.0, null],
      memPercent: [44.1, 44.5],
      memUsed: [14.1, 14.25],
      diskRead: [1024, 0],
      diskWrite: [2048, 512],
      diskReadIops: [4, 0],
      diskWriteIops: [8, 2],
      rx: [10000, 20000],
      tx: [5000, 7500],
    });

    const lines = csv.trim().split("\r\n");
    expect(lines).toHaveLength(3);
    expect(lines[0]).toBe(
      "timestamp,cpu_percent,cpu_temp_c,gpu_percent,gpu_temp_c,mem_percent,mem_used_gib,disk_read_bps,disk_write_bps,disk_read_iops,disk_write_iops,net_rx_bps,net_tx_bps",
    );
    expect(lines[1]).toBe(
      "2026-06-01T12:00:00.000Z,12.35,48.2,30.50,61.0,44.10,14.10,1024,2048,4,8,10000,5000",
    );
    expect(lines[2]).toBe(
      "2026-06-01T12:00:01.000Z,50.00,,,,44.50,14.25,0,512,0,2,20000,7500",
    );
  });

  it("formats a clean timestamped filename", () => {
    const dt = new Date(2026, 11, 21, 9, 4, 7);
    expect(csvFilename(dt)).toBe("vigil-history-20261221-090407.csv");
  });
});
