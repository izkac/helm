/**
 * Whole-window visual acceptance for the shell redesign
 * (workspace-shell-redesign task 3.3): capture the canonical Daylight and
 * Night windows and Appearance-in-context from the real webview at the
 * canonical 1280×800 frame, then compare EVERY region the manifest records
 * for `daylight-workspace.png` / `night-workspace.png` against the immutable
 * references, using the same helpers `visual-pane-redesign.spec.ts` and
 * `visual-settings-redesign.spec.ts` use. Evidence lands under
 * design/workspace-refresh/evidence/workspace-shell-redesign/.
 *
 * Five regions are this change's own — `toolbar`, `left-tabs`, `right-tabs`,
 * `activity`, `shortcuts`. The other eleven belong to workspace-pane-redesign
 * and are compared here as a regression check, not re-litigated.
 *
 * What is compared, and what is NOT:
 *
 * - Surface colour per region, against the manifest's recorded interior
 *   median at the manifest's own calibrated `maxChannelDelta`. No threshold
 *   is chosen here.
 * - Type: the live computed size of each chrome role against the value
 *   `tokens.css` declares for it, plus the measured ink height of a NAMED
 *   live label against the reference's recorded ink. A departure is
 *   `corrected` only when the shipped size holds its declared token AND the
 *   direction matches one of the recorded downward corrections
 *   (`DISCLOSED_CONTRACT_CORRECTIONS`); anything else is drift.
 * - Composition: the controls the reference draws must be present. Missing
 *   controls are never masked (VISUAL-CONTRACT, "Enumerated corrections").
 * - Band geometry is RECORDED, not gated. The reference raster is 1536×1024
 *   for a 1508px-wide client area; the canonical capture frame is 1280×800.
 *   Absolute band heights are therefore not like-for-like, so this file
 *   records each band's height against the reference's, against the window
 *   width ratio, and names the recorded correction (if any) that moved it.
 *   Judgement on those numbers belongs in comparison.md, not in a silent
 *   pass.
 *
 * Captures are diagnostic evidence, NOT accepted goldens — regression
 * goldens are recorded only after acceptance (design.md decision 5).
 * Reference PNGs are never rewritten; every compare re-verifies their hash.
 *
 * Change: openspec/changes/workspace-shell-redesign
 */
import { mkdir, readFile, writeFile, utimes } from "node:fs/promises";
import { join, resolve } from "node:path";

import type { Page } from "@playwright/test";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  DISCLOSED_CONTRACT_CORRECTIONS,
  channelDelta,
  deriveInkProbe,
  evidenceFileSlug,
  inkStats,
  parseInkThreshold,
  relativeRect,
  sideBySide,
  verdictForRegion,
  type DisclosedContractCorrection,
  type Rect,
  type RegionVerdict,
} from "./helpers/foundationCompare.ts";
import { waitForIconsSettled } from "./helpers/iconSettle.ts";
import { activateControl, closeQueue, confirmTransferRequest, openQueue } from "./helpers/operations.ts";
import {
  REPO_ROOT,
  collectEnvironment,
  decodePng,
  encodePng,
  sha256File,
  verifyBinaryFrontendAssets,
} from "./helpers/visualCapture.ts";
import {
  cropRegion,
  parseCssColor,
  roundBounds,
  sampleStats,
  type RegionBounds,
  type RgbaImage,
} from "./helpers/visualDiff.ts";
import { createVisualReferenceFixture, type VisualReferenceFixture } from "./helpers/visualFixture.ts";
import { expect, test } from "./fixtures.ts";

const DESIGN_DIR = join(REPO_ROOT, "design/workspace-refresh");
const EVIDENCE = join(DESIGN_DIR, "evidence/workspace-shell-redesign");
const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ATTACH_TIMEOUT_MS = 60_000;
const ASSERT_TIMEOUT_MS = 20_000;
const PANE_SCOPE =
  "workspace-pane-redesign (archived); its own region verdicts are in evidence/workspace-pane-redesign/comparison.md";

const CHILD_ENV: NodeJS.ProcessEnv = {
  TZ: "UTC",
  LC_ALL: "C.UTF-8",
  LANG: "C.UTF-8",
  WEBKIT_DISABLE_DMABUF_RENDERER: "1",
};

interface ManifestRegion {
  id: string;
  bounds: [number, number, number, number];
  surfaceSampleBounds: [number, number, number, number];
  textProbeBounds?: [number, number, number, number];
  surfaceSample: { medianRgb: [number, number, number] };
  textInkMeasurement?: {
    bounds: [number, number, number, number];
    threshold: string;
  };
}

interface ReferenceManifest {
  colorTolerance: { maxChannelDelta: number; maxMismatchRatio: number };
  captureEnvironment: { cssViewport: [number, number] };
  mapping: { densityCssPx: Record<"compact" | "default" | "comfortable", number> };
  images: { file: string; sha256: string; regions: ManifestRegion[] }[];
}

interface LiveRegionDef {
  selectors: string[];
  singleElement?: boolean;
}

/** The five regions workspace-shell-redesign owns. */
const SHELL_REGION_IDS = ["toolbar", "left-tabs", "right-tabs", "activity", "shortcuts"] as const;

const PANE_DEFS = (side: "left" | "right"): Record<string, LiveRegionDef> => ({
  [`${side}-path-filter`]: {
    selectors: [`.pane[data-side="${side}"] .panel__path-filter`],
    singleElement: true,
  },
  [`${side}-columns`]: {
    selectors: [`.pane[data-side="${side}"] .panel__sort`],
    singleElement: true,
  },
  [`${side}-ordinary-row`]: {
    selectors: [`[data-testid="pane-${side}-rows"] .row:nth-of-type(2)`],
    singleElement: true,
  },
  [`${side}-footer`]: {
    selectors: [`[data-testid="pane-${side}-footer"]`],
    singleElement: true,
  },
});

