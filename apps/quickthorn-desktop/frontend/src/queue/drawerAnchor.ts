/**
 * Resolve which job id the drawer should keep focus/scroll anchored to
 * across a regroup — queue-ui spec, "Queue ordering and interaction preserve
 * operation identity": "Regrouping SHALL preserve keyboard focus and scroll
 * anchors by job ID."
 *
 * `previousOrder`/`nextOrder` are ordered job-id arrays (Active or History,
 * whichever list the anchored control lives in) from consecutive
 * authoritative windows. Ordinary progress updates do not change these
 * arrays' contents or order (`Engine::queue_window`'s `order_generation`
 * only bumps on membership/priority-group change — never a bare progress
 * tick), so the common case is "same order, keep the same anchor" with no
 * regroup at all.
 */
export interface AnchorResolution {
  /** The job id the caller should move focus/scroll to; `undefined` when there is nothing left to anchor to. */
  anchorJobId: number | undefined;
  /** Whether membership or order actually changed between the two snapshots. */
  regrouped: boolean;
}

function sameOrder(a: readonly number[], b: readonly number[]): boolean {
  return a.length === b.length && a.every((id, i) => id === b[i]);
}

export function resolveDrawerAnchor(
  previousOrder: readonly number[],
  nextOrder: readonly number[],
  focusedJobId: number | undefined,
): AnchorResolution {
  if (sameOrder(previousOrder, nextOrder)) {
    return { anchorJobId: focusedJobId, regrouped: false };
  }

  if (focusedJobId !== undefined && nextOrder.includes(focusedJobId)) {
    return { anchorJobId: focusedJobId, regrouped: true };
  }

  // The focused job itself left the list (completed, moved to History,
  // cancelled…). Prefer the nearest surviving neighbour that followed it —
  // reaching past any other also-vanished row in between — and only fall
  // back to a preceding neighbour if nothing after it survived. Landing on
  // an adjacent surviving control, never teleporting to the top, unless
  // nothing from the old neighbourhood survives at all.
  if (focusedJobId !== undefined) {
    const priorIndex = previousOrder.indexOf(focusedJobId);
    if (priorIndex !== -1) {
      for (let i = priorIndex + 1; i < previousOrder.length; i += 1) {
        const candidate = previousOrder[i];
        if (candidate !== undefined && nextOrder.includes(candidate)) {
          return { anchorJobId: candidate, regrouped: true };
        }
      }
      for (let i = priorIndex - 1; i >= 0; i -= 1) {
        const candidate = previousOrder[i];
        if (candidate !== undefined && nextOrder.includes(candidate)) {
          return { anchorJobId: candidate, regrouped: true };
        }
      }
    }
  }

  // Nothing from the old neighbourhood survived — the only safe anchor left
  // is the top of the new list (or nothing, if it is empty too).
  return { anchorJobId: nextOrder[0], regrouped: true };
}
