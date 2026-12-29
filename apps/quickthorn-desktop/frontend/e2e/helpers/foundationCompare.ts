/**
 * Pure comparison logic for the foundation region evidence spec
 * (`visual-foundation.spec.ts`, workspace-visual-foundation task 4.3).
 *
 * Everything here is pixel/verdict arithmetic on decoded RGBA buffers or
 * plain values, so it is unit-tested under vitest without a browser. PNG IO
 * stays in `visualCapture.ts`; cropping/diffing stays in `visualDiff.ts`.
 */
import type { RgbaImage } from "./visualDiff.ts";

/** Parsed form of the manifest's recorded ink threshold rule. */
export interface InkThreshold {
  op: "<" | ">";
  value: number;
}

/**
 * Parse the threshold rule the manifest records for a text probe, e.g.
 * "all RGB channels <135" (dark ink) or "all RGB channels >145" (light ink).
 * The comparison must use the SAME rule the measurement recorded, so the
 * rule is parsed from the manifest text rather than re-chosen here.
 */
export function parseInkThreshold(text: string): InkThreshold {
  const match = /^all RGB channels ([<>])(\d+)$/.exec(text.trim());
  if (!match) {
    throw new Error(`unrecognized ink threshold rule: ${JSON.stringify(text)}`);
  }
  return { op: match[1] as "<" | ">", value: Number(match[2]) };
}

function medianOf(values: number[]): number {
  const sorted = [...values].sort((a, b) => a - b);
  return sorted[Math.floor(sorted.length / 2)]!;
}

export interface InkStats {
  medianRgb: [number, number, number];
  /** Tight ink bounding box, [x,y,width,height] in crop coordinates. */
  bounds: [number, number, number, number];
  pixelCount: number;
}

/**
 * Thresholded text ink inside a crop, using the manifest's recorded rule:
 * a pixel is ink only when ALL THREE channels satisfy the threshold. Returns
 * null when the crop holds no ink at all. This locates glyph pixels; it does
 * not pretend to recover a CSS font (same caveat the manifest records).
 */
export function inkStats(image: RgbaImage, rule: InkThreshold): InkStats | null {
  const channels: number[][] = [[], [], []];
  let minX = image.width;
  let minY = image.height;
  let maxX = -1;
  let maxY = -1;
  let pixelCount = 0;
  for (let y = 0; y < image.height; y += 1) {
    for (let x = 0; x < image.width; x += 1) {
      const i = (y * image.width + x) * 4;
      const r = image.data[i]!;
      const g = image.data[i + 1]!;
      const b = image.data[i + 2]!;
      const isInk =
        rule.op === "<"
          ? r < rule.value && g < rule.value && b < rule.value
          : r > rule.value && g > rule.value && b > rule.value;
      if (!isInk) continue;
      channels[0]!.push(r);
      channels[1]!.push(g);
      channels[2]!.push(b);
      pixelCount += 1;
      if (x < minX) minX = x;
      if (y < minY) minY = y;
      if (x > maxX) maxX = x;
      if (y > maxY) maxY = y;
    }
  }
  if (pixelCount === 0) return null;
  return {
    medianRgb: [medianOf(channels[0]!), medianOf(channels[1]!), medianOf(channels[2]!)],
    bounds: [minX, minY, maxX - minX + 1, maxY - minY + 1],
    pixelCount,
  };
}

/**
 * Evidence filenames must survive a checkout on every OS Quickthorn ships for, and
 * Windows rejects `:` in a path outright — a colon in a committed filename
 * fails `git clone` there, not just the write. Region keys keep their `:`
 * (`appearance:dialog` is the manifest's id and a fine JSON key); only the
 * on-disk name is slugged. Any character Windows reserves collapses to `-`,
 * with runs folded so `a::b` and `a:b` cannot land on different names by
 * accident.
 */
