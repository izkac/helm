import type { PaneSide } from "../generated/api";

/**
 * Optimistic cursor preview: the panel shifts the highlight the instant a
 * relative cursor step is dispatched, without waiting for core's answer.
 *
 * # Why this exists (and what it deliberately reverses)
 *
 * The panel never tracked a cursor of its own: a locally-held index goes
 * stale the moment a sort reorders the view, and silently pointing at a
 * different file is the same aliasing hazard ADR-0011 records for
 * `EntryId`s. Holding an arrow key made that cost visible — every step is a
 * full IPC round trip, so auto-repeat outruns the answers and the highlight
 * repaints in multi-row bursts instead of gliding one row per press, even
 * though every landing was correct.
 *
 * The compromise (ADR-0079): the preview is **render sugar, never truth**.
 * It only offsets which row is *displayed* as highlighted between dispatch
 * and confirmation. Every action (`Enter`, delete, selection) still resolves
 * through core's authoritative cursor.
 *
 * # Reconciliation is ordered, not first-answer-wins
 *
 * Under auto-repeat every landed window still carries the PREVIOUS press's
 * cursor — in-flight answers are always one step behind the display. An
 * earlier version cleared the preview on the first authoritative window
 * regardless, which snapped the highlight (and the scroll under it) back a
 * row after every press of a burst. So the preview remembers the exact
 * sequence of authoritative landings its dispatched steps promise, and each
 * window **consumes** confirmations in dispatch order: a promised index
 * confirms progress and keeps the rest of the chain; the chain's anchor
 * (a window from before the burst) changes nothing; any index the chain
 * never promised means another mover (click, sort, filter, navigation)
 * landed the cursor — authoritative truth wins and the preview is dropped.
 */
export interface CursorPreview {
  /** Last confirmed authoritative index — the chain's current anchor. */
  start: number;
  /** Authoritative landings the dispatched steps promise, oldest first. */
  expected: number[];
}

/** The index to display while this preview is alive. */
export function previewDisplayIndex(preview: CursorPreview | null): number | null {
  if (preview == null) return null;
  return preview.expected[preview.expected.length - 1] ?? null;
}

/** Predict one Compact arrow over the same row-major slots as core. */
export function compactArrowTarget(base: number, total: number, delta: number): number {
  const width = Math.abs(delta);
  const column = base % width;
  if (base + delta >= total) return column + 1 < Math.min(width, total) ? column + 1 : base;
  if (base + delta < 0 && column > 0) {
    return column - 1 + Math.floor((total - column) / width) * width;
  }
  return Math.max(0, base + delta);
}

/** Pure transition: apply one relative step to the optimistic chain. */
export function stepPreview(
  preview: CursorPreview | null,
  authoritative: number | null | undefined,
  total: number,
  delta: number,
  compactArrow = false,
): CursorPreview | null {
  if (total <= 0 || !Number.isFinite(delta) || !Number.isInteger(delta)) {
    return preview;
  }
  const base = preview == null ? authoritative : previewDisplayIndex(preview);
  if (base == null) {
    return preview;
  }
  const clamped = compactArrow ? compactArrowTarget(base, total, delta)
    : Math.min(Math.max(0, base + delta), total - 1);
  // Parked at a listing edge: the dispatched command lands where we already
  // are, which the existing chain (or the authoritative index) covers.
  if (clamped === base) {
    return preview;
  }
  return preview == null
    ? { start: authoritative!, expected: [clamped] }
    : { start: preview.start, expected: [...preview.expected, clamped] };
}

/** Pure transition: preview Home/End, optionally replacing queued relatives. */
export function absolutePreview(
  preview: CursorPreview | null,
  authoritative: number | null | undefined,
  total: number,
  edge: "first" | "last",
  discardQueued: boolean,
  inFlight?: number | "first" | "last",
): CursorPreview | null {
  if (total <= 0) {
    return preview;
  }
  const target = edge === "first" ? 0 : total - 1;
  if (preview === null) {
    if (authoritative == null || authoritative === target) {
      return preview;
    }
    return { start: authoritative, expected: [target] };
  }

  let expected: number[];
  if (!discardQueued) {
    expected = [...preview.expected];
  } else if (inFlight === undefined) {
    expected = [];
  } else {
    const landing =
      inFlight === "first"
        ? 0
        : inFlight === "last"
          ? total - 1
          : Number.isFinite(inFlight) && Number.isInteger(inFlight)
            ? Math.min(Math.max(0, preview.start + inFlight), total - 1)
            : preview.start;
    expected = landing === preview.start ? [] : [landing];
  }
  if (expected[expected.length - 1] !== target) {
    expected.push(target);
  }
  if (
    expected.length === preview.expected.length &&
    expected.every((landing, index) => landing === preview.expected[index])
  ) {
    return preview;
  }
  return { start: preview.start, expected };
}

/**
 * Is `authoritative` a landing this chain already accounts for — its anchor
 * or one of its promised steps? Such a landing is behind (or at) the display,
 * so revealing it would scroll the pane back under a glide still in flight.
 */
export function previewAccountsFor(
  preview: CursorPreview | null,
  authoritative: number,
): boolean {
  return preview != null
    && (preview.start === authoritative || preview.expected.includes(authoritative));
}

/** Pure transition: consume one authoritative landing, oldest-first. */
export function reconcilePreview(
  preview: CursorPreview,
  authoritative: number,
): CursorPreview | null {
  const at = preview.expected.indexOf(authoritative);
  if (at >= 0) {
    const rest = preview.expected.slice(at + 1);
    // The landing becomes the new anchor so the same window re-read (the
    // reconcile effect re-runs after this write) is recognized as stale.
    return rest.length === 0 ? null : { start: authoritative, expected: rest };
  }
  if (authoritative === preview.start) {
    // A window issued before the pending steps — confirms nothing yet.
    return preview;
  }
  // Another mover landed the cursor somewhere the chain never promised.
  return null;
}

interface PreviewHooks {
  step: (delta: number, paging: boolean) => void;
  absolute: (
    edge: "first" | "last",
    discardQueued: boolean,
    inFlight?: number | "first" | "last",
  ) => void;
  discard: () => void;
}

const panels = new Map<PaneSide, PreviewHooks>();

/** Register `side`'s preview hooks; returns the unregister. */
export function registerPreviewStepper(
  side: PaneSide,
  hooks: PreviewHooks,
): () => void {
  panels.set(side, hooks);
  return () => {
    panels.delete(side);
  };
}

/**
 * Preview one relative cursor step on `side` before its command reaches
 * core; `false` when the panel has not registered a stepper.
 */
export function previewCursorStep(side: PaneSide, delta: number, paging = false): boolean {
  const hooks = panels.get(side);
  if (hooks == null) {
    return false;
  }
  hooks.step(delta, paging);
  return true;
}

/** Preview Home/End on `side`; `false` when its panel is not registered. */
export function previewCursorAbsolute(
  side: PaneSide,
  edge: "first" | "last",
  discardQueued: boolean,
  inFlight?: number | "first" | "last",
): boolean {
  const hooks = panels.get(side);
  if (hooks == null) {
    return false;
  }
  hooks.absolute(edge, discardQueued, inFlight);
  return true;
}

/**
 * Drop `side`'s pending preview so the display falls back to core's
 * authoritative cursor. The shell calls this when a dispatch fails — the
 * promised landing will never arrive, so the chain must not wait for it.
 */
export function discardCursorPreview(side: PaneSide): void {
  panels.get(side)?.discard();
}
