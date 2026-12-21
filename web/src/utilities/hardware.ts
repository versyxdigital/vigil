/**
 * The names of a machine's parts, as the cards have room to show them,
 * and which of its disks get a card.
 */
import type { DiskIoInformation, DiskUsageInformation } from "@/interfaces/SystemInformation";

/** A graphics card's model without its maker: "NVIDIA GeForce RTX 3070"
 *  as "GeForce RTX 3070". */
export function gpuModel(name: string | null | undefined): string {
  const full = (name ?? "").trim();
  const model = full.replace(/^(NVIDIA|AMD|Intel)\s+/, "");
  return model || full;
}

/** What memory is fitted, as much as is known: "DDR5-6000 · Corsair" or "DDR4 · Corsair". */
export function memoryName(
  mem: { type?: string; manufacturer?: string; speed_mts?: number } | null | undefined,
): string {
  const kind =
    mem?.type && typeof mem.speed_mts === "number" && mem.speed_mts > 0
      ? `${mem.type}-${Math.round(mem.speed_mts)}`
      : mem?.type;
  return [kind, mem?.manufacturer].filter(Boolean).join(" · ");
}

/**
 * The disks that get a card each in the compact dashboard, in the order
 * of the cards: the collector's list (the primary disk first) without
 * what isn't a disk to its owner. That is anything of no size (a card
 * reader with no card in it), Linux's loop devices (snap packages), and a
 * device already listed under another mount point.
 */
export function shownDisks(
  disks: DiskUsageInformation[] | null | undefined,
): DiskUsageInformation[] {
  const shown: DiskUsageInformation[] = [];
  for (const disk of disks ?? []) {
    const sized = Number.isFinite(disk.total) && disk.total > 0;
    const listed = shown.some((other) => other.device === disk.device);
    if (sized && !listed && !disk.device.startsWith("/dev/loop")) shown.push(disk);
  }
  return shown;
}

/** Which disk a card is for: where it is mounted, and what its owner
 *  called it if anything. "C: · Games", or "/home". */
export function diskName(disk: { mountpoint: string; label?: string }): string {
  const mountpoint = disk.mountpoint.replace(/\\+$/, "") || disk.mountpoint;
  return disk.label ? `${mountpoint} · ${disk.label}` : mountpoint;
}

/**
 * What a disk is reading and writing, in bytes a second, or null where
 * that isn't known. A machine's only disk does all of the machine's
 * reading and writing, so there the total stands in for a figure of its
 * own.
 */
export function diskThroughput(
  disk: DiskUsageInformation,
  shown: DiskUsageInformation[],
  total: DiskIoInformation | null | undefined,
): number | null {
  const both = (io: DiskIoInformation | null | undefined) =>
    (io?.read_bytes_per_sec ?? 0) + (io?.write_bytes_per_sec ?? 0);
  if (disk.io) return both(disk.io);
  return shown.length === 1 ? both(total) : null;
}

/** Formats a positive minute count concisely: "45m", "2h", "2h 15m". */
export function formatMinutes(mins: number): string {
  const safe = Math.max(0, Math.round(mins));
  const h = Math.floor(safe / 60);
  const m = safe % 60;
  if (h === 0) return `${m}m`;
  if (m === 0) return `${h}h`;
  return `${h}h ${m}m`;
}

/** Formats negotiated link speed ("1 Gbps", "2.5 Gbps", "100 Mbps"), or null when unknown. */
export function formatLinkSpeed(mbps?: number | null): string | null {
  if (!mbps || !Number.isFinite(mbps) || mbps <= 0) return null;
  if (mbps >= 1000) {
    const gbps = mbps / 1000;
    return `${Number.isInteger(gbps) ? gbps.toFixed(0) : gbps.toFixed(1)} Gbps`;
  }
  return `${Math.round(mbps)} Mbps`;
}

/** Formats non-zero interface drop / error counts for compact badges. */
export function formatNetIssue(drops: number, errors: number): string | null {
  const d = Number.isFinite(drops) && drops > 0 ? Math.round(drops) : 0;
  const e = Number.isFinite(errors) && errors > 0 ? Math.round(errors) : 0;
  if (d > 0 && e > 0) return `${d} drop · ${e} err`;
  if (d > 0) return `${d} drop`;
  if (e > 0) return `${e} err`;
  return null;
}
