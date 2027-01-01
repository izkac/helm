/**
 * Separation math for shared-overlay surfaces (review finding I7).
 *
 * `.shell-overlay` — the dialog chrome behind Palette, Find, Hotlist,
 * History, Help, Viewer, Settings, the confirm prompts and every other shell
 * dialog — moved from `--surface-raised` to `--surface-base` in this change.
 * Anything inside those dialogs that was relying on the old dialog fill for
 * its edge had to be re-measured. This module holds the arithmetic so it can
 * be unit-tested without a browser; the live probing lives in
 * `shared-overlay-surfaces.spec.ts`.
 *
 * The question it answers, per interior element: is this box still
 * distinguishable from the surface behind it, and is it *less*
 * distinguishable than it was before the dialog moved? Two independent cues
 * count — a fill step, or a drawn hairline. An element separated by neither
 * is a defect; an element whose strongest cue got weaker is a regression.
 */
import { contrastRatio, parseCssColor } from "./visualDiff.ts";

export type Side = "top" | "right" | "bottom" | "left";
export const SIDES: readonly Side[] = ["top", "right", "bottom", "left"];

export interface EdgeStyle {
  color: string;
  /** Used width in CSS px (0 when the edge draws nothing). */
  width: number;
  style: string;
}

/** A hairline drawn at a box's edge by a *neighbour* rather than by the box.
 *  The viewer's document scroller is the clear case: it draws no border of
 *  its own, but the toolbar's `border-bottom` and the status strip's
 *  `border-top` land exactly on its two interior edges. What the eye sees is
 *  a line at that edge; who owns it in CSS does not change that. */
export interface AdjacentEdge extends EdgeStyle {
  owner: string;
}

/** One filled box inside a dialog, as read from the live webview. */
export interface ProbedBox {
  tag: string;
  classes: string;
  testid: string | null;
  rect: [number, number, number, number];
  /** The element's own computed `background-color`. */
  fill: string;
  /** The computed fill of the nearest opaque-filled ancestor (the dialog
   *  itself when nothing between them paints). */
  backdrop: string;
  /** A human-readable identity for that ancestor. */
  backdropOwner: string;
  /** True when the box sits directly on the dialog's own fill — the only
   *  case where the `--surface-raised` → `--surface-base` move changed what
   *  is behind it. */
  backdropIsDialog: boolean;
  borders: Record<Side, EdgeStyle>;
  outline: EdgeStyle;
  /** Per interior side, a coincident hairline owned by another element. */
  adjacent: Partial<Record<Side, AdjacentEdge>>;
  boxShadow: string;
  /** Sides whose edge lies inside the backdrop's box rather than flush with
   *  it. A full-width strip pinned to the dialog's bottom has one interior
   *  side (top) and needs exactly one hairline; a floating well has four. */
  interiorSides: Side[];
}

/**
 * Alpha of a computed colour string. WebKitGTK returns `rgba(r, g, b, a)`
 * for anything authored with alpha and `oklch(L C H)` (optionally
 * `/ alpha`) for colours authored in oklch.
 */