export function evidenceFileSlug(regionKey: string): string {
  const slugged = regionKey.replace(/[<>:"/\\|?*\x00-\x1f]+/g, "-").replace(/^-+|-+$/g, "");
  if (slugged.length === 0) {
    throw new Error(`region key ${JSON.stringify(regionKey)} slugs to an empty filename`);
  }
  return slugged;
}

/** A rectangle as the manifest and the DOM both spell it: [x, y, w, h]. */
export type Rect = readonly [number, number, number, number];

/**
 * Where a probe sits inside its region, as fractions of the region box. Two
 * probes are like-for-like only when these four numbers agree: the reference
 * probe is measured inside the reference region, the live probe has to sit at
 * the same place inside the live region, or the two "ink" readings are of
 * different things.
 */
export function relativeRect(outer: Rect, inner: Rect): [number, number, number, number] {
  if (outer[2] <= 0 || outer[3] <= 0) {
    throw new Error(`region [${outer.join(",")}] has no area to place a probe in`);
  }
  return [
    (inner[0] - outer[0]) / outer[2],
    (inner[1] - outer[1]) / outer[3],
    inner[2] / outer[2],
    inner[3] / outer[3],
  ];
}

export interface DerivedProbe {
  /** Absolute probe rect in the live capture's coordinates. */
  rect: [number, number, number, number];
  /** The reference probe's placement inside the reference region. */
  referenceRelative: [number, number, number, number];
  /** The derived probe's placement inside the live region. */
  liveRelative: [number, number, number, number];
  /** Plain-language record of what the probe actually covers. */
  coverage: string;
}

export type ProbeDerivation =
  | { ok: true; probe: DerivedProbe }
  | { ok: false; reason: string };

/**
 * Derive a live ink probe that is positionally equivalent to the manifest's.
 *
 * The manifest measures reference ink inside a small recorded probe box, not
 * across the whole region. Thresholding the *entire* live region instead
 * compares different areas holding different content, and sweeps non-text
 * pixels (row icon artwork, control fills) into the "ink" set — a number that
 * looks like a comparison and is not one. So the reference probe's placement
 * is expressed as fractions of the reference region and replayed against the
 * live region box.
 *
 * `excludeLeftOfX` is the live icon column's right edge: file-type artwork is
 * a host-theme difference (enumerated correction 8), never text, so it is cut
 * out of the probe rather than averaged into it. When the exclusion or the
 * region geometry leaves nothing measurable, this returns a stated reason —
 * the caller records `ink: null` with that reason instead of a number.
 */
export function deriveInkProbe(args: {
  referenceBounds: Rect;
  referenceProbeBounds: Rect | null;
  liveRect: Rect;
  excludeLeftOfX?: number | null;
  /** Smallest probe edge worth thresholding, in px. */
  minSize?: number;
}): ProbeDerivation {
  const minSize = args.minSize ?? 6;
  const probe = args.referenceProbeBounds;
  if (!probe) {
    return { ok: false, reason: "the manifest records no text probe for this region" };
  }
  const region = args.referenceBounds;
  const inside =
    probe[0] >= region[0] &&
    probe[1] >= region[1] &&
    probe[0] + probe[2] <= region[0] + region[2] &&
    probe[1] + probe[3] <= region[1] + region[3];
  if (!inside) {
    return {
      ok: false,
      reason: `the manifest text probe [${probe.join(",")}] is not inside the region bounds [${region.join(",")}], so it has no proportional place to replay`,
    };
  }
  const referenceRelative = relativeRect(region, probe);
  const live = args.liveRect;
  let x = Math.round(live[0] + referenceRelative[0] * live[2]);
  const y = Math.round(live[1] + referenceRelative[1] * live[3]);
  let width = Math.max(1, Math.round(referenceRelative[2] * live[2]));
  const height = Math.max(1, Math.round(referenceRelative[3] * live[3]));
  let excluded = false;
  const cut = args.excludeLeftOfX ?? null;
  if (cut !== null && x < cut) {
    width -= cut - x;
    x = cut;
    excluded = true;
  }
  const liveRight = live[0] + live[2];
  if (x + width > liveRight) width = Math.round(liveRight - x);
  if (width < minSize || height < minSize) {
    return {
      ok: false,
      reason: `the derived probe collapses to ${width}x${height}px${excluded ? " after excluding the icon column" : ""}, under the ${minSize}px minimum edge`,
    };
  }
  const rect: [number, number, number, number] = [x, y, width, height];
  const liveRelative = relativeRect(live, rect);
  const coverage =
    `live [${rect.join(",")}] replays the manifest probe [${probe.join(",")}], which sits at ` +
    `${(referenceRelative[0] * 100).toFixed(1)}%/${(referenceRelative[1] * 100).toFixed(1)}% of the reference region ` +
    `and spans ${(referenceRelative[2] * 100).toFixed(1)}%x${(referenceRelative[3] * 100).toFixed(1)}% of it` +
    (excluded ? `; the icon column (left of x=${cut}) is excluded` : "");
  return { ok: true, probe: { rect, referenceRelative, liveRelative, coverage } };
}

export interface NonSurfaceExtent {
  /** Tight bounding box of the non-surface pixels, in crop coordinates. */
  bounds: [number, number, number, number];
  pixelCount: number;
}

/**
 * Tight bounds of everything in a crop that is NOT the region's recorded
 * surface, using the manifest's own calibrated channel tolerance. Used to
 * measure the reference's drawn icon extent inside the row's icon column:
 * the ink threshold cannot find a coloured folder glyph (a blue folder is not
 * "all channels <135"), and the calibrated tolerance is a recorded number
 * rather than one chosen after seeing the render.
 */
export function nonSurfaceExtent(
  image: RgbaImage,
  surface: readonly [number, number, number],
  tolerance: number,
): NonSurfaceExtent | null {
  let minX = image.width;
  let minY = image.height;
  let maxX = -1;
  let maxY = -1;
  let pixelCount = 0;
  for (let y = 0; y < image.height; y += 1) {
    for (let x = 0; x < image.width; x += 1) {
      const i = (y * image.width + x) * 4;
      const delta = Math.max(
        Math.abs(image.data[i]! - surface[0]),
        Math.abs(image.data[i + 1]! - surface[1]),
        Math.abs(image.data[i + 2]! - surface[2]),
      );
      if (delta <= tolerance) continue;
      pixelCount += 1;
      if (x < minX) minX = x;
      if (y < minY) minY = y;
      if (x > maxX) maxX = x;
      if (y > maxY) maxY = y;
    }
  }
  if (pixelCount === 0) return null;
  return { bounds: [minX, minY, maxX - minX + 1, maxY - minY + 1], pixelCount };
}

export type IconExtent =
  | { ok: true; bounds: [number, number, number, number]; pixelCount: number; ruleRows: number }
  | { ok: false; reason: string };

/**
 * The drawn file-type icon's extent inside a row's icon column, measured from
 * the reference raster (VISUAL-CONTRACT correction 8: icon box, scale and
 * alignment are compared even though the glyph artwork is host-specific).
 *
 * Two things share the band with the icon and have to be separated from it
 * without inventing a cut-off:
 *
 * - the row hairlines, which run the full width of the row. A scanline that
 *   is non-surface in columns where nothing is drawn is a rule, not a glyph,
 *   so those scanlines drop out. "Columns where nothing is drawn" is the
 *   band's own median column occupancy — measured, not chosen.
 * - the cursor outline and the selection fill, which cross the icon column on
 *   state rows. Those cannot be separated from the glyph at all, and an
 *   extent that reaches a band edge says so: an icon sitting inside its
 *   column has surface margin on all four sides. That case returns a reason
 *   rather than a number.
 */
export function drawnIconExtent(
  band: RgbaImage,
  surface: readonly [number, number, number],
  tolerance: number,
): IconExtent {
  const { width, height } = band;
  if (width < 3 || height < 3) {
    return { ok: false, reason: `icon column band is only ${width}x${height}px` };
  }
  const drawn: boolean[][] = [];
  for (let y = 0; y < height; y += 1) {
    const row: boolean[] = [];
    for (let x = 0; x < width; x += 1) {
      const i = (y * width + x) * 4;
      row.push(
        Math.max(
          Math.abs(band.data[i]! - surface[0]),
          Math.abs(band.data[i + 1]! - surface[1]),
          Math.abs(band.data[i + 2]! - surface[2]),
        ) > tolerance,
      );
    }
    drawn.push(row);
  }
  const columnCounts: number[] = [];
  for (let x = 0; x < width; x += 1) {
    let count = 0;
    for (let y = 0; y < height; y += 1) if (drawn[y]![x]) count += 1;
    columnCounts.push(count);
  }
  const sorted = [...columnCounts].sort((a, b) => a - b);
  const median = sorted[Math.floor(sorted.length / 2)]!;
  const glyphColumn = columnCounts.map((count) => count > median);
  let ruleRows = 0;
  const keptRow: boolean[] = [];
  for (let y = 0; y < height; y += 1) {
    let isRule = false;
    for (let x = 0; x < width; x += 1) {
      if (!glyphColumn[x] && drawn[y]![x]) {
        isRule = true;
        break;
      }
    }
    keptRow.push(!isRule);
    if (isRule) ruleRows += 1;
  }
  let minX = width;
  let minY = height;
  let maxX = -1;
  let maxY = -1;
  let pixelCount = 0;
  for (let y = 0; y < height; y += 1) {
    if (!keptRow[y]) continue;
    for (let x = 0; x < width; x += 1) {
      if (!glyphColumn[x] || !drawn[y]![x]) continue;
      pixelCount += 1;
      if (x < minX) minX = x;
      if (y < minY) minY = y;
      if (x > maxX) maxX = x;
      if (y > maxY) maxY = y;
    }
  }
  if (pixelCount === 0) {
    return {
      ok: false,
      reason:
        "no drawn pixels survive in the icon column: the reference draws the row's state treatment (selection fill) across the whole band, so the glyph cannot be separated from it",
    };
  }
  const bounds: [number, number, number, number] = [minX, minY, maxX - minX + 1, maxY - minY + 1];
  if (minX === 0 || minY === 0 || maxX === width - 1 || maxY === height - 1) {
    return {
      ok: false,
      reason:
        `the drawn extent [${bounds.join(",")}] reaches an edge of the ${width}x${height}px icon column band, so it is not an isolated glyph ` +
        "(the reference's cursor outline or an adjoining strip crosses the column here)",
    };
  }
  return { ok: true, bounds, pixelCount, ruleRows };
}

/** Per-channel absolute difference between two RGB triples. */
export function channelDelta(
  a: readonly [number, number, number],
  b: readonly [number, number, number],
): [number, number, number] {
  return [Math.abs(a[0] - b[0]), Math.abs(a[1] - b[1]), Math.abs(a[2] - b[2])];
}

/**
 * Compose the render crop and the reference crop side by side (render left,
 * reference right) with a magenta divider, so the review reads both at 1:1
 * with no stretching. Boxes of unequal height are top-aligned; the shortfall
 * is padded neutral grey and says so — padding is not content.
 */
export function sideBySide(render: RgbaImage, reference: RgbaImage): RgbaImage {
  const dividerWidth = 4;
  const width = render.width + dividerWidth + reference.width;
  const height = Math.max(render.height, reference.height);
  const data = new Uint8Array(width * height * 4);
  for (let i = 0; i < data.length; i += 4) data.set([128, 128, 128, 255], i);
  const blit = (image: RgbaImage, offsetX: number) => {
    for (let y = 0; y < image.height; y += 1) {
      const source = y * image.width * 4;
      const target = (y * width + offsetX) * 4;
      data.set(image.data.subarray(source, source + image.width * 4), target);
    }
  };
  blit(render, 0);
  for (let y = 0; y < height; y += 1) {
    for (let x = 0; x < dividerWidth; x += 1) {
      data.set([255, 0, 255, 255], (y * width + render.width + x) * 4);
    }
  }
  blit(reference, render.width + dividerWidth);
  return { width, height, data };
}

/**
 * Read the `{ … }` declarations of the first rule whose selector text starts
 * at `selector` — the same extraction `refreshTokens.test.ts` performs, so the
 * spec asserts the live webview against the values `tokens.css` actually
 * declares rather than a transcribed copy. Throws when the selector is absent.
 */
export function cssDeclarations(cssText: string, selector: string): Record<string, string> {
  const start = cssText.indexOf(selector);
  if (start < 0) {
    throw new Error(`no rule for selector ${JSON.stringify(selector)}`);
  }
  const open = cssText.indexOf("{", start);
  let depth = 1;
  let i = open + 1;
  for (; i < cssText.length && depth > 0; i += 1) {
    if (cssText[i] === "{") depth += 1;
    else if (cssText[i] === "}") depth -= 1;
  }
  if (depth !== 0) {
    throw new Error(`unbalanced braces after selector ${JSON.stringify(selector)}`);
  }
  const out: Record<string, string> = {};
  const re = /(--[a-z0-9-]+|color-scheme):\s*([^;]+);/gi;
  let m: RegExpExecArray | null;
  const body = cssText.slice(open + 1, i - 1);
  while ((m = re.exec(body))) {
    const key = m[1]!.startsWith("--") ? m[1]!.slice(2) : m[1]!;
    out[key] = m[2]!.trim();
  }
  return out;
}

/**
 * The six contrast corrections approved for this change: three on September 6
 * 2026 and three further minimal corrections signed off September 7, all
 * recorded in VISUAL-CONTRACT.md. A `corrected` region verdict is allowed ONLY
 * for one of these.
 */
export const DISCLOSED_CORRECTIONS = [
  "daylight:accent",
  "daylight:cursor-outline",
  "daylight:accent-edge",
  "daylight:danger",
  "night:danger",
  "night:action",
] as const;

export type DisclosedCorrection = (typeof DISCLOSED_CORRECTIONS)[number];

/**
 * Enumerated corrections that are NOT contrast readings, and so cannot be
 * measured as a colour the way `DISCLOSED_CORRECTIONS` are — the loops that
 * walk that list expect a per-channel sample for every id in it.
 *
 * These are recorded in VISUAL-CONTRACT.md alongside the contrast ones and
 * carry the same weight: a shipped value that departs from the reference for
 * one of these reasons is corrected, not drift. `verdictForRegion` still
 * accepts only a `DisclosedCorrection`, so a REGION verdict cannot reach for
 * one of these — they are for the hand-written measurement records (type
 * scale, geometry) whose departure is a recorded decision rather than a
 * comparison result.
 */
export const DISCLOSED_CONTRACT_CORRECTIONS = [
  /** 2026-09-08: `--text-chrome` 16px → 14px across tabs, column headers,
   *  shortcut bar, activity strip and toolbar, at the user's request after
   *  comparing the shipped product with the reference. The shortcut bar's
   *  band came down with the type in the same decision, 45px → 36px. */
  "chrome:type-step",
  /** 2026-09-08, the same day's second review: the type hierarchy was
   *  inverted (the listing was the smallest text in the app). Resolved
   *  downward — pane footer, listing column header and toolbar labels to the
   *  listing's own 13px, and four bands came down with the type: tab strip
   *  36px → 32px, idle activity strip 33px → 25px, pane footer 36px → 26px,
   *  toolbar 58px → 32px. (The activity strip was recorded as 26px when the
   *  decision was taken and corrected to 25px after measurement — the idle
   *  Undo box is 24px and the row carries a 1px top border, so 26 was never
   *  reachable. The toolbar band was approved separately on the same day and
   *  belongs to the same correction.)
   *  VISUAL-CONTRACT.md, "User type-hierarchy correction". */
  "chrome:type-hierarchy",
  /** VISUAL-CONTRACT.md enumerated correction 5: global Undo stays in the
   *  activity strip although the reference crop does not draw it. A required
   *  omitted control, not new decoration. */
  "activity:undo-retained",
  /** workspace-shell-redesign design.md decision 6: the caret-down after
   *  Locations / Favorites / Quick view / Find files is drawn by the
   *  approved reference and is kept, even though only Locations and Favorites
   *  open anything menu-like. Removing it would change both the glyph and the
   *  button's measured width, failing the toolbar region comparison. F2 splits
   *  Favorites into adjacent picker/menu controls with the same resting glyph
   *  geometry; independent interaction states are intentional. */
  "toolbar:chevron",
] as const;

export type DisclosedContractCorrection = (typeof DISCLOSED_CONTRACT_CORRECTIONS)[number];

export type RegionVerdict =
  | { kind: "match"; reason: string }
  | {
      kind: "corrected";
      correction: DisclosedCorrection | DisclosedContractCorrection;
      reason: string;
    }
  | { kind: "deferred"; change: string; reason: string }
  | { kind: "supplemental"; reason: string }
  | { kind: "limit"; reason: string }
  | { kind: "fail"; reason: string };

export interface Deferral {
  change: string;
  gap: string;
  /** The later change rebuilds this control's whole surface. Requires
   *  `scope`. */
  ownsSurface?: boolean;
  /** Citation into the owning change proving it claims this control, e.g.
   *  `workspace-pane-redesign/design.md:13`. Required with `ownsSurface`. */
  scope?: string;
}

export interface VerdictInput {
  /** Per-channel |live surface median - reference surface median|, or null
   *  when the region has no live DOM counterpart to measure. */
  surfaceDelta: [number, number, number] | null;
  /** Accept bound per channel (the manifest's 3/255 verdict rule). */
  tolerance: number;
  /** Row pitch reading; only rows-block regions carry one. */
  pitch: { live: number; expected: number } | null;
  /** Composition owned by a later change, with the measured gap. When
   *  `ownsSurface` is true the later change rebuilds this control's entire
   *  surface (e.g. the settings dialog's tiles/controls), so a surface
   *  mismatch is recorded inside the gap instead of failing; without it a
   *  wrong foundation colour fails even on a deferred region.
   *
   *  `ownsSurface` is the one escape hatch in this file, so it is not an
   *  unchecked boolean: it must carry `scope`, a citation into the owning
   *  change's own artifacts showing that change claims this control. A
   *  reviewer can then check the claim instead of taking the flag's word. */
  deferral: Deferral | null;
  /** Set when the region's compared value is one of the six corrections. */
  correction: DisclosedCorrection | null;
  /** Optional measured detail appended to a `corrected` verdict's reason
   *  (e.g. the reference measurement the shipped value departs from). */
  correctionDetail?: string;
  /** Set when no reference exists for this capture (e.g. Night Appearance). */
  supplemental: string | null;
}

/**
 * Per-region verdict, per the change's rules: `match` requires the surface
 * within tolerance on every channel AND an exact row pitch; `corrected` is
 * only one of the six disclosed contrast corrections; a composition gap
 * owned by a later change is `deferred` — but a deferral never launders a
 * foundation property that is measurably wrong (that is a `fail`).
 *
 * `corrected` is checked AFTER the surface and pitch gates, not before them.
 * A correction explains why a colour departs from the reference measurement;
 * it is not a licence to skip measuring. A corrected region still has to hold
 * the value `tokens.css` declares, or it fails like any other.
 */
export function verdictForRegion(input: VerdictInput): RegionVerdict {
  if (input.correction !== null && !DISCLOSED_CORRECTIONS.includes(input.correction)) {
    throw new Error(`correction ${input.correction} is not one of the six disclosed corrections`);
  }
  if (input.deferral?.ownsSurface && !input.deferral.scope) {
    throw new Error(
      `deferral to ${input.deferral.change} sets ownsSurface without a scope citation; the escape hatch must be checkable`,
    );
  }
  if (input.supplemental !== null) {
    return { kind: "supplemental", reason: input.supplemental };
  }
  if (input.surfaceDelta === null) {
    if (input.deferral !== null) {
      return {
        kind: "deferred",
        change: input.deferral.change,
        reason:
          `no live counterpart to measure; ${input.deferral.gap}` +
          (input.deferral.scope ? ` (${input.deferral.scope})` : ""),
      };
    }
    return { kind: "fail", reason: "no live surface reading and no owning change recorded" };
  }
  const maxDelta = Math.max(...input.surfaceDelta);
  if (maxDelta > input.tolerance) {
    if (input.deferral?.ownsSurface) {
      return {
        kind: "deferred",
        change: input.deferral.change,
        reason: `surface Δ [${input.surfaceDelta.join(",")}] recorded; the control's surface is rebuilt by ${input.deferral.change} (${input.deferral.scope}): ${input.deferral.gap}`,
      };
    }
    return {
      kind: "fail",
      reason: `surface delta [${input.surfaceDelta.join(",")}] exceeds ${input.tolerance}/255 per channel`,
    };
  }
  if (input.pitch !== null && input.pitch.live !== input.pitch.expected) {
    return {
      kind: "fail",
      reason: `row pitch ${input.pitch.live}px is not the approved ${input.pitch.expected}px`,
    };
  }
  if (input.correction !== null) {
    return {
      kind: "corrected",
      correction: input.correction,
      reason:
        `disclosed contrast correction ${input.correction}; shipped value held within ${maxDelta}/255 of what tokens.css declares` +
        (input.correctionDetail ? `; ${input.correctionDetail}` : ""),
    };
  }
  if (input.deferral !== null) {
    return {
      kind: "deferred",
      change: input.deferral.change,
      reason:
        `foundation properties hold (surface Δ ≤ ${maxDelta}); composition gap: ${input.deferral.gap}` +
        (input.deferral.scope ? ` (${input.deferral.scope})` : ""),
    };
  }
  return {
    kind: "match",
    reason: `surface within ${maxDelta}/255 per channel${input.pitch ? `; row pitch exactly ${input.pitch.expected}px` : ""}`,
  };
}