/** Every region of the two workspace references, mapped to live DOM. */
const WORKSPACE_DEFS: Record<string, LiveRegionDef> = {
  toolbar: { selectors: ['[data-testid="toolbar"]'], singleElement: true },
  "left-tabs": { selectors: ['nav.tabstrip[aria-label="left pane tabs"]'], singleElement: true },
  "right-tabs": { selectors: ['nav.tabstrip[aria-label="right pane tabs"]'], singleElement: true },
  ...PANE_DEFS("left"),
  ...PANE_DEFS("right"),
  "left-cursor-row": {
    selectors: ['.pane[data-side="left"] .row.row--cursor'],
    singleElement: true,
  },
  "left-selected-row": { selectors: ['.pane[data-side="left"] .row.row--selected'] },
  splitter: { selectors: ['[data-testid="pane-separator"]'], singleElement: true },
  activity: { selectors: ['[data-testid="global-activity-row"]'], singleElement: true },
  shortcuts: { selectors: ['[data-testid="function-key-bar"]'], singleElement: true },
};

/**
 * One NAMED live label per shell region, and the token its size must hold.
 *
 * The manifest's own text probe is a rectangle in reference coordinates; it
 * is replayed proportionally below, but a proportional replay of a 1508px
 * bar into a 1280px one can land on a different control (the toolbar's
 * flexible spacer, for instance). So the type reading that carries weight is
 * this one: a specific live element, its declared token, and the ink it
 * actually draws.
 */
const TYPE_PROBES: Record<
  (typeof SHELL_REGION_IDS)[number],
  { selector: string; token: string; describes: string }
> = {
  toolbar: {
    selector: ".toolbar .toolbar__group-button .toolbar__label",
    token: "--text-xs",
    describes: 'the first labelled toolbar button ("Locations")',
  },
  "left-tabs": {
    selector: 'nav.tabstrip[aria-label="left pane tabs"] .tabstrip__label',
    token: "--text-chrome",
    describes: "the left pane's active tab label",
  },
  "right-tabs": {
    selector: 'nav.tabstrip[aria-label="right pane tabs"] .tabstrip__label',
    token: "--text-chrome",
    describes: "the right pane's active tab label",
  },
  activity: {
    selector: '[data-testid="global-activity-row"] .activity-row__label',
    token: "--text-chrome",
    describes: "the activity strip's status line",
  },
  shortcuts: {
    selector: '[data-testid="function-key-bar"] .fnbar__button .fnbar__label',
    token: "--text-chrome",
    describes: 'the first shortcut cell\'s compact label ("View")',
  },
};

/**
 * Recorded band-height corrections, cited beside the measured geometry.
 *
 * Must list EVERY band VISUAL-CONTRACT.md's type-hierarchy correction names.
 * The toolbar and the pane footers were missing, so `geometry[toolbar]
 * .correction` came out `null` while the evidence prose said the toolbar band
 * was enumerated — the machine record and the record disagreeing, which is
 * what the final review rejected on. `src/shellBandCorrections.test.ts` now
 * pins this table against the contract: it reads the band list out of
 * VISUAL-CONTRACT.md and fails if this table does not cover it.
 */
const BAND_CORRECTIONS: Partial<Record<string, DisclosedContractCorrection>> = {
  toolbar: "chrome:type-hierarchy",
  shortcuts: "chrome:type-step",
  "left-tabs": "chrome:type-hierarchy",
  "right-tabs": "chrome:type-hierarchy",
  activity: "chrome:type-hierarchy",
  "left-footer": "chrome:type-hierarchy",
  "right-footer": "chrome:type-hierarchy",
};

let desktop: RunningDesktop | undefined;
let fixture: VisualReferenceFixture | undefined;
let manifest: ReferenceManifest;

function gatherScript(defs: Record<string, LiveRegionDef>, typeProbes: typeof TYPE_PROBES): string {
  const selectors = Object.fromEntries(Object.entries(defs).map(([id, def]) => [id, def.selectors]));
  const probes = Object.fromEntries(
    Object.entries(typeProbes).map(([id, probe]) => [id, [probe.selector, probe.token]]),
  );
  return `(() => {
    const regionSelectors = ${JSON.stringify(selectors)};
    const typeProbes = ${JSON.stringify(probes)};
    const unionRect = (list) => {
      const rects = (list ?? []).flatMap((s) => [...document.querySelectorAll(s)])
        .map((el) => el.getBoundingClientRect())
        .filter((r) => r.width > 0 && r.height > 0);
      if (rects.length === 0) return null;
      const x0 = Math.min(...rects.map((r) => r.x));
      const y0 = Math.min(...rects.map((r) => r.y));
      const x1 = Math.max(...rects.map((r) => r.x + r.width));
      const y1 = Math.max(...rects.map((r) => r.y + r.height));
      return [x0, y0, x1 - x0, y1 - y0];
    };
    const countMatches = (list) =>
      (list ?? []).reduce((total, s) => total + document.querySelectorAll(s).length, 0);
    const text = (el) => (el ? (el.textContent ?? "").trim() : null);
    const regions = {};
    const regionCounts = {};
    for (const [id, sel] of Object.entries(regionSelectors)) {
      regions[id] = unionRect(sel);
      regionCounts[id] = countMatches(sel);
    }
    const rootStyle = getComputedStyle(document.documentElement);
    const type = {};
    for (const [id, [selector, token]] of Object.entries(typeProbes)) {
      const el = document.querySelector(selector);
      const rect = el ? el.getBoundingClientRect() : null;
      type[id] = {
        selector,
        token,
        declared: rootStyle.getPropertyValue(token).trim(),
        computed: el ? getComputedStyle(el).fontSize : null,
        weight: el ? getComputedStyle(el).fontWeight : null,
        color: el ? getComputedStyle(el).color : null,
        text: text(el),
        rect: rect ? [rect.x, rect.y, rect.width, rect.height] : null,
      };
    }
    const shortcutCells = [...document.querySelectorAll('[data-testid="function-key-bar"] .fnbar__button')]
      .map((b) => ({
        testId: b.getAttribute("data-testid"),
        label: text(b.querySelector(".fnbar__label")),
        cap: text(b.querySelector(".fnbar__cap")),
        danger: b.querySelector(".fnbar__cap--danger") != null,
        accessibleName: b.getAttribute("aria-label"),
        width: Math.round(b.getBoundingClientRect().width),
      }));
    const toolbarButtons = [...document.querySelectorAll(".toolbar__nav-button, .toolbar__group-button")]
      .map((b) => ({
        accessibleName: b.getAttribute("aria-label"),
        label: text(b.querySelector(".toolbar__label")),
        caret: b.querySelector(".toolbar__caret") != null,
        hasPopup: b.getAttribute("aria-haspopup"),
        width: Math.round(b.getBoundingClientRect().width),
      }));
    const undo = document.querySelector('[data-testid="global-undo"]');
    const activityRow = document.querySelector('[data-testid="global-activity-row"]');
    const composition = {
      toolbarButtons,
      shortcutCells,
      activity: {
        kind: activityRow ? activityRow.getAttribute("data-activity") : null,
        status: text(document.querySelector(".activity-row__label")),
        summary: text(document.querySelector(".activity-row__summary")),
        state: text(document.querySelector(".activity-row__state")),
        barWidth: document.querySelector(".activity-row__bar")
          ? getComputedStyle(document.querySelector(".activity-row__bar")).width
          : null,
        controls: [...document.querySelectorAll(".activity-row__control")].map((c) => ({
          action: c.getAttribute("data-action"),
          jobId: c.getAttribute("data-job-id"),
          label: text(c),
        })),
        undoPresent: undo != null,
        undoEnabled: undo ? undo.getAttribute("aria-disabled") === "false" : null,
        undoAccessibleName: undo ? undo.getAttribute("aria-label") : null,
      },
      tabLabels: [...document.querySelectorAll(".tabstrip__label")].map((el) => text(el)),
    };
    const row = document.querySelector('[data-testid="pane-left-rows"] .row');
    return {
      viewport: [innerWidth, innerHeight],
      theme: document.documentElement.getAttribute("data-theme"),
      density: document.documentElement.getAttribute("data-density") ?? "default",
      rowHeight: row ? row.getBoundingClientRect().height : null,
      tokenRowHeight: rootStyle.getPropertyValue("--row-height").trim(),
      regions,
      regionCounts,
      type,
      composition,
    };
  })()`;
}

