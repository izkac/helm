import type { ManagedLastReport } from "../generated/api";

export interface ManagedStartupNoticeState {
  message: string | null;
  hasWarning: boolean;
  dismissed: boolean;
}

export function initialManagedStartupNoticeState(): ManagedStartupNoticeState {
  return { message: null, hasWarning: false, dismissed: false };
}

export function formatManagedSize(bytes: number): string {
  const gib = 1024 ** 3;
  const mib = 1024 ** 2;
  const kib = 1024;
  if (bytes >= gib) return `${(bytes / gib).toFixed(1)} GB`;
  if (bytes >= mib) return `${(bytes / mib).toFixed(1)} MB`;
  if (bytes >= kib) return `${(bytes / kib).toFixed(1)} KB`;
  return `${bytes} B`;
}

/**
 * Format a calm startup notice from the latest `last-report.json`.
 * Returns null when nothing is ready to quarantine and no volume is low on space.
 */
export function formatManagedStartupNotice(
  report: ManagedLastReport | null | undefined,
): { message: string; hasWarning: boolean } | null {
  if (!report) return null;
  const parts: string[] = [];
  if (report.readyToQuarantineCount > 0) {
    const noun = report.readyToQuarantineCount === 1 ? "folder" : "folders";
    parts.push(
      `${report.readyToQuarantineCount} ${noun} ready to quarantine, ${formatManagedSize(report.readyToQuarantineBytes)}`,
    );
  }
  const warnings = report.lowFreeSpace ?? [];
  for (const warning of warnings) {
    parts.push(
      `Low disk space in ${warning.root}: ${formatManagedSize(warning.freeBytes)} free`,
    );
  }
  if (parts.length === 0) return null;
  return {
    message: parts.join(" · "),
    hasWarning: warnings.length > 0,
  };
}

export function loadManagedStartupNotice(
  state: ManagedStartupNoticeState,
  report: ManagedLastReport | null | undefined,
): ManagedStartupNoticeState {
  if (state.dismissed) return state;
  const formatted = formatManagedStartupNotice(report);
  if (!formatted) return { message: null, hasWarning: false, dismissed: false };
  return { message: formatted.message, hasWarning: formatted.hasWarning, dismissed: false };
}

export function dismissManagedStartupNotice(
  state: ManagedStartupNoticeState,
): ManagedStartupNoticeState {
  return { ...state, message: null, hasWarning: false, dismissed: true };
}
