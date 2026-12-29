/**
 * Words for History's row actions (queue-ui spec "History rows show what
 * happened and offer direct actions"): what a row's Retry button offers, why
 * it is disabled, and what the status line says after Retry or Show
 * source/destination. Pure, so the wording is tested once and shared by the
 * row (`HistoryTab.tsx`) and the shell (`main.tsx`).
 */
import type { JobInfo, RetryOutcome, RetryRefusal } from "../generated/api";
import { displayPath } from "../nativePath";

const REFUSALS: Record<RetryRefusal, string> = {
  DetailsUnavailable: "Failure details weren't recorded for this job",
  Unsupported: "This kind of operation can't be retried",
  NothingToRetry: "Nothing failed, so there is nothing to retry",
  NotFinished: "The operation hasn't finished yet",
  NotInHistory: "The operation is no longer in History",
};

export function retryRefusalText(reason: RetryRefusal): string {
  return REFUSALS[reason];
}

export type RetryControl =
  | { kind: "none" }
  | { kind: "available"; count: number }
  | { kind: "unavailable"; reason: string };

/**
 * The row's Retry button: "Retry N" when core can retry, disabled with the
 * reason when the job has failures it cannot retry, and absent when nothing
 * failed (`NothingToRetry`) or core said nothing.
 */
export function retryControl(job: JobInfo): RetryControl {
  const retry = job.retry;
  if (retry == null) return { kind: "none" };
  if ("Available" in retry) return { kind: "available", count: retry.Available.covered };
  if (retry.Unavailable.reason === "NothingToRetry") return { kind: "none" };
  return { kind: "unavailable", reason: retryRefusalText(retry.Unavailable.reason) };
}

/** A refusal for the status line; nothing on success (the new job shows in Active and the band). */
export function retryOutcomeMessage(outcome: RetryOutcome): string | null {
  if (!("Refused" in outcome)) return null;
  const reason = retryRefusalText(outcome.Refused);
  return `Couldn't retry: ${reason[0]!.toLowerCase()}${reason.slice(1)}`;
}

/** When the item is gone, say so and name the folder shown instead. */
export function revealMessage(revealed: { folder: string; item: string; missing?: string | null }): string | null {
  if (revealed.missing == null) return null;
  return `${displayPath(revealed.missing)} is no longer there. Showing ${displayPath(revealed.folder)} instead.`;
}
