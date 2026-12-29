/**
 * Run at most one refresh at a time and keep one trailing request.
 * Refresh failures are background failures, so they settle the gate without
 * rejecting an unobserved Promise from an event callback.
 */
export function createSingleFlightTrailingRequest<T>(
  refresh: () => T | PromiseLike<T>,
): () => void {
  let active = false;
  let queued = false;

  async function drain(): Promise<void> {
    if (active) {
      queued = true;
      return;
    }

    active = true;
    try {
      do {
        queued = false;
        try {
          await refresh();
        } catch {
          // A later event must still be able to refresh after this failure.
        }
      } while (queued);
    } finally {
      active = false;
    }
  }

  return () => void drain();
}