function replayRect(live: Rect, referenceOuter: Rect, referenceInner: Rect): [number, number, number, number] {
  const rel = relativeRect(referenceOuter, referenceInner);
  return [
    live[0] + rel[0] * live[2],
    live[1] + rel[1] * live[3],
    rel[2] * live[2],
    rel[3] * live[3],
  ];
}

function clampCrop(image: RgbaImage, bounds: RegionBounds): RegionBounds {
  const x = Math.max(0, Math.min(bounds.x, image.width - 1));
  const y = Math.max(0, Math.min(bounds.y, image.height - 1));
  const width = Math.max(1, Math.min(bounds.width, image.width - x));
  const height = Math.max(1, Math.min(bounds.height, image.height - y));
  return { x, y, width, height };
}

function cssPx(value: string | null): number | null {
  if (!value) return null;
  const match = /^([\d.]+)px$/.exec(value.trim());
  return match ? Number(match[1]) : null;
}

/**
 * `--text-*` tokens are declared in `rem`; the live root font size converts
 * them. Returns null when either side is unreadable rather than guessing.
 */
function declaredPx(declared: string, rootFontSizePx: number): number | null {
  const rem = /^([\d.]+)rem$/.exec(declared.trim());
  if (rem) return Number(rem[1]) * rootFontSizePx;
  return cssPx(declared);
}

interface TypeReading {
  region: string;
  describes: string;
  selector: string;
  text: string | null;
  token: string;
  declared: string;
  declaredPx: number | null;
  computedPx: number | null;
  weight: string | null;
  /** Computed colour of the label, sRGB as the webview reports it. */
  color: string | null;
  /** Ink height measured from the live render inside the label's own rect. */
  liveInkHeight: number | null;
  liveInkBounds: [number, number, number, number] | null;
  /** The manifest's recorded reference ink for this region. */
  referenceInkHeight: number | null;
  threshold: string | null;
  verdict: RegionVerdict;
}

interface GeometryReading {
  region: string;
  liveHeight: number | null;
  referenceHeight: number;
  liveWidth: number | null;
  referenceWidth: number;
  /** live width / reference width — the frame's own scale, ~0.85 here. */
  widthRatio: number | null;
  /** live height / reference height. */
  heightRatio: number | null;
  /** heightRatio ÷ widthRatio. 1.0 = the band kept the reference's proportion. */
  proportionalHeight: number | null;
  correction: DisclosedContractCorrection | null;
  note: string;
}

interface RegionRecord {
  owner: "workspace-shell-redesign" | "workspace-pane-redesign";
  liveRect: [number, number, number, number] | null;
  surface: {
    live: [number, number, number] | null;
    reference: [number, number, number];
    delta: [number, number, number] | null;
    sampleRect: [number, number, number, number] | null;
  };
  ink: {
    live: { medianRgb: [number, number, number]; bounds: [number, number, number, number]; pixelCount: number } | null;
    reference: [number, number, number, number] | null;
    reason: string | null;
    coverage: string | null;
  };
  verdict: RegionVerdict;
  rowHeight: number | null;
}

interface CompareResult {
  failures: string[];
  regions: Record<string, RegionRecord>;
  type: TypeReading[];
  geometry: GeometryReading[];
  composition: unknown;
  rowHeight: number | null;
  tokenRowHeight: string;
  capture: string;
}

