import type { PaneCapacity } from "../generated/api";
import { formatBytes } from "./format";

const GIB = 1024 ** 3;
const LOW_FREE_BYTES = 10 * GIB;
const LOW_VOLUME_MIN_BYTES = 32 * GIB;
const CRITICAL_FREE_BYTES = 2 * GIB;
const CRITICAL_VOLUME_MIN_BYTES = 16 * GIB;

export type PaneCapacityLevel = "normal" | "low" | "critical";

export interface PaneCapacityPresentation {
  state: "known" | "pending" | "unavailable";
  level: PaneCapacityLevel;
  totalBytes: number | null;
  availableBytes: number | null;
  usedBytes: number | null;
  usedRatio: number | null;
  usedCopy: string | null;
  freeCopy: string | null;
  totalCopy: string | null;
  wideCopy: string;
  narrowCopy: string;
  meterText: string | null;
}

function capacityLevel(
  totalBytes: number,
  availableBytes: number,
  usedRatio: number | null,
): PaneCapacityLevel {
  if (usedRatio == null || totalBytes <= 0) return "normal";
  if (
    usedRatio >= 0.95 ||
    (totalBytes >= CRITICAL_VOLUME_MIN_BYTES && availableBytes < CRITICAL_FREE_BYTES)
  ) {
    return "critical";
  }
  if (
    usedRatio >= 0.85 ||
    (totalBytes >= LOW_VOLUME_MIN_BYTES && availableBytes < LOW_FREE_BYTES)
  ) {
    return "low";
  }
  return "normal";
}

export function paneCapacityPresentation(
  capacity?: PaneCapacity | null,
  pending = false,
): PaneCapacityPresentation {
  if (capacity == null) {
    const copy = pending ? "Checking space…" : "Space unavailable";
    return {
      state: pending ? "pending" : "unavailable",
      level: "normal",
      totalBytes: null,
      availableBytes: null,
      usedBytes: null,
      usedRatio: null,
      usedCopy: null,
      freeCopy: null,
      totalCopy: null,
      wideCopy: copy,
      narrowCopy: copy,
      meterText: null,
    };
  }

  const totalBytes = capacity.total_bytes;
  const availableBytes = capacity.available_bytes;
  const usedBytes = Math.max(0, totalBytes - availableBytes);
  const usedRatio = totalBytes > 0 ? Math.min(1, usedBytes / totalBytes) : null;
  const usedCopy = formatBytes(usedBytes);
  const freeCopy = formatBytes(availableBytes);
  const totalCopy = formatBytes(totalBytes);

  return {
    state: "known",
    level: capacityLevel(totalBytes, availableBytes, usedRatio),
    totalBytes,
    availableBytes,
    usedBytes,
    usedRatio,
    usedCopy: `${usedCopy} used`,
    freeCopy: `${freeCopy} free`,
    totalCopy,
    wideCopy: `${freeCopy} free of ${totalCopy}`,
    narrowCopy: `${freeCopy} free`,
    meterText: usedRatio == null ? null : `${usedCopy} used, ${freeCopy} free, ${totalCopy} total`,
  };
}

export interface PaneCapacityHydration {
  hydrate: () => Promise<void>;
  settle: () => void;
  reportFailure: (error: unknown) => void;
}

/** Run the one startup probe without letting its failure abort desktop startup. */
export async function runPaneCapacityHydration(options: PaneCapacityHydration): Promise<void> {
  try {
    await options.hydrate();
  } catch (error) {
    options.reportFailure(error);
  } finally {
    options.settle();
  }
}
