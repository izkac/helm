/**
 * Stable `data-testid` strings for dual-pane shell hooks.
 *
 * Playwright smoke locates panes and row lists by these ids rather than CSS
 * class names. Kept as pure helpers so the contract is unit-tested without a
 * DOM (vitest runs in `node` on purpose — see vite.config.ts).
 */
import type { PaneSide } from "../generated/api";

/** Pane shell: `pane-left` / `pane-right`. */
export function paneTestId(side: PaneSide): string {
  return `pane-${side}`;
}

/** Row list / scroller inside a pane: `pane-left-rows` / `pane-right-rows`. */
export function paneRowsTestId(side: PaneSide): string {
  return `pane-${side}-rows`;
}

/** Sort control: `pane-left-sort-name`, etc. */
export function paneSortTestId(side: PaneSide, key: string): string {
  return `pane-${side}-sort-${key.toLowerCase()}`;
}

/** Breadcrumb target button, indexed in core order. */
export function paneBreadcrumbTestId(side: PaneSide, index: number): string {
  return `pane-${side}-breadcrumb-${index}`;
}

/** Drive-menu button opening the pane's locations dropdown. */
export function paneDriveMenuTestId(side: PaneSide): string {
  return `pane-${side}-drive-menu`;
}

/** Refresh button for one pane's active tab. */
export function paneRefreshTestId(side: PaneSide): string {
  return `pane-${side}-refresh`;
}

/** Per-pane footer below the listing. */
export function paneFooterTestId(side: PaneSide): string {
  return `pane-${side}-footer`;
}

/** Centred listing-state overlay inside the pane's row viewport. */
export function paneListingStateTestId(side: PaneSide): string {
  return `pane-${side}-listing-state`;
}

/** Small indeterminate working indicator shown while listing is unfinished. */
export function paneProgressTestId(side: PaneSide): string {
  return `pane-${side}-progress`;
}

/** Cancel-listing control, shown only while Stalled. */
export function paneCancelTestId(side: PaneSide): string {
  return `pane-${side}-cancel`;
}

/** Retry control, shown in the Failed and Cancelled states. */
export function paneRetryTestId(side: PaneSide): string {
  return `pane-${side}-retry`;
}

/** Back control shown beside Retry after a listing is cancelled. */
export function paneBackTestId(side: PaneSide): string {
  return `pane-${side}-back`;
}

/** The N14 unavailable-route state region inside the pane body. */
export function paneUnavailableTestId(side: PaneSide): string {
  return `pane-${side}-unavailable`;
}

/** The N13 retry banner above a live remote listing. */
export function paneRecoveryTestId(side: PaneSide): string {
  return `pane-${side}-recovery`;
}

/** Stop retrying, in the N13 banner and on the N14 pane while a retry is live. */
export function paneStopRetryTestId(side: PaneSide): string {
  return `pane-${side}-stop-retry`;
}

/** The stale-context line on an Unavailable pane ("Last loaded … Not current"). */
export function paneStaleContextTestId(side: PaneSide): string {
  return `pane-${side}-stale-context`;
}

/** The inline Stop-retrying outcome disclosure. */
export function paneRecoveryOutcomeTestId(side: PaneSide): string {
  return `pane-${side}-recovery-outcome`;
}
