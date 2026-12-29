/**
 * The file panel's rendering decision, factored out as a pure function so it
 * can be unit-tested without a DOM (`vite.config.ts` pins vitest to
 * `environment: "node"` — Solid components cannot be rendered in tests).
 *
 * The current bounded window collapses to six states. `window` is `undefined`
 * before the tab's first `ListWindow` response has landed, so that one case is
 * `"loading"`. Once a window exists, its typed enumeration phase decides
 * Failed, Slow, or Streaming before Complete selects ready versus empty.
 *
 * The query-level `failure` is checked first and wins over everything else,
 * including a previously held window with rows already on screen: {@link
 * FilePanel.fetchWindow}'s catch branch never clears `window_()`, so a
 * refetch that fails after a prior success leaves stale rows sitting under a
 * signal that just errored. Painting "empty" or "ready" over that would hide
 * the failure; the file-panel spec calls this out by name ("failure stays
 * loud").
 */
import { displayPathText } from "../nativePath";
import type { WindowResult } from "../generated/api";

export type PanelState =
  | { kind: "failed"; message: string }
  | { kind: "loading" }
  | { kind: "streaming" }
  | { kind: "slow" }
  | { kind: "stalled" }
  | { kind: "cancelled" }
  | { kind: "empty" }
  | { kind: "ready" };

export function panelState(
  failure: string | null,
  window: WindowResult | null | undefined,
): PanelState {
  if (failure != null) {
    return { kind: "failed", message: displayPathText(failure) };
  }
  if (window == null) {
    return { kind: "loading" };
  }
  if (window.listing_error != null) {
    return { kind: "failed", message: displayPathText(window.listing_error.reason) };
  }
  if (window.enumeration_phase === "Failed") {
    return { kind: "failed", message: "Unable to read this folder." };
  }
  if (window.enumeration_phase === "Slow") {
    return { kind: "slow" };
  }
  if (window.enumeration_phase === "Stalled") {
    return { kind: "stalled" };
  }
  if (window.enumeration_phase === "Cancelled") {
    return { kind: "cancelled" };
  }
  if (window.enumeration_phase === "Streaming") {
    return { kind: "streaming" };
  }
  return window.total === 0 ? { kind: "empty" } : { kind: "ready" };
}

export interface PanelEmptyCopy {
  title: string;
  hint: string;
}

/** Truthful empty copy for either the underlying folder or a filtered view. */
export function panelEmptyCopy(committedFilter: string | null): PanelEmptyCopy {
  return committedFilter != null && committedFilter.length > 0
    ? { title: "No matching files", hint: "Clear the quick filter to show all files." }
    : { title: "This folder is empty", hint: "Nothing here yet — new files will appear automatically." };
}

/**
 * Whether to show the indeterminate working indicator. Every unfinished
 * listing keeps the quiet in-panel cue until it completes, fails, or is
 * cancelled, including before the first window response arrives.
 */
export function panelWorkingIndicator(state: PanelState): boolean {
  return ["loading", "streaming", "slow", "stalled"].includes(state.kind);
}

/** Copy for the pane's one polite region; failures use the separate alert. */
export function panelStatus(state: PanelState, matchStatus: string): string {
  const withMatch = (message: string) => matchStatus.length > 0
    ? `${matchStatus} · ${message}`
    : message;

  switch (state.kind) {
    case "failed":
      return "";
    case "loading":
      return "Loading…";
    case "streaming":
      return withMatch("Still reading…");
    case "slow":
      return withMatch("Reading is taking longer than usual…");
    case "stalled":
      return withMatch("Reading has stalled.");
    case "cancelled":
      return withMatch("Reading cancelled.");
    case "empty":
      return matchStatus.length > 0 ? matchStatus : "This folder is empty";
    case "ready":
      return matchStatus;
  }
}