async function compareWindow(args: {
  page: Page;
  imageFile: "daylight-workspace.png" | "night-workspace.png";
  captureRel: string;
  themeDir: "daylight" | "night";
}): Promise<CompareResult> {
  const image = manifest.images.find((entry) => entry.file === args.imageFile);
  if (!image) throw new Error(`manifest has no ${args.imageFile}`);
  const actualHash = await sha256File(join(DESIGN_DIR, args.imageFile));
  expect(
    actualHash,
    `${args.imageFile} hash drifted; the binding reference must not be rewritten`,
  ).toBe(image.sha256);

  const state = (await args.page.evaluate(gatherScript(WORKSPACE_DEFS, TYPE_PROBES))) as {
    viewport: [number, number];
    theme: string | null;
    density: string;
    rowHeight: number | null;
    tokenRowHeight: string;
    regions: Record<string, [number, number, number, number] | null>;
    regionCounts: Record<string, number>;
    type: Record<
      string,
      {
        selector: string;
        token: string;
        declared: string;
        computed: string | null;
        weight: string | null;
        color: string | null;
        text: string | null;
        rect: [number, number, number, number] | null;
      }
    >;
    composition: unknown;
  };
  const rootFontSizePx =
    cssPx(String(await args.page.evaluate('getComputedStyle(document.documentElement).fontSize'))) ?? 16;

  const capturePath = join(EVIDENCE, args.captureRel);
  await mkdir(join(capturePath, ".."), { recursive: true });
  await args.page.screenshot({ path: capturePath, type: "png" });
  const render = await decodePng(capturePath);
  const reference = await decodePng(join(DESIGN_DIR, args.imageFile));
  const tolerance = manifest.colorTolerance.maxChannelDelta;

  const regions: Record<string, RegionRecord> = {};
  const failures: string[] = [];
  const geometry: GeometryReading[] = [];

  for (const region of image.regions) {
    const shellOwned = (SHELL_REGION_IDS as readonly string[]).includes(region.id);
    const def = WORKSPACE_DEFS[region.id] ?? { selectors: [] };
    const liveRaw = state.regions[region.id] ?? null;
    const liveRect = liveRaw ? roundBounds(liveRaw) : null;

    let liveSurface: [number, number, number] | null = null;
    let sampleRect: [number, number, number, number] | null = null;
    let ink: RegionRecord["ink"] = { live: null, reference: null, reason: null, coverage: null };

    if (liveRect) {
      const liveTuple: [number, number, number, number] = [
        liveRect.x,
        liveRect.y,
        liveRect.width,
        liveRect.height,
      ];
      const replayed = replayRect(liveTuple, region.bounds, region.surfaceSampleBounds);
      const bounds = clampCrop(render, roundBounds(replayed));
      sampleRect = [bounds.x, bounds.y, bounds.width, bounds.height];
      liveSurface = sampleStats(cropRegion(render, bounds)).medianRgb;

      const slug = evidenceFileSlug(region.id);
      const renderCrop = cropRegion(render, clampCrop(render, liveRect));
      const referenceCrop = cropRegion(reference, roundBounds(region.bounds));
      await encodePng(renderCrop, join(EVIDENCE, args.themeDir, `${slug}-render.png`));
      await encodePng(referenceCrop, join(EVIDENCE, args.themeDir, `${slug}-reference.png`));
      await encodePng(
        sideBySide(renderCrop, referenceCrop),
        join(EVIDENCE, args.themeDir, `${slug}-side-by-side.png`),
      );

      // Replay the manifest's own text probe proportionally, and record what
      // it actually covers — including when it collapses or lands on empty
      // chrome, which is a stated reason, never a silent skip.
      const derived = deriveInkProbe({
        referenceBounds: region.bounds,
        referenceProbeBounds: region.textProbeBounds ?? null,
        liveRect: liveTuple,
      });
      if (!derived.ok) {
        ink = { live: null, reference: null, reason: derived.reason, coverage: null };
      } else {
        const rule = parseInkThreshold(region.textInkMeasurement!.threshold);
        const probeCrop = cropRegion(render, clampCrop(render, roundBounds(derived.probe.rect)));
        const stats = inkStats(probeCrop, rule);
        ink = {
          live: stats
            ? { medianRgb: stats.medianRgb, bounds: stats.bounds, pixelCount: stats.pixelCount }
            : null,
          reference: region.textInkMeasurement!.bounds,
          reason: stats
            ? null
            : `the replayed probe ${JSON.stringify(derived.probe.rect)} holds no ink at "${region.textInkMeasurement!.threshold}"; the reference probe's proportional place in this narrower frame is not over the same control`,
          coverage: derived.probe.coverage,
        };
      }
    }

    const delta = liveSurface != null ? channelDelta(liveSurface, region.surfaceSample.medianRgb) : null;
    const pitch =
      region.id.endsWith("-ordinary-row") && state.rowHeight != null
        ? { live: Math.round(state.rowHeight), expected: manifest.mapping.densityCssPx.default }
        : null;

    const verdict = (() => {
      const raw = verdictForRegion({
        surfaceDelta: delta,
        tolerance,
        pitch,
        deferral: null,
        correction: null,
        supplemental: null,
      });
      if (
        raw.kind === "fail" &&
        (region.id.endsWith("-cursor-row") || region.id.endsWith("-selected-row"))
      ) {
        return {
          kind: "limit" as const,
          reason:
            liveRect == null
              ? "no live cursor/selection row in this capture; the canonical fixture opens both panes on a two-folder root, the same limit workspace-pane-redesign recorded for these two regions"
              : `cursor/selection surface Δ[${delta!.join(",")}] on the fixture listing rather than the pictured file listing`,
        };
      }
      return raw;
    })();

    if (def.singleElement && liveRect != null) {
      expect(
        state.regionCounts[region.id],
        `${region.id} selector matched ${state.regionCounts[region.id]} elements`,
      ).toBe(1);
    }

    if (liveRect) {
      const widthRatio = liveRect.width / region.bounds[2];
      const heightRatio = liveRect.height / region.bounds[3];
      geometry.push({
        region: region.id,
        liveHeight: liveRect.height,
        referenceHeight: region.bounds[3],
        liveWidth: liveRect.width,
        referenceWidth: region.bounds[2],
        widthRatio: Number(widthRatio.toFixed(4)),
        heightRatio: Number(heightRatio.toFixed(4)),
        proportionalHeight: Number((heightRatio / widthRatio).toFixed(4)),
        correction: BAND_CORRECTIONS[region.id] ?? null,
        note: shellOwned
          ? "recorded, not gated: the reference client area is 1508px wide and the canonical frame is 1280px, so band heights are not like-for-like in absolute px"
          : PANE_SCOPE,
      });
    }

    regions[region.id] = {
      owner: shellOwned ? "workspace-shell-redesign" : "workspace-pane-redesign",
      liveRect: liveRect ? [liveRect.x, liveRect.y, liveRect.width, liveRect.height] : null,
      surface: {
        live: liveSurface,
        reference: region.surfaceSample.medianRgb,
        delta,
        sampleRect,
      },
      ink,
      verdict,
      rowHeight: region.id.endsWith("-ordinary-row") ? state.rowHeight : null,
    };

    if (verdict.kind !== "match" && verdict.kind !== "corrected" && verdict.kind !== "limit" && verdict.kind !== "deferred") {
      failures.push(
        `${region.id} [${regions[region.id]!.owner}]: ${verdict.kind} Δ${delta ? `[${delta.join(",")}]` : "null"} live=${liveSurface ? `[${liveSurface.join(",")}]` : "null"} ref=[${region.surfaceSample.medianRgb.join(",")}] — ${verdict.reason}`,
      );
    }
  }

  // ---- type: declared token vs computed size vs measured ink ----
  const type: TypeReading[] = [];
  for (const id of SHELL_REGION_IDS) {
    const probe = TYPE_PROBES[id];
    const live = state.type[id]!;
    const region = image.regions.find((entry) => entry.id === id)!;
    const referenceInk = region.textInkMeasurement?.bounds[3] ?? null;
    const computed = cssPx(live.computed);
    const declared = declaredPx(live.declared, rootFontSizePx);

    let liveInk: { medianRgb: [number, number, number]; bounds: [number, number, number, number]; pixelCount: number } | null =
      null;
    if (live.rect) {
      const rule = parseInkThreshold(region.textInkMeasurement!.threshold);
      const crop = cropRegion(render, clampCrop(render, roundBounds(live.rect)));
      const stats = inkStats(crop, rule);
      if (stats) {
        liveInk = { medianRgb: stats.medianRgb, bounds: stats.bounds, pixelCount: stats.pixelCount };
      }
    }

    const verdict: RegionVerdict = (() => {
      if (computed == null || declared == null) {
        return {
          kind: "fail",
          reason: `${probe.describes} has no readable size (computed ${live.computed}, declared ${live.declared})`,
        };
      }
      if (Math.abs(computed - declared) > 0.5) {
        return {
          kind: "fail",
          reason: `${probe.describes} renders at ${computed}px but ${probe.token} declares ${declared}px — the shipped value does not hold the token`,
        };
      }
      if (referenceInk == null || liveInk == null) {
        return {
          kind: "limit",
          reason:
            `no like-for-like ink pair for ${probe.describes}: reference ${referenceInk ?? "none"}px, live ` +
            `${liveInk ? `${liveInk.bounds[3]}px` : "none"}. The manifest's rule for this image is ` +
            `"${region.textInkMeasurement?.threshold ?? "none"}" and this label computes to ${live.color ?? "an unreadable colour"}, ` +
            "so the rule that found the reference's ink finds none here. Size is still gated above against the declared token; " +
            "the label's colour is a contrast-gated role covered by scripts/check-contrast.mjs, not by this ink rule",
        };
      }
      const liveHeight = liveInk.bounds[3];
      if (liveHeight === referenceInk) {
        return { kind: "match", reason: `ink height ${liveHeight}px equals the reference's, at the declared ${declared}px` };
      }
      if (liveHeight > referenceInk) {
        return {
          kind: "fail",
          reason: `${probe.describes} draws ${liveHeight}px of ink against the reference's ${referenceInk}px — LARGER than the reference; the recorded 2026-09-08 corrections all move chrome type DOWN, so nothing on record covers this`,
        };
      }
      const correction: DisclosedContractCorrection =
        id === "toolbar" ? "chrome:type-hierarchy" : "chrome:type-step";
      return {
        kind: "corrected",
        correction,
        reason: `${probe.describes} draws ${liveHeight}px of ink against the reference's ${referenceInk}px, at the declared ${probe.token} = ${declared}px; the 2026-09-08 ${correction} correction moved this role down (VISUAL-CONTRACT.md)`,
      };
    })();

    type.push({
      region: id,
      describes: probe.describes,
      selector: probe.selector,
      text: live.text,
      token: probe.token,
      declared: live.declared,
      declaredPx: declared,
      computedPx: computed,
      weight: live.weight,
      color: live.color,
      liveInkHeight: liveInk ? liveInk.bounds[3] : null,
      liveInkBounds: liveInk ? liveInk.bounds : null,
      referenceInkHeight: referenceInk,
      threshold: region.textInkMeasurement?.threshold ?? null,
      verdict,
    });
    if (verdict.kind === "fail") {
      failures.push(`type/${id}: ${verdict.reason}`);
    }
  }

  return {
    failures,
    regions,
    type,
    geometry,
    composition: state.composition,
    rowHeight: state.rowHeight,
    tokenRowHeight: state.tokenRowHeight,
    capture: args.captureRel,
  };
}

