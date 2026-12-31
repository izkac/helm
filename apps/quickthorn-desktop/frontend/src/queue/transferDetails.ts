/**
 * Truthful presentation for the job-addressed transfer details dialog —
 * OPERATIONS.md "Transfer details dialog". Percents, paths, counts and
 * timing are derived from `Observation` (and `JobInfo` counters that
 * Observation names), never from the current panes or `parked_on`.
 *
 * Runtime caller: `TransferDetails.tsx`, mounted from `main.tsx`.
 */
import { writeClipboardText } from "../clipboard/text";
import type { JobInfo, Observation, RouteSummary } from "../generated/api";
import { formatBytes } from "../panel/format";
import { bytesText, headline, processedBytes, waitingCopy, waitingRef, type WaitingCopy } from "./bandText";
import { operationTitle } from "./operationTitle";

export const OVERALL_PROGRESS_LABEL = "Overall progress";
export const CURRENT_FILE_TRACK_LABEL = "Current file";

export type DetailsTrackKind = "known" | "indeterminate" | "omitted";

export interface DetailsTrack {
  kind: DetailsTrackKind;
  label: string;
  percent?: number;
  bytesText?: string;
  name?: string;
  phaseNote?: string;
}

export interface RouteLeg {
  path: string;
}

export interface DetailsPresentation {
  title: string;
  stateLabel: string;
  /**
   * N13 (task 5.3): the provider retry this job is genuinely blocked on,
   * as display copy — undefined unless `Observation.waiting` carries one.
   * The dialog renders this with the attempt-addressed Stop retrying
   * control, distinct from the footer's per-job Cancel.
   */
  waiting?: WaitingCopy;
  from?: RouteLeg;
  to?: RouteLeg;
  overall: DetailsTrack;
  currentFile: DetailsTrack;
  outcomeCounts?: string;
  speed?: string;
  remaining?: string;
  elapsed?: string;
}

function basename(path: string): string {
  const segments = path.split(/[/\\]+/).filter((segment) => segment.length > 0);
  return segments[segments.length - 1] ?? path;
}

export function overallPercent(job: JobInfo, observation: Observation | undefined): number | undefined {
  if (!observation || observation.total === "Unknown") return undefined;
  const total = observation.total.Known;
  if (total <= 0) return undefined;
  const done = observation.unit === "Bytes" ? processedBytes(job) : job.progress.items_done;
  if (done == null) return job.progress.items_total > 0 ? Math.min(100, Math.round(job.progress.items_done / job.progress.items_total * 100)) : undefined;
  return Math.min(100, Math.round((done / total) * 100));
}

export function currentFilePercent(observation: Observation | undefined): number | undefined {
  const item = observation?.current_item;
  if (item?.verification) {
    const { bytes_read, total_bytes } = item.verification;
    return total_bytes > 0 ? Math.min(100, Math.round(bytes_read / total_bytes * 100)) : undefined;
  }
  if (!item || item.total === "Unknown" || item.transferred === "Unknown") return undefined;
  if (item.total.Known <= 0) return undefined;
  return Math.min(100, Math.round((item.transferred.Known / item.total.Known) * 100));
}

function routeLegs(route: RouteSummary | undefined): { from?: RouteLeg; to?: RouteLeg } {
  if (!route) return {};
  if ("Transfer" in route) {
    return { from: { path: route.Transfer.sources.representative }, to: { path: route.Transfer.destination } };
  }
  if ("Rename" in route) {
    return { from: { path: route.Rename.from }, to: { path: route.Rename.to } };
  }
  if ("MultiRename" in route) {
    return {
      from: { path: route.MultiRename.pairs.representative },
      to: { path: route.MultiRename.representative_to },
    };
  }
  if ("Remove" in route) {
    return { from: { path: route.Remove.targets.representative } };
  }
  if ("Modify" in route) {
    return { from: { path: route.Modify.targets.representative } };
  }
  if ("Create" in route) {
    return { to: { path: route.Create.path } };
  }
  return {};
}

function formatClock(ms: number): string {
  const totalSeconds = Math.round(ms / 1000);
  if (totalSeconds < 60) return `${totalSeconds} sec`;
  const totalMinutes = Math.round(totalSeconds / 60);
  if (totalMinutes < 60) return `${totalMinutes} min`;
  return `${Math.round(totalMinutes / 60)} hr`;
}

function suppressSpeedEta(job: JobInfo, observation?: Observation): boolean {
  // Paused/blocked jobs report no live rate; a job waiting on a provider
  // reconnect is frozen the same way — a pre-interruption sample would
  // read as live progress (design decision 3).
  return job.state === "Paused" || job.state === "AwaitingDecision" || waitingRef(observation) != null;
}

function outcomeCountsText(job: JobInfo, observation: Observation): string | undefined {
  const outcomes = observation.file_outcomes;
  if (!outcomes.split_known) return "Unavailable";
  const total = outcomes.succeeded + outcomes.skipped + outcomes.failed + outcomes.pending;
  const n = (value: number) => value.toLocaleString("en-GB");
  const success = job.verb === "copy" ? "copied" : job.verb === "move" ? "moved" : "succeeded";
  if (outcomes.skipped || outcomes.failed || job.state === "Completed" || job.state === "CompletedWithErrors") {
    return `${n(outcomes.succeeded)} ${success} · ${n(outcomes.skipped)} skipped · ${n(outcomes.failed)} failed` +
      (outcomes.pending ? ` · ${n(outcomes.pending)} remaining` : "");
  }
  if (!total) return undefined;
  const noun = job.verb === "copy" || job.verb === "move"
    ? `${total === 1 ? "file" : "files"} ${success}`
    : total === 1 ? "item" : "items";
  return `${n(outcomes.succeeded)} of ${n(total)} ${noun}`;
}