export function cssAlpha(text: string): number {
  const value = text.trim();
  if (value === "transparent") return 0;
  const rgba = /^rgba?\(([^)]+)\)$/.exec(value);
  if (rgba) {
    const parts = rgba[1]!.split(/[,/]/).map((part) => part.trim()).filter(Boolean);
    if (parts.length < 4) return 1;
    const raw = parts[3]!;
    return raw.endsWith("%") ? Number(raw.slice(0, -1)) / 100 : Number(raw);
  }
  // `color-mix()` computes to `oklab(…)` or `color(srgb …)`.
  const slashed = /^(?:oklch\(|oklab\(|color\(srgb )[^/)]*\/\s*([\d.]+%?)\s*\)$/.exec(value);
  if (slashed) {
    const raw = slashed[1]!;
    return raw.endsWith("%") ? Number(raw.slice(0, -1)) / 100 : Number(raw);
  }
  if (/^(?:oklch\(|oklab\(|color\(srgb )/.test(value) || /^#[0-9a-f]{3,8}$/i.test(value) || /^[a-z]+$/i.test(value)) {
    return 1;
  }
  throw new Error(`cannot read alpha from ${JSON.stringify(text)}`);
}

/** A box only counts as a *filled panel* when its own background is opaque. */
export function isOpaqueFill(text: string): boolean {
  return cssAlpha(text) >= 1;
}

export function maxChannelDelta(
  a: readonly [number, number, number],
  b: readonly [number, number, number],
): number {
  return Math.max(Math.abs(a[0] - b[0]), Math.abs(a[1] - b[1]), Math.abs(a[2] - b[2]));
}

export interface DelimiterReading {
  edge: Side;
  /** Where the line comes from: the box's own border, its outline, or a
   *  neighbour whose border falls on this edge. */
  from: "border" | "outline" | "adjacent";
  owner: string | null;
  color: string;
  widthPx: number;
  /** The hairline against the box it wraps. */
  contrastVsFill: number;
  /** The hairline against the surface it is drawn onto. */
  contrastVsBackdrop: number;
  /** The weaker of the two: a hairline is only as good as its worse edge. */
  contrast: number;
}

export interface SeparationReading {
  fillRgb: [number, number, number];
  backdropRgb: [number, number, number];
  /** Per-channel fill step between the box and what is behind it. */
  fillDelta: number;
  /** WCAG ratio of the same pair. 1.0 means an identical fill. */
  fillContrast: number;
  delimiters: DelimiterReading[];
  /** Interior sides with nothing drawn on them. */
  undelimitedSides: Side[];
  /** The strongest cue the box actually has: the fill step, or — when every
   *  interior side is drawn — the weakest of those hairlines. */
  score: number;
  /** Which cue produced `score`. */
  scoreFrom: "fill" | "delimiter";
  /** False only when the fill is indistinguishable *and* an interior side is
   *  undrawn: nothing at all marks that edge. */
  separated: boolean;
}

/**
 * Measure one box against the surface behind it.
 *
 * `backdropOverride` re-runs the same measurement against a different
 * backdrop — that is how the pre-change (`--surface-raised` dialog) reading
 * is produced, without needing an old build to run.
 */
export function measureSeparation(
  box: ProbedBox,
  options: {
    /** Fill steps at or under this are not a difference. Sourced from the
     *  harness's own pre-registered capture-noise floor, not chosen here. */
    indistinguishableFillDelta: number;
    backdropOverride?: string;
  },
): SeparationReading {
  const fillRgb = parseCssColor(box.fill);
  const backdropRgb = parseCssColor(options.backdropOverride ?? box.backdrop);
  const fillDelta = maxChannelDelta(fillRgb, backdropRgb);
  const fillContrast = contrastRatio(fillRgb, backdropRgb);

  const delimiters: DelimiterReading[] = [];
  const undelimitedSides: Side[] = [];
  const outlineDraws =
    box.outline.width > 0 && box.outline.style !== "none" && isOpaqueFill(box.outline.color);

  for (const side of box.interiorSides) {
    const border = box.borders[side];
    const borderDraws = border.width > 0 && border.style !== "none" && isOpaqueFill(border.color);
    const neighbour = box.adjacent[side];
    const neighbourDraws =
      neighbour != null &&
      neighbour.width > 0 &&
      neighbour.style !== "none" &&
      isOpaqueFill(neighbour.color);
    // Persistent cues first. An outline is usually a focus ring, so crediting
    // it ahead of a neighbour's border would record a transient state as the
    // element's separation and overstate the resting render.
    const source = borderDraws
      ? { from: "border" as const, owner: null, color: border.color, widthPx: border.width }
      : neighbourDraws
        ? { from: "adjacent" as const, owner: neighbour!.owner, color: neighbour!.color, widthPx: neighbour!.width }
        : outlineDraws
          ? { from: "outline" as const, owner: null, color: box.outline.color, widthPx: box.outline.width }
          : null;
    if (!source) {
      undelimitedSides.push(side);
      continue;
    }
    const rgb = parseCssColor(source.color);
    const contrastVsFill = contrastRatio(rgb, fillRgb);
    const contrastVsBackdrop = contrastRatio(rgb, backdropRgb);
    delimiters.push({
      edge: side,
      from: source.from,
      owner: source.owner,
      color: source.color,
      widthPx: source.widthPx,
      contrastVsFill,
      contrastVsBackdrop,
      contrast: Math.min(contrastVsFill, contrastVsBackdrop),
    });
  }

  const wrapped = box.interiorSides.length > 0 && undelimitedSides.length === 0;
  const delimiterScore = wrapped ? Math.min(...delimiters.map((d) => d.contrast)) : 1;
  const score = Math.max(fillContrast, delimiterScore);
  return {
    fillRgb,
    backdropRgb,
    fillDelta,
    fillContrast,
    delimiters,
    undelimitedSides,
    score,
    scoreFrom: delimiterScore > fillContrast ? "delimiter" : "fill",
    separated: fillDelta > options.indistinguishableFillDelta || undelimitedSides.length === 0,
  };
}

/**
 * Collapse identical boxes (a hundred viewer lines, twenty palette rows) to
 * one exemplar each, so the recorded evidence is the set of distinct surface
 * treatments rather than a DOM dump.
 */
export function boxSignature(box: ProbedBox): string {
  return [
    box.tag,
    box.classes.trim().split(/\s+/).sort().join("."),
    box.fill,
    box.backdrop,
    box.interiorSides.slice().sort().join("+"),
    SIDES.map((side) => `${box.borders[side].width}/${box.borders[side].style}/${box.borders[side].color}`).join("|"),
    SIDES.map((side) => {
      const edge = box.adjacent[side];
      return edge ? `${edge.owner}:${edge.width}/${edge.style}/${edge.color}` : "-";
    }).join("|"),
    `${box.outline.width}/${box.outline.style}/${box.outline.color}`,
  ].join(" ~ ");
}

export function dedupeBoxes(boxes: ProbedBox[]): { box: ProbedBox; count: number }[] {
  const seen = new Map<string, { box: ProbedBox; count: number }>();
  for (const box of boxes) {
    const key = boxSignature(box);
    const hit = seen.get(key);
    if (hit) hit.count += 1;
    else seen.set(key, { box, count: 1 });
  }
  return [...seen.values()];
}
