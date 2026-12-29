/**
 * Coalesce `JobUpdated` invalidations into bounded queue refreshes.
 *
 * A copy of many small files publishes job events far faster than the queue
 * can be re-queried; refreshing once per event buried user commands (Pause,
 * Cancel) behind thousands of queries. Here at most one refresh is in flight,
 * refreshes start at most every `minGapMs`, and every job id that was
 * invalidated is refreshed at least once after its last event — so a
 * terminal state is never missed, only arrives at most one gap later.
 *
 * The first event of a quiet period refreshes immediately.
 */
export function createJobRefreshCoalescer(
  refresh: (jobs: number[]) => Promise<unknown>,
  minGapMs = 100,
): (job: number) => void {
  const dirty = new Set<number>();
  let draining = false;
  let lastStart = Number.NEGATIVE_INFINITY;

  async function drain(): Promise<void> {
    draining = true;
    try {
      while (dirty.size > 0) {
        // Measured from the previous refresh's start, not the end of the
        // last drain: events trickling in just slower than a refresh
        // completes must not each get an immediate one.
        const wait = lastStart + minGapMs - Date.now();
        if (wait > 0) await new Promise((resolve) => setTimeout(resolve, wait));
        const jobs = [...dirty];
        dirty.clear();
        lastStart = Date.now();
        try {
          await refresh(jobs);
        } catch {
          // A failed refresh is recovered by the next invalidation; the
          // generation on JobInfo makes a missed one harmless.
        }
      }
    } finally {
      draining = false;
    }
  }

  return (job: number) => {
    dirty.add(job);
    if (!draining) void drain();
  };
}