function currentFileBytes(observation: Observation): string | undefined {
  const item = observation.current_item;
  if (!item) return undefined;
  if (item.verification) return `${formatBytes(item.verification.bytes_read)} of ${formatBytes(item.verification.total_bytes)}`;
  if (item.total === "Unknown" || item.transferred === "Unknown") return "Size unknown";
  return `${formatBytes(item.transferred.Known)} of ${formatBytes(item.total.Known)}`;
}

export function detailsPresentation(
  job: JobInfo,
  observation: Observation | undefined,
): DetailsPresentation {
  const percent = overallPercent(job, observation);
  const filePercent = currentFilePercent(observation);
  const legs = routeLegs(observation?.route);
  const waiting = waitingRef(observation);
  const overall: DetailsTrack = {
    label: OVERALL_PROGRESS_LABEL,
    kind: observation == null ? "omitted" : percent == null ? "indeterminate" : "known",
    percent: percent,
    bytesText: observation ? bytesText(job, observation) : undefined,
  };

  const verifying = observation?.current_item?.verification != null;
  const finalizing = observation?.phase === "Finalizing";
  const currentFile: DetailsTrack = {
    label: verifying ? "Verifying" : CURRENT_FILE_TRACK_LABEL,
    kind: observation?.current_item == null && !finalizing ? "omitted" : filePercent == null ? "indeterminate" : "known",
    percent: filePercent,
    bytesText: observation ? currentFileBytes(observation) : undefined,
    name: finalizing ? undefined : observation?.current_item ? basename(observation.current_item.path) : undefined,
    phaseNote: finalizing ? "Finalizing…" : undefined,
  };

  const item = observation?.current_item;
  const smallFile = !verifying && !finalizing && job.progress.items_total > 1 && observation != null
    && (job.verb === "copy" || job.verb === "move")
    && (item ? item.total !== "Unknown" && item.total.Known <= 1024 * 1024
      && item.transferred !== "Unknown" && (item.transferred.Known === 0 || item.transferred.Known >= item.total.Known)
      : job.progress.bytes_total / job.progress.items_total <= 1024 * 1024);
  if (smallFile && !["Completed", "CompletedWithErrors", "Failed", "Cancelled"].includes(job.state)) {
    const outcomes = observation.file_outcomes;
    const fileCountsKnown = outcomes.split_known;
    const processed = fileCountsKnown ? outcomes.succeeded + outcomes.skipped + outcomes.failed : job.progress.items_done;
    const total = fileCountsKnown ? processed + outcomes.pending : job.progress.items_total;
    currentFile.label = fileCountsKnown ? "Files processed" : "Items processed";
    currentFile.kind = total > 0 ? "known" : "omitted";
    currentFile.percent = total > 0 ? Math.min(100, Math.round(processed / total * 100)) : undefined;
    currentFile.bytesText = `${processed} of ${total} ${fileCountsKnown ? "files" : "items"}`;
  }

  let speed: string | undefined;
  let remaining: string | undefined;
  let elapsed: string | undefined;
  if (!observation) {
    elapsed = "Unavailable";
  } else {
    elapsed = observation.timing.elapsed === "Unavailable"
      ? "Unavailable"
      : formatClock(observation.timing.elapsed.KnownMs);
    if (!suppressSpeedEta(job, observation) && (observation.unit === "Bytes" || observation.timing.rate_files_per_sec != null)) {
      if (observation.timing.rate_bytes_per_sec != null) {
        speed = `${formatBytes(observation.timing.rate_bytes_per_sec)}/s`;
      } else if (job.state === "Running") {
        speed = "Calculating…";
      }
      if (observation.timing.rate_files_per_sec != null) {
        const filesRate = `${observation.timing.rate_files_per_sec} files/s`;
        speed = speed && speed !== "Calculating…" ? `${speed} · ${filesRate}` : filesRate;
      }
      if (observation.timing.eta_ms != null) {
        remaining = `About ${formatClock(observation.timing.eta_ms)}`;
      } else if (job.state === "Running" && observation.timing.rate_bytes_per_sec == null) {
        remaining = "Calculating…";
      }
    }
  }

  return {
    title: operationTitle(job, observation),
    stateLabel: headline(job, observation),
    waiting: waiting ? waitingCopy(waiting) : undefined,
    from: legs.from,
    to: legs.to,
    overall,
    currentFile,
    outcomeCounts: observation ? outcomeCountsText(job, observation) : undefined,
    speed,
    remaining,
    elapsed,
  };
}

/** Writes the path the dialog already displays — VPath never carries a password. */
export async function copyDisplayedPath(
  path: string,
  writeText: (text: string) => Promise<void> = writeClipboardText,
): Promise<void> {
  await writeText(path);
}
