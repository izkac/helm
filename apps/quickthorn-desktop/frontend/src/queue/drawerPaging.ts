/**
 * Bounded pagination for the drawer's Active/History tabs —
 * `Query::QueueWindow { view, offset, len }`, capped at `MAX_QUEUE_WINDOW_LEN`
 * (128) by the API, which refuses anything larger with a typed error.
 *
 * Page size: 50, for both views. Active queues are concurrency-limited in
 * practice (a handful of jobs), so 50 comfortably shows the whole unfinished
 * set in one fetch — the regression this change exists to fix ("1 running +
 * 1 queued job visible with no scrolling") needs far fewer than that. History
 * can genuinely be large, so it pages; 50 keeps a single page's render/parse
 * cost small while leaving headroom under the 128 cap for a future page-size
 * change without hitting it by default. Using the same number for both keeps
 * one constant to reason about rather than two arbitrary ones.
 */
import type { JobInfo } from "../generated/api";

export const MAX_QUEUE_WINDOW_LEN = 128;
export const ACTIVE_PAGE_SIZE = 50;
export const HISTORY_PAGE_SIZE = 50;

export interface QueueWindowState {
  jobs: JobInfo[];
  total: number;
}

/**
 * Fold one fetched `Query::QueueWindow` page into the loaded set.
 *
 * `offset === 0` replaces the loaded set wholesale — a fresh drawer open, or
 * a reload after regrouping, both start again from the top rather than
 * accumulating rows a stale earlier page already produced. Any other offset
 * appends after the jobs already loaded up to that offset, so paging in
 * order ("load more") grows the loaded set — never "the latest N jobs
 * treated as the whole queue". A page that would start past the loaded rows
 * (they were replaced by a shorter offset-0 page meanwhile) is dropped: it
 * would leave a gap.
 */
export function mergeQueueWindowPage(
  prev: QueueWindowState,
  page: { jobs: JobInfo[]; offset: number; total: number },
): QueueWindowState {
  if (page.offset > prev.jobs.length) return prev;
  const jobs = page.offset === 0 ? page.jobs : [...prev.jobs.slice(0, page.offset), ...page.jobs];
  return { jobs, total: page.total };
}

export function hasMore(state: QueueWindowState): boolean {
  return state.jobs.length < state.total;
}

/** The visible "loaded of total" count — never silent about a partial load. */
export function loadedOfTotalText(state: QueueWindowState): string {
  if (state.jobs.length >= state.total) return `${state.total} loaded`;
  return `${state.jobs.length} of ${state.total} loaded`;
}