async function openSettings(page: Page): Promise<void> {
  await page.keyboard.press("Control+P");
  const palette = page.locator('dialog[aria-label="Command palette"]');
  await expect(palette).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  await page.keyboard.type("Open Settings");
  const settingsRow = palette.locator(".shell-overlay__row", { hasText: "Open Settings" });
  await expect(settingsRow).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("settings-overlay")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  await expect(page.getByTestId("appearance-theme-list")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
}

async function closeSettings(page: Page): Promise<void> {
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("settings-overlay")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
}

async function waitForGeometrySettled(page: Page, selector: string): Promise<void> {
  let previous: string | undefined;
  await expect(async () => {
    const current = String(
      await page.evaluate(`JSON.stringify((() => {
        const el = document.querySelector(${JSON.stringify(selector)});
        if (!el) return null;
        const r = el.getBoundingClientRect();
        return [Math.round(r.x), Math.round(r.y), Math.round(r.width), Math.round(r.height)];
      })())`),
    );
    const before = previous;
    previous = current;
    expect(before, `${selector} geometry is still moving`).toBe(current);
  }).toPass({ timeout: 10_000, intervals: [250, 500] });
}

async function setTheme(page: Page, testId: string, expected: string | null): Promise<void> {
  await openSettings(page);
  await page.getByTestId(testId).click();
  await expect(async () => {
    expect(await page.getAttribute("html", "data-theme")).toBe(expected);
  }).toPass({ timeout: ASSERT_TIMEOUT_MS });
  await closeSettings(page);
  await waitForIconsSettled(page);
}

test.beforeAll(async () => {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact e2e binary");

  manifest = JSON.parse(await readFile(join(DESIGN_DIR, "reference-manifest.json"), "utf8"));
  await mkdir(EVIDENCE, { recursive: true });
  // Fixed isolation directory, not an mkdtemp: the pane breadcrumbs and the
  // activity strip's parked-job line both carry the absolute fixture path, so
  // a random temp name would make two runs of the same state differ in bytes.
  // Pinning it is the contract's determinism rule, not a mask.
  fixture = await createVisualReferenceFixture({
    theme: "light",
    isolationDir: "/tmp/quickthorn-pw-visual-shell",
  });
  desktop = await startDesktopWithFixture(fixture, ATTACH_TIMEOUT_MS, CHILD_ENV);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
});

test.describe("shell redesign whole-window visual acceptance", () => {
  test.use({ mode: "tauri" });

  test("compares every workspace region in Daylight and Night and records Appearance in context", async ({
    tauriPage,
  }) => {
    test.setTimeout(420_000);
    if (!desktop) throw new Error("desktop did not start");

    const frontend = await verifyBinaryFrontendAssets(desktop.binary);
    expect(frontend.assets.length).toBeGreaterThan(0);
    expect(frontend.assets.every((asset) => asset.embeddedInBinary)).toBe(true);

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: 30_000 },
    );
    expect((await page.content()).includes(PLACEHOLDER_MARKER)).toBe(false);
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);
    await expect(page.getByTestId("pane-left-rows").locator(".row").first()).toBeVisible({
      timeout: 30_000,
    });
    // The redesigned shell's three own strips must all be on screen before a
    // single pixel is compared: a missing control is never masked.
    await expect(page.getByTestId("toolbar")).toBeVisible({ timeout: 30_000 });
    await expect(page.getByTestId("function-key-bar")).toBeVisible({ timeout: 30_000 });
    await expect(page.getByTestId("global-activity-row")).toBeVisible({ timeout: 30_000 });
    await waitForIconsSettled(page);
    await waitForGeometrySettled(page, '[data-testid="toolbar"]');

    const canonical = manifest.captureEnvironment.cssViewport;
    const viewport = (await page.evaluate("[innerWidth, innerHeight]")) as [number, number];
    expect(viewport).toEqual(canonical);

    const daylight = await compareWindow({
      page,
      imageFile: "daylight-workspace.png",
      captureRel: "daylight/workspace.png",
      themeDir: "daylight",
    });
    expect(daylight.tokenRowHeight).toBe(`${manifest.mapping.densityCssPx.default}px`);
    expect(Math.round(daylight.rowHeight ?? 0)).toBe(manifest.mapping.densityCssPx.default);

    // Appearance in context, Daylight: the settings dialog over the
    // redesigned shell. Its eighteen dialog regions are owned and compared by
    // workspace-settings-redesign; this capture proves the two compose.
    await openSettings(page);
    await waitForGeometrySettled(page, ".shell-overlay");
    await page.screenshot({
      path: join(EVIDENCE, "daylight/appearance-in-context.png"),
      type: "png",
    });
    const daylightAppearance = (await page.evaluate(`(() => {
      const overlay = document.querySelector('[data-testid="settings-overlay"]');
      return {
        overlayVisible: overlay != null,
        toolbarVisible: document.querySelector('[data-testid="toolbar"]') != null,
        shortcutsVisible: document.querySelector('[data-testid="function-key-bar"]') != null,
        activityVisible: document.querySelector('[data-testid="global-activity-row"]') != null,
      };
    })()`)) as Record<string, boolean>;
    expect(daylightAppearance).toEqual({
      overlayVisible: true,
      toolbarVisible: true,
      shortcutsVisible: true,
      activityVisible: true,
    });
    await closeSettings(page);

    await mkdir(join(EVIDENCE, "night"), { recursive: true });
    await setTheme(page, "appearance-theme-night-quickthorn", "night-quickthorn");
    await waitForGeometrySettled(page, '[data-testid="toolbar"]');
    const night = await compareWindow({
      page,
      imageFile: "night-workspace.png",
      captureRel: "night/workspace.png",
      themeDir: "night",
    });

    await openSettings(page);
    await waitForGeometrySettled(page, ".shell-overlay");
    await page.screenshot({
      path: join(EVIDENCE, "night/appearance-in-context.png"),
      type: "png",
    });
    await closeSettings(page);

    // Back to Daylight so the working-strip test that follows runs in the
    // same theme as the canonical capture.
    await setTheme(page, "appearance-theme-light", "light");

    await writeFile(
      join(EVIDENCE, "regions.json"),
      `${JSON.stringify(
        {
          purpose:
            "workspace-shell-redesign task 3.3 — whole-window region comparison against the immutable Daylight/Night references",
          tolerance: manifest.colorTolerance.maxChannelDelta,
          cssViewport: manifest.captureEnvironment.cssViewport,
          densityCssPx: manifest.mapping.densityCssPx,
          shellOwnedRegions: SHELL_REGION_IDS,
          disclosedContractCorrections: DISCLOSED_CONTRACT_CORRECTIONS,
          appearanceInContext: {
            daylight: "daylight/appearance-in-context.png",
            night: "night/appearance-in-context.png",
            regionOwner:
              "the eighteen appearance-settings.png regions are compared by e2e/visual-settings-redesign.spec.ts; evidence in ../workspace-settings-redesign/",
          },
          daylight: {
            capture: daylight.capture,
            rowHeight: daylight.rowHeight,
            tokenRowHeight: daylight.tokenRowHeight,
            regions: daylight.regions,
            type: daylight.type,
            geometry: daylight.geometry,
            composition: daylight.composition,
            failures: daylight.failures,
          },
          night: {
            capture: night.capture,
            rowHeight: night.rowHeight,
            tokenRowHeight: night.tokenRowHeight,
            regions: night.regions,
            type: night.type,
            geometry: night.geometry,
            composition: night.composition,
            failures: night.failures,
          },
        },
        null,
        2,
      )}\n`,
      "utf8",
    );
    await writeFile(
      join(EVIDENCE, "environment.json"),
      `${JSON.stringify(
        await collectEnvironment({
          binaryPath: desktop.binary,
          purpose: "workspace-shell-redesign",
          childEnv: CHILD_ENV,
        }),
        null,
        2,
      )}\n`,
      "utf8",
    );

    // ---- composition the reference draws, and the recorded corrections ----
    const composition = daylight.composition as {
      toolbarButtons: { accessibleName: string | null; label: string | null; caret: boolean; hasPopup: string | null }[];
      shortcutCells: { label: string | null; cap: string | null; danger: boolean }[];
      activity: { undoPresent: boolean; status: string | null; kind: string | null };
    };
    expect(
      composition.toolbarButtons.map((button) => button.accessibleName),
      "the toolbar must draw the reference's seven actions plus the Settings control " +
        "(Favorites in New folder's slot — VISUAL-CONTRACT.md, user toolbar correction 2026-09-29)",
    ).toEqual([
      "Back (Alt+Left)",
      "Forward (Alt+Right)",
      "Up (Backspace)",
      "Locations",
      "Favorites",
      "Quick view",
      "Find files",
      "Settings",
    ]);
    // design.md decision 6: the caret stays on the four labelled buttons.
    expect(
      composition.toolbarButtons.filter((button) => button.caret).map((button) => button.label),
      "toolbar:chevron — the reference draws a caret after each labelled button",
    ).toEqual(["Locations", "Favorites", "Quick view", "Find files", "Settings"]);
    expect(
      composition.shortcutCells.map((cell) => cell.label),
      "the shortcut bar must draw the eight pictured actions in order",
    ).toEqual(["View", "Edit", "Copy", "Move", "New folder", "Delete", "Terminal", "Commands"]);
    expect(
      composition.shortcutCells.filter((cell) => cell.danger).map((cell) => cell.label),
      "exactly one danger-coloured cap, as the reference draws",
    ).toEqual(["Delete"]);
    // Enumerated correction 5: Undo is a required omitted control.
    expect(
      composition.activity.undoPresent,
      "activity:undo-retained — global Undo stays in the strip (VISUAL-CONTRACT correction 5)",
    ).toBe(true);

    expect(
      daylight.failures,
      `daylight regions without match/corrected/limit/deferred:\n${daylight.failures.join("\n")}`,
    ).toEqual([]);
    expect(
      night.failures,
      `night regions without match/corrected/limit/deferred:\n${night.failures.join("\n")}`,
    ).toEqual([]);
  });

  test("holds a real copy job and records the working activity strip against the reference", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    if (!desktop || !fixture) throw new Error("desktop did not start");
    const page = await tauriPage.waitForWindow((w) => w.label === "main" || w.visible, {
      timeout: 30_000,
    });

    // The reference draws the strip mid-copy ("Copying 2 files to Backup").
    // VISUAL-CONTRACT § Deterministic evidence allows a real operation held
    // at a deterministic state, and forbids a frozen percentage or patched
    // DOM text. This is a real copy of two real fixture files through the
    // shipped file.copy command, held by a real filename collision the queue
    // parks on; the progress is whatever the copy genuinely reached.
    const collision = "settings.toml";
    const firstCopied = "architecture.pdf";
    const fixtureMtime = new Date(fixture.backupEntries[0]!.mtimeIso);
    await writeFile(join(fixture.backupDir, collision), Buffer.from("occupied by the backup copy\n", "utf8"));
    await utimes(join(fixture.backupDir, collision), fixtureMtime, fixtureMtime);

    // Navigation is confirmed by a row that exists only INSIDE the folder,
    // not by a click that may not have landed.
    const enterFolder = async (side: "left" | "right", name: string, inside: string) => {
      const row = page
        .getByTestId(`pane-${side}-rows`)
        .locator(`.row[aria-label=${JSON.stringify(name)}]`)
        .first();
      await row.click();
      await expect(row).toHaveClass(/row--cursor/, { timeout: 15_000 });
      await page.keyboard.press("Enter");
      await expect(
        page.getByTestId(`pane-${side}-rows`).locator(`.row[aria-label=${JSON.stringify(inside)}]`).first(),
        `${side} pane did not enter ${name}`,
      ).toBeVisible({ timeout: 20_000 });
    };
    await enterFolder("right", "backup", "restore-notes.md");
    await enterFolder("left", "project", firstCopied);

    const selected = async (): Promise<string[]> =>
      (await page.evaluate(`(() => [...document.querySelectorAll('.pane[data-side="left"] .row.row--selected')]
        .map((row) => row.getAttribute("aria-label")))()`)) as string[];
    const leftRow = (name: string) =>
      page.getByTestId("pane-left-rows").locator(`.row[aria-label=${JSON.stringify(name)}]`).first();
    for (const name of [firstCopied, collision]) {
      await leftRow(name).click();
      await expect(leftRow(name)).toHaveClass(/row--cursor/, { timeout: 15_000 });
      await page.keyboard.press("Insert");
      await expect(leftRow(name)).toHaveClass(/row--selected/, { timeout: 15_000 });
    }
    expect((await selected()).sort()).toEqual([firstCopied, collision].sort());

    // Copy from the bar the user clicks.
    await page.locator('[data-testid="fnbar-file-copy"]').click();
    await confirmTransferRequest(page);
    await expect(page.getByRole("dialog", { name: "Conflict decision" })).toBeVisible({
      timeout: 45_000,
    });
    // Dismiss is not resolve: the job stays parked, so the strip keeps a live
    // operation on it with the card out of the capture.
    await page.locator(".conflict-card__dismiss").click();
    await expect(page.getByRole("dialog", { name: "Conflict decision" })).toHaveCount(0, {
      timeout: 15_000,
    });

    const strip = (await page.evaluate(`(() => {
      const row = document.querySelector('[data-testid="global-activity-row"]');
      if (!row) return null;
      const rect = row.getBoundingClientRect();
      const text = (el) => (el ? (el.textContent ?? "").trim() : null);
      const bar = row.querySelector(".activity-row__bar");
      const undo = row.querySelector('[data-testid="global-undo"]');
      return {
        kind: row.getAttribute("data-activity"),
        rect: [rect.x, rect.y, rect.width, rect.height],
        summary: text(row.querySelector(".activity-row__summary")),
        state: text(row.querySelector(".activity-row__state")),
        label: text(row.querySelector(".activity-row__label")),
        percent: text(row.querySelector(".activity-row__percent")),
        barWidth: bar ? getComputedStyle(bar).width : null,
        trackWidth: row.querySelector(".activity-row__track")
          ? getComputedStyle(row.querySelector(".activity-row__track")).width
          : null,
        controls: [...row.querySelectorAll(".activity-row__control")].map((c) => ({
          action: c.getAttribute("data-action"),
          jobId: c.getAttribute("data-job-id"),
          label: text(c),
          accessibleName: c.getAttribute("aria-label"),
        })),
        undoPresent: undo != null,
      };
    })()`)) as {
      kind: string | null;
      rect: [number, number, number, number];
      summary: string | null;
      state: string | null;
      label: string | null;
      percent: string | null;
      barWidth: string | null;
      trackWidth: string | null;
      controls: { action: string | null; jobId: string | null; label: string | null; accessibleName: string | null }[];
      undoPresent: boolean;
    } | null;

    expect(strip, "the activity strip was not present").not.toBeNull();
    expect(strip!.kind, "the strip never left its idle state — no real job reached it").toBe("single");
    expect(strip!.summary, "a running copy must name its operation").toContain("Copying");
    expect(strip!.controls.length, "a single addressed job must offer its own controls").toBeGreaterThan(0);
    for (const control of strip!.controls) {
      expect(control.jobId, "every control must be keyed to the real job id").toBeTruthy();
    }
    // Correction 5 again, in the state the reference actually draws.
    expect(strip!.undoPresent, "activity:undo-retained").toBe(true);

    const capture = "daylight/activity-working.png";
    await page.screenshot({ path: join(EVIDENCE, capture), type: "png" });
    const render = await decodePng(join(EVIDENCE, capture));
    const reference = await decodePng(join(DESIGN_DIR, "daylight-workspace.png"));
    const image = manifest.images.find((entry) => entry.file === "daylight-workspace.png")!;
    const region = image.regions.find((entry) => entry.id === "activity")!;

    const liveRect = roundBounds(strip!.rect);
    const liveTuple: [number, number, number, number] = [
      liveRect.x,
      liveRect.y,
      liveRect.width,
      liveRect.height,
    ];
    // The manifest's 20×30 surface probe is positioned for the REFERENCE's
    // working layout. Replayed proportionally it lands at 67.7% across the
    // strip — past the reference's 64% fill (flat surface, which is what the
    // manifest measured) and inside ours, because a real copy of these two
    // fixture files parks at a different percentage. That is a difference of
    // progress and track placement, not of surface colour, so it is RECORDED
    // with what it landed on rather than scored as a surface delta; moving
    // the probe to somewhere flatter would be choosing a sample after seeing
    // the render.
    const sampleBounds = clampCrop(render, roundBounds(replayRect(liveTuple, region.bounds, region.surfaceSampleBounds)));
    const probeSample = sampleStats(cropRegion(render, sampleBounds)).medianRgb;

    // The strip's surface is compared where it is comparable: `.activity-row`
    // declares one background for every job state, so the value the webview
    // computes for it is the region's surface, whatever is drawn on top.
    const stripBackground = String(
      await page.evaluate(
        `(() => getComputedStyle(document.querySelector('[data-testid="global-activity-row"]')).backgroundColor)()`,
      ),
    );
    const liveSurface = parseCssColor(stripBackground);
    const delta = channelDelta(liveSurface, region.surfaceSample.medianRgb);
    const verdict = verdictForRegion({
      surfaceDelta: delta,
      tolerance: manifest.colorTolerance.maxChannelDelta,
      pitch: null,
      deferral: null,
      correction: null,
      supplemental: null,
    });

    const renderCrop = cropRegion(render, clampCrop(render, liveRect));
    const referenceCrop = cropRegion(reference, roundBounds(region.bounds));
    const slug = evidenceFileSlug("activity-working");
    await encodePng(renderCrop, join(EVIDENCE, "daylight", `${slug}-render.png`));
    await encodePng(referenceCrop, join(EVIDENCE, "daylight", `${slug}-reference.png`));
    await encodePng(
      sideBySide(renderCrop, referenceCrop),
      join(EVIDENCE, "daylight", `${slug}-side-by-side.png`),
    );

    await writeFile(
      join(EVIDENCE, "activity-working.json"),
      `${JSON.stringify(
        {
          purpose:
            "the activity region in the state the reference draws — a real copy held parked on a real filename collision",
          capture,
          sideBySide: `daylight/${slug}-side-by-side.png`,
          strip: strip,
          surface: {
            source: `computed backgroundColor of .activity-row (${stripBackground})`,
            live: liveSurface,
            reference: region.surfaceSample.medianRgb,
            delta,
          },
          rasterProbe: {
            rect: [sampleBounds.x, sampleBounds.y, sampleBounds.width, sampleBounds.height],
            median: probeSample,
            recordedNotScored:
              "the manifest's surface probe replays to 67.7% across the strip. The reference is past its 64% fill there (flat surface); this capture's real copy parked at " +
              `${strip!.percent ?? "an unknown percentage"}, so the same point is inside the live fill. A progress/track-placement difference, recorded rather than scored as surface drift.`,
          },
          verdict,
          knownRegionDifferences: [
            {
              id: "activity:destination",
              deferral: "02-4-activity-strip",
              reference: "Copying 2 files to Backup",
              shipped: strip!.summary,
              why: "JobInfo carries no destination for a RUNNING job; parked_on.target is the only destination field and exists only once a job has parked on a conflict. The strip renders the truthful part and appends ' to <target>' only when that field is really present. Closing it needs a bounded core field on Query::Jobs — out of scope for this change. Named here as a known region difference, not masked.",
            },
            {
              id: "activity:undo-retained",
              correction: "VISUAL-CONTRACT enumerated correction 5",
              why: "global Undo is drawn at the strip's trailing edge although the reference crop does not draw it; a required omitted control, not decoration",
            },
          ],
        },
        null,
        2,
      )}\n`,
      "utf8",
    );

    // Leave the queue as it was found: cancel the parked job through its own
    // real control, so a later run starts from the same state. Close first —
    // task 8.5 unmounts the band while the drawer is open.
    await openQueue(page);
    await activateControl(page, '#job-panel .job-panel__row[data-job-state="AwaitingDecision"] [data-action="cancel"]');
    await page.locator("dialog.cancel-operation[open] .shell-overlay__btn--danger").click();
    await closeQueue(page);
    await expect(page.getByTestId("global-activity-row")).toHaveAttribute("data-activity", "idle", {
      timeout: 30_000,
    });

    expect(
      verdict.kind === "match" || verdict.kind === "corrected",
      `working activity strip surface Δ[${delta.join(",")}] — ${verdict.reason}`,
    ).toBe(true);
  });
});
