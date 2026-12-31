/**
 * Foundation region evidence for the workspace visual foundation (task 4.3):
 * captures the real product in its pinned reference states — Daylight and
 * Night workspaces, cursor/selection and inactive-pane states, the Appearance
 * dialog in both themes, all three densities — and compares every
 * foundation-owned region against the approved reference rasters, writing
 * per-region evidence under
 * `design/workspace-refresh/evidence/workspace-visual-foundation/foundation/`.
 *
 * Contract: design/workspace-refresh/VISUAL-CONTRACT.md. Regions are compared
 * by surface colour, text ink, row pitch and edge geometry — never by
 * whole-page pixel identity (the reference frame is 1534×918 client px, the
 * harness window 1280×800). Composition owned by changes 2-4
 * (workspace-pane/shell/settings-redesign) is recorded as `deferred:<change>`
 * with the measured gap, never hidden and never called a pass.
 *
 * Change: openspec/changes/workspace-visual-foundation.
 */
import { execFile } from "node:child_process";
import { mkdir, readFile, utimes, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  channelDelta,
  cssDeclarations,
  deriveInkProbe,
  DISCLOSED_CORRECTIONS,
  drawnIconExtent,
  evidenceFileSlug,
  inkStats,
  parseInkThreshold,
  relativeRect,
  sideBySide,
  verdictForRegion,
  type Deferral,
  type DisclosedCorrection,
  type RegionVerdict,
} from "./helpers/foundationCompare.ts";
import { waitForIconsSettled } from "./helpers/iconSettle.ts";
import { activateControl, closeQueue, confirmTransferRequest, openQueue } from "./helpers/operations.ts";
import {
  EVIDENCE_DIR,
  REPO_ROOT,
  collectEnvironment,
  decodePng,
  encodePng,
  sha256File,
  verifyBinaryFrontendAssets,
  writeEvidenceJson,
} from "./helpers/visualCapture.ts";
import {
  contrastRatio,
  cropRegion,
  parseCssColor,
  roundBounds,
  sampleStats,
  type RegionBounds,
  type RgbaImage,
} from "./helpers/visualDiff.ts";
import {
  createVisualReferenceFixture,
  type VisualReferenceFixture,
} from "./helpers/visualFixture.ts";
import { expect, test } from "./fixtures.ts";

const execFileAsync = promisify(execFile);

const FOUNDATION_DIR = join(EVIDENCE_DIR, "foundation");
const DESIGN_DIR = join(REPO_ROOT, "design/workspace-refresh");
const TOKENS_CSS_PATH = join(REPO_ROOT, "apps/quickthorn-desktop/frontend/src/styles/tokens.css");

/** The verdict rule: a region matches when its live surface median is within
 *  3/255 per channel of the reference measurement (tighter than the
 *  calibrated 4/255 noise floor; the calibration observed zero noise). */
const SURFACE_TOLERANCE = 3;
/** Resolved-token vs tokens.css declaration allowance: oklch round-trip
 *  rounding through the computed style. */
const TOKEN_ROUNDTRIP = 2;
/** Fixed isolation dir so breadcrumbs (which carry the absolute path) are
 *  byte-stable across runs — the determinism check compares bytes. */
const FIXED_ISOLATION = join(tmpdir(), "quickthorn-pw-visual-foundation");

const CHILD_ENV: NodeJS.ProcessEnv = {
  TZ: "UTC",
  LC_ALL: "C.UTF-8",
  LANG: "C.UTF-8",
  WEBKIT_DISABLE_DMABUF_RENDERER: "1",
};

// ---- manifest -------------------------------------------------------------

interface ManifestRegion {
  id: string;
  bounds: [number, number, number, number];
  surfaceSampleBounds: [number, number, number, number];
  surfaceSample: { medianRgb: [number, number, number] };
  textProbeBounds: [number, number, number, number] | null;
  textInkMeasurement?: { bounds: [number, number, number, number]; threshold: string };
}

interface CorrectionRecord {
  shipped: string;
  srgb: [number, number, number];
  measuredSrgb: [number, number, number];
  measuredRatio: number;
  ratios: Record<string, number>;
}

interface ReferenceManifest {
  mapping: { densityCssPx: Record<string, number> };
  /** Calibrated from repeated captures of an unchanged render (task 2.2).
   *  Reused as the "this pixel is not the surface" rule when measuring the
   *  reference's drawn icon extent — a recorded number, not one picked after
   *  seeing the render. */
  colorTolerance: { maxChannelDelta: number };
  approvedContrastCorrection: {
    finalColors: {
      approved: Record<string, CorrectionRecord>;
      approvedSep7: Record<string, CorrectionRecord>;
    };
  };
  images: {
    file: string;
    sha256: string;
    regions: ManifestRegion[];
  }[];
}

/** The six disclosed corrections, read out of the manifest rather than
 *  re-typed: `DISCLOSED_CORRECTIONS` names them, the manifest measures them. */
function correctionRecord(manifest: ReferenceManifest, id: DisclosedCorrection): CorrectionRecord {
  const { approved, approvedSep7 } = manifest.approvedContrastCorrection.finalColors;
  const record = approved[id] ?? approvedSep7[id];
  if (!record) throw new Error(`the manifest records no measurement for correction ${id}`);
  return record;
}

async function loadManifest(): Promise<ReferenceManifest> {
  return JSON.parse(
    await readFile(join(DESIGN_DIR, "reference-manifest.json"), "utf8"),
  ) as ReferenceManifest;
}

function manifestRegions(manifest: ReferenceManifest, file: string): ManifestRegion[] {
  const image = manifest.images.find((entry) => entry.file === file);
  if (!image) throw new Error(`no manifest entry for ${file}`);
  return image.regions;
}

function manifestRegion(manifest: ReferenceManifest, file: string, id: string): ManifestRegion {
  const region = manifestRegions(manifest, file).find((r) => r.id === id);
  if (!region) throw new Error(`no manifest region ${file}#${id}`);
  return region;
}

// ---- region definitions ---------------------------------------------------

interface LiveRegionDef {
  /** DOM selectors whose union is the live region rect; empty = absent. */
  selectors: string[];
  /** Selectors whose union is sampled for the surface median (default: the
   *  whole region rect). */
  sampleSelectors?: string[];
  /** The region is one element. `unionRect` silently unions every match, so
   *  a selector that widens (a shared class reused elsewhere in the same
   *  dialog) would publish a rect for something else under this region's
   *  name. Flagged regions assert their match count instead. */
  singleElement?: boolean;
  /** The live region starts with a file-type icon column, which is host
   *  artwork rather than text (enumerated correction 8) and is cut out of
   *  the ink probe. */
  iconColumn?: "left" | "right";
  deferral?: Deferral;
}

const PANE_DEFS = (side: "left" | "right"): Record<string, LiveRegionDef> => ({
  [`${side}-tabs`]: {
    selectors: [`nav.tabstrip[aria-label="${side} pane tabs"]`],
    singleElement: true,
  },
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
    iconColumn: side,
  },
  [`${side}-footer`]: {
    selectors: [`[data-testid="pane-${side}-footer"]`],
    singleElement: true,
  },
});

/** Manifest workspace region id → live DOM, shared by both themes. Regions
 *  absent from `selectors` have no live counterpart and are deferred with
 *  the recorded gap. */
const WORKSPACE_DEFS: Record<string, LiveRegionDef> = {
  toolbar: {
    // This was `selectors: []` with a deferral reading "no toolbar strip
    // exists in the render". That was true when the foundation change was
    // written and `workspace-shell-redesign` is what made it false — the
    // toolbar ships, and that change's own regions.json measures it at
    // [0,0,1280,32] with surface delta [0,0,0]. Leaving the empty selector
    // meant this spec never looked, so the record went on asserting the
    // absence of a strip visible in the capture committed beside it.
    selectors: ['[data-testid="toolbar"]'],
    singleElement: true,
  },
  ...PANE_DEFS("left"),
  ...PANE_DEFS("right"),
  "left-cursor-row": {
    selectors: ['.pane[data-side="left"] .row.row--cursor'],
    singleElement: true,
    iconColumn: "left",
  },
  "left-selected-row": {
    // Two rows are selected in the reference state, so this is deliberately
    // a union of both — the one region here that is not a single element.
    selectors: ['.pane[data-side="left"] .row.row--selected'],
    iconColumn: "left",
  },
  splitter: {
    selectors: ['[data-testid="pane-separator"]'],
    singleElement: true,
  },
  activity: {
    selectors: ['[data-testid="global-activity-row"]'],
    singleElement: true,
    deferral: {
      change: "workspace-shell-redesign",
      // NOT a wait for unshipped work — that change has shipped. This defers
      // the COMPARISON, because this spec cannot perform it: its canonical
      // capture is idle and the reference draws a running job, so all this
      // spec can read here is the surface. The guard further down asserts
      // this region never claims `match` for exactly that reason; without an
      // entry here the surface-only reading returns `match` and trips it.
      //
      // The real content comparison lives in `visual-shell-redesign.spec.ts`,
      // which holds a real copy job parked on a real conflict and compares the
      // working strip against the reference. This was briefly removed as a
      // "stale deferral naming a shipped change" and put back once running the
      // spec showed what the entry was actually holding up.
      gap: "this spec's canonical capture is idle while the reference draws a running job, so only the surface is comparable here; the content comparison is performed in visual-shell-redesign.spec.ts against a real held job",
      scope: "PLAN.md:13 (workspace-shell-redesign owns the activity/shortcut bars)",
    },
  },
  shortcuts: {
    selectors: [".fnbar"],
    singleElement: true,
    // No deferral, unlike `activity` above — and the difference is real, not
    // an oversight. `activity`'s entry is load-bearing: the guard further down
    // names that region and would trip on the `match` a surface-only reading
    // returns. Nothing guards this one, its surface is within tolerance, and
    // this spec's own fn-bar typography entry already records a `corrected`
    // verdict whose reason says the deferral it used to carry is closed. A
    // deferral here would have this file disagreeing with itself in the same
    // `regions.json`. Restored alongside `activity` in one commit and removed
    // again once the round-3 review showed only one of the two was doing work.
  },
};

/** Scope citations for the settings dialog's deferrals — the change's own
 *  design decisions, so an `ownsSurface` claim can be checked rather than
 *  taken on trust. */
const SETTINGS_COMPOSE = "workspace-settings-redesign/design.md:13 (decision 1 composes the pictured dialog: sidebar, grouped content, footer)";
const SETTINGS_TILES = "workspace-settings-redesign/design.md:14 (decision 2 renders the theme tiles and the sample)";
const SETTINGS_GROUPS = "workspace-settings-redesign/design.md:16 (decision 4 rebuilds the compact choice groups)";
const SETTINGS_SEARCH = "workspace-settings-redesign/design.md:17 (decision 5 adds settings search)";

/** appearance-settings.png region id → live DOM in the settings overlay.
 *
 *  `.shell-overlay__list` is deliberately NOT used to address the sections
 *  list: the open dialog reuses that class four times (the sections list plus
 *  the theme, density and icon-size option lists), so it unions into the
 *  whole dialog body. The sections list carries its own test hook. */
const APPEARANCE_DEFS: Record<string, LiveRegionDef> = {
  dialog: {
    selectors: [".shell-overlay"],
    singleElement: true,
    deferral: {
      change: "workspace-settings-redesign",
      gap: "dialog size and interior layout are the settings redesign's; the surface, radius and shadow are the foundation's",
    },
  },
  backdrop: {
    // No DOM element: sampled from pixels over the left tab strip (raised
    // chrome), outside the dialog — the same surface the manifest's backdrop
    // probe sits over.
    selectors: [],
  },
  sidebar: {
    selectors: ['[data-testid="settings-sections-list"]'],
    singleElement: true,
    deferral: {
      change: "workspace-settings-redesign",
      gap: "no sunken sidebar panel yet; the section list sits on the dialog surface",
      ownsSurface: true,
      scope: SETTINGS_COMPOSE,
    },
  },
  search: {
    selectors: [],
    deferral: {
      change: "workspace-settings-redesign",
      gap: "no settings search input exists",
      scope: SETTINGS_SEARCH,
    },
  },
  navigation: {
    selectors: ['[data-testid="settings-sections-list"] .shell-overlay__row--active'],
    singleElement: true,
    deferral: {
      change: "workspace-settings-redesign",
      gap: "the reference's selected nav row is action blue; the current active row treatment is the list highlight",
      ownsSurface: true,
      scope: SETTINGS_COMPOSE,
    },
  },
  "heading-copy": {
    selectors: [".shell-overlay__header"],
    singleElement: true,
    deferral: {
      change: "workspace-settings-redesign",
      gap: 'copy reads "Appearance, keymap, tools, and general behavior." instead of the reference heading/helper',
      scope: SETTINGS_COMPOSE,
    },
  },
  "theme-daylight": {
    selectors: ['[data-testid="appearance-theme-light"]'],
    singleElement: true,
    deferral: {
      change: "workspace-settings-redesign",
      gap: "text list row, not the reference's visual theme tile",
      ownsSurface: true,
      scope: SETTINGS_TILES,
    },
  },
  "theme-night": {
    selectors: ['[data-testid="appearance-theme-night-quickthorn"]'],
    singleElement: true,
    deferral: {
      change: "workspace-settings-redesign",
      gap: "text list row, not the reference's visual theme tile",
      ownsSurface: true,
      scope: SETTINGS_TILES,
    },
  },
  "theme-system": {
    selectors: ['[data-testid="appearance-theme-system"]'],
    singleElement: true,
    deferral: {
      change: "workspace-settings-redesign",
      gap: "text list row, not the reference's visual theme tile",
      ownsSurface: true,
      scope: SETTINGS_TILES,
    },
  },
  density: {
    selectors: ['[data-testid="appearance-density-list"]'],
    singleElement: true,
    deferral: {
      change: "workspace-settings-redesign",
      gap: "option list, not the reference's segmented control",
      ownsSurface: true,
      scope: SETTINGS_GROUPS,
    },
  },
  "density-control": {
    selectors: ['[data-testid="appearance-density-default"]'],
    singleElement: true,
    deferral: {
      change: "workspace-settings-redesign",
      gap: "option list row, not the reference's segmented control",
      ownsSurface: true,
      scope: SETTINGS_GROUPS,
    },
  },
  icons: {
    selectors: ['[data-testid="appearance-icon-size-list"]'],
    singleElement: true,
    deferral: {
      change: "workspace-settings-redesign",
      gap: "option list, not the reference's segmented control",
      ownsSurface: true,
      scope: SETTINGS_GROUPS,
    },
  },
  "icon-control": {
    selectors: ['[data-testid="appearance-icon-size-medium"]'],
    singleElement: true,
    deferral: {
      change: "workspace-settings-redesign",
      gap: "option list row, not the reference's segmented control",
      ownsSurface: true,
      scope: SETTINGS_GROUPS,
    },
  },
  "sample-listing": {
    selectors: [],
    deferral: {
      change: "workspace-settings-redesign",
      gap: "no live sample listing exists in the dialog",
      scope: SETTINGS_TILES,
    },
  },
  "sample-cursor": {
    selectors: [],
    deferral: {
      change: "workspace-settings-redesign",
      gap: "no live sample listing exists in the dialog",
      scope: SETTINGS_TILES,
    },
  },
  "sample-selected": {
    selectors: [],
    deferral: {
      change: "workspace-settings-redesign",
      gap: "no live sample listing exists in the dialog",
      scope: SETTINGS_TILES,
    },
  },
  footer: {
    selectors: [".shell-overlay__actions"],
    singleElement: true,
    deferral: {
      change: "workspace-settings-redesign",
      gap: 'no "Changes apply immediately" line; a single Close button instead of Done',
      scope: SETTINGS_COMPOSE,
    },
  },
  done: {
    selectors: [".shell-overlay__actions .shell-overlay__btn"],
    singleElement: true,
    deferral: {
      change: "workspace-settings-redesign",
      gap: "unfilled Close button; the reference's primary blue Done is the settings redesign's",
      ownsSurface: true,
      scope: SETTINGS_COMPOSE,
    },
  },
};

// ---- gather scripts -------------------------------------------------------

interface GatheredState {
  viewport: [number, number];
  dpr: number;
  theme: string | null;
  density: string;
  iconSize: string;
  rowHeightToken: string;
  activePane: string | null;
  documentOverflow: { clientWidth: number; scrollWidth: number };
  tokens: Record<string, string>;
  regions: Record<string, [number, number, number, number] | null>;
  /** How many elements each region's selector union actually matched. */
  regionCounts: Record<string, number>;
  regionSamples: Record<string, [number, number, number, number] | null>;
  /** The second listing row's icon box per pane: the live icon geometry the
   *  reference's drawn icon extent is compared against, and the column the
   *  ink probe excludes. */
  rowIcons: Record<string, { row: [number, number, number, number]; icon: [number, number, number, number]; token: string; tag: string } | null>;
  panes: Record<
    string,
    {
      cursor: string | null;
      selected: string[];
      rows: { label: string | null; y: number; height: number; classes: string }[];
    }
  >;
}

function gatherScript(defs: Record<string, LiveRegionDef>): string {
  const selectors = Object.fromEntries(
    Object.entries(defs).map(([id, def]) => [id, def.selectors]),
  );
  const samples = Object.fromEntries(
    Object.entries(defs)
      .filter(([, def]) => def.sampleSelectors)
      .map(([id, def]) => [id, def.sampleSelectors]),
  );
  const tokenNames = [
    "surface-base",
    "surface-raised",
    "surface-sunken",
    "surface-chrome",
    "text-primary",
    "text-secondary",
    "selection-bg",
    "selection-text",
    "selection-bg-inactive",
    "cursor-outline",
    "cursor-outline-inactive",
    "action",
    "action-ink",
    "danger",
    "accent",
    "accent-edge",
    "row-divider",
    "border-subtle",
    "border-strong",
  ];
  return `(() => {
    const regionSelectors = ${JSON.stringify(selectors)};
    const sampleSelectors = ${JSON.stringify(samples)};
    const tokenNames = ${JSON.stringify(tokenNames)};
    const unionRect = (selectors) => {
      const rects = (selectors ?? []).flatMap((s) => [...document.querySelectorAll(s)])
        .map((el) => el.getBoundingClientRect())
        .filter((r) => r.width > 0 && r.height > 0);
      if (rects.length === 0) return null;
      const x0 = Math.min(...rects.map((r) => r.x));
      const y0 = Math.min(...rects.map((r) => r.y));
      const x1 = Math.max(...rects.map((r) => r.x + r.width));
      const y1 = Math.max(...rects.map((r) => r.y + r.height));
      return [x0, y0, x1 - x0, y1 - y0];
    };
    const countMatches = (selectors) =>
      (selectors ?? []).reduce((total, s) => total + document.querySelectorAll(s).length, 0);
    const regions = {};
    const regionCounts = {};
    const regionSamples = {};
    for (const [id, sel] of Object.entries(regionSelectors)) {
      regions[id] = unionRect(sel);
      regionCounts[id] = countMatches(sel);
    }
    for (const [id, sel] of Object.entries(sampleSelectors)) regionSamples[id] = unionRect(sel);
    const rowIconBox = (side) => {
      const row = document.querySelector('[data-testid="pane-' + side + '-rows"] .row:nth-of-type(2)');
      const icon = row ? row.querySelector('.row__icon') : null;
      if (!row || !icon) return null;
      const rr = row.getBoundingClientRect();
      const ir = icon.getBoundingClientRect();
      return {
        row: [rr.x, rr.y, rr.width, rr.height],
        icon: [ir.x, ir.y, ir.width, ir.height],
        token: getComputedStyle(document.documentElement).getPropertyValue("--row-icon").trim(),
        tag: icon.tagName,
      };
    };
    // Resolve the custom properties through the real cascade: a probe element
    // is attached, measured and removed inside this one synchronous script —
    // no paint can observe it and no product DOM text is touched.
    const probe = document.createElement("div");
    document.body.appendChild(probe);
    const tokens = {};
    for (const name of tokenNames) {
      probe.style.color = "var(--" + name + ")";
      tokens[name] = getComputedStyle(probe).color;
    }
    probe.remove();
    const paneState = (side) => {
      const rows = [...document.querySelectorAll('[data-testid="pane-' + side + '-rows"] .row')];
      return {
        cursor: rows.find((r) => r.classList.contains("row--cursor"))?.getAttribute("aria-label") ?? null,
        selected: rows.filter((r) => r.classList.contains("row--selected")).map((r) => r.getAttribute("aria-label")),
        rows: rows.map((r) => {
          const rr = r.getBoundingClientRect();
          return { label: r.getAttribute("aria-label"), y: rr.y, height: rr.height, classes: r.className };
        }),
      };
    };
    return {
      viewport: [innerWidth, innerHeight],
      dpr: devicePixelRatio,
      theme: document.documentElement.getAttribute("data-theme"),
      density: document.documentElement.getAttribute("data-density") ?? "default",
      iconSize: document.documentElement.getAttribute("data-icon-size") ?? "medium",
      rowHeightToken: getComputedStyle(document.documentElement).getPropertyValue("--row-height").trim(),
      activePane: document.querySelector('.pane[data-active="true"]')?.getAttribute("data-side") ?? null,
      documentOverflow: {
        clientWidth: document.documentElement.clientWidth,
        scrollWidth: document.documentElement.scrollWidth,
      },
      tokens,
      regions,
      regionCounts,
      regionSamples,
      rowIcons: { left: rowIconBox("left"), right: rowIconBox("right") },
      panes: { left: paneState("left"), right: paneState("right") },
    };
  })()`;
}

const OVERLAY_PROPS_SCRIPT = `(() => {
  const overlay = document.querySelector(".shell-overlay");
  if (!overlay) return null;
  const cs = getComputedStyle(overlay);
  const r = overlay.getBoundingClientRect();
  return {
    rect: [r.x, r.y, r.width, r.height],
    borderRadius: cs.borderRadius,
    boxShadow: cs.boxShadow,
    background: cs.backgroundColor,
  };
})()`;

// ---- evidence model ---------------------------------------------------------

/** A like-for-like ink reading, or a stated reason there is none.
 *
 *  The reference median comes from the manifest's recorded probe; the live
 *  median comes from a probe derived to sit at the same place inside the live
 *  region, with the icon column cut out. When no such probe exists the whole
 *  reading is null and `reason` says why — a misleading number is worse than
 *  an absent one. */
interface InkReading {
  threshold: string | null;
  referenceProbe: [number, number, number, number] | null;
  reference: { medianRgb: [number, number, number]; pixelCount: number } | null;
  liveProbe: [number, number, number, number] | null;
  live: { medianRgb: [number, number, number]; pixelCount: number } | null;
  delta: [number, number, number] | null;
  /** Probe placement inside each region, as fractions — equal placement is
   *  what makes the two medians comparable at all. */
  referenceRelative: [number, number, number, number] | null;
  liveRelative: [number, number, number, number] | null;
  coverage: string | null;
  reason: string | null;
  /** What the number is, and what it is not. */
  note: string;
}

interface RegionReading {
  manifestImage: string | null;
  manifestBounds: [number, number, number, number] | null;
  liveRect: [number, number, number, number] | null;
  /** Elements the region's selector union matched (1 for a single-element
   *  region; a union of several rows is recorded, never assumed). */
  liveMatchCount: number | null;
  surface: {
    live: [number, number, number] | null;
    reference: [number, number, number] | null;
    delta: [number, number, number] | null;
  };
  ink: InkReading;
  pitch: { live: number[]; expected: number } | null;
  captures: { render: string | null; reference: string | null; sideBySide: string | null };
  verdict: RegionVerdict;
}

const INK_NOTE =
  "Thresholded ink median over equivalent probe boxes on both sides, using the threshold rule the manifest recorded. It is a like-for-like reading of the same place in each region — not a colour-equality test: the median moves with glyph coverage and antialiasing as much as with the text colour, and the two probes hold different words. The text roles themselves are pinned against the reference measurements by the token assertions in this spec and by refreshTokens.test.ts.";

const NO_INK = (reason: string): InkReading => ({
  threshold: null,
  referenceProbe: null,
  reference: null,
  liveProbe: null,
  live: null,
  delta: null,
  referenceRelative: null,
  liveRelative: null,
  coverage: null,
  reason,
  note: INK_NOTE,
});

interface RegionsFile {
  status: string;
  surfaceTolerance: number;
  themes: Record<
    string,
    {
      captures: Record<string, string>;
      regions: Record<string, RegionReading>;
      states?: Record<string, unknown>;
    }
  >;
  densities: Record<
    string,
    { expectedPitch: number; livePitches: number[]; capture: string; verdict: RegionVerdict }
  >;
  overflow: Record<string, { measured: unknown; verdict: RegionVerdict }>;
  /** sha256 of each reference PNG checked against the manifest before any
   *  comparison ran (desktop-visual-fidelity § Reference integrity). */
  referenceIntegrity: Record<string, { expected: string; actual: string; verified: boolean }>;
  /** The six disclosed contrast corrections, each compared as a region-shaped
   *  reading: live cascade vs the value tokens.css declares, recorded against
   *  the reference measurement it deliberately departs from. */
  corrections: Record<string, unknown>;
  /** Icon box, scale and alignment (VISUAL-CONTRACT correction 8). */
  iconBoxes: Record<string, unknown>;
  /** Measured type behaviour that a size choice is justified by. */
  typography: Record<string, unknown>;
  /** Readings this run did NOT produce and inherited from a regions.json a
   *  previous (failed, worker-restarted) run left on disk. Empty is the
   *  normal case; a non-empty list is the reader's warning that part of the
   *  artifact is older than the rest. */
  carriedOverFromPreviousRun: string[];
}

const regionsFile: RegionsFile = {
  status:
    "foundation region evidence (task 4.3): per-region reference/render crops with surface, ink, pitch and geometry readings; verdicts match | corrected | deferred:<change> | supplemental; no fail verdict is acceptable",
  surfaceTolerance: SURFACE_TOLERANCE,
  themes: {},
  densities: {},
  overflow: {},
  referenceIntegrity: {},
  corrections: {},
  iconBoxes: {},
  typography: {},
  carriedOverFromPreviousRun: [],
};

async function flushRegions(): Promise<void> {
  // Playwright restarts the worker (fresh module state) after a failed test;
  // merge with whatever an earlier worker already wrote so evidence
  // accumulates on disk instead of being clobbered. In-memory (this run's)
  // readings always win over disk.
  let existing: RegionsFile | null = null;
  try {
    existing = JSON.parse(await readFile(join(FOUNDATION_DIR, "regions.json"), "utf8"));
  } catch {
    // first write
  }
  if (existing) {
    const carried: string[] = [];
    const keep = <T,>(bucket: Record<string, T>, key: string, label: string, value: T): void => {
      if (bucket[key] !== undefined) return;
      bucket[key] = value;
      carried.push(label);
    };
    for (const [theme, entry] of Object.entries(existing.themes)) {
      const current = (regionsFile.themes[theme] ??= { captures: {}, regions: {} });
      for (const [capture, value] of Object.entries(entry.captures)) {
        current.captures[capture] ??= value;
      }
      for (const [id, reading] of Object.entries(entry.regions)) {
        keep(current.regions, id, `themes.${theme}.regions.${id}`, reading);
      }
      current.states = { ...(entry.states ?? {}), ...(current.states ?? {}) };
    }
    for (const [density, entry] of Object.entries(existing.densities)) {
      keep(regionsFile.densities, density, `densities.${density}`, entry);
    }
    for (const [size, entry] of Object.entries(existing.overflow)) {
      keep(regionsFile.overflow, size, `overflow.${size}`, entry);
    }
    for (const [file, entry] of Object.entries(existing.referenceIntegrity ?? {})) {
      keep(regionsFile.referenceIntegrity, file, `referenceIntegrity.${file}`, entry);
    }
    for (const [id, entry] of Object.entries(existing.corrections ?? {})) {
      keep(regionsFile.corrections, id, `corrections.${id}`, entry);
    }
    for (const [id, entry] of Object.entries(existing.iconBoxes ?? {})) {
      keep(regionsFile.iconBoxes, id, `iconBoxes.${id}`, entry);
    }
    for (const [id, entry] of Object.entries(existing.typography ?? {})) {
      keep(regionsFile.typography, id, `typography.${id}`, entry);
    }
    regionsFile.carriedOverFromPreviousRun = carried.sort();
  }
  await writeEvidenceJson("foundation/regions.json", regionsFile);
}

// ---- reference images -------------------------------------------------------

const referenceImages = new Map<string, RgbaImage>();
let manifest: ReferenceManifest;

async function referenceImage(file: string): Promise<RgbaImage> {
  let image = referenceImages.get(file);
  if (!image) {
    image = await decodePng(join(DESIGN_DIR, file));
    referenceImages.set(file, image);
  }
  return image;
}

/** The reference's own text ink median for a region, measured from the
 *  reference raster with the manifest's recorded threshold rule. */
async function referenceInkMedian(
  file: string,
  id: string,
): Promise<[number, number, number]> {
  const region = manifestRegion(manifest, file, id);
  const measurement = region.textInkMeasurement;
  if (!measurement) throw new Error(`${file}#${id} has no ink measurement`);
  const image = await referenceImage(file);
  const crop = cropRegion(image, roundBounds(measurement.bounds));
  const stats = inkStats(crop, parseInkThreshold(measurement.threshold));
  if (!stats) throw new Error(`${file}#${id} ink probe found no ink`);
  return stats.medianRgb;
}

// ---- region recording -------------------------------------------------------

/**
 * Like-for-like text ink: the manifest's recorded probe against a probe that
 * sits at the same place inside the live region.
 *
 * The manifest records `textProbeBounds` (the box that was thresholded) and
 * `textInkMeasurement.bounds` (the tight bounds of the ink it found inside
 * it). Thresholding either box selects exactly the same pixels, so the probe
 * box is used on both sides and the SAME recorded rule does the selecting —
 * no threshold is chosen here.
 */
function measureInk(args: {
  manifestReg: ManifestRegion | null;
  reference: RgbaImage | null;
  render: RgbaImage;
  liveRect: RegionBounds | null;
  iconRight: number | null;
}): InkReading {
  const reg = args.manifestReg;
  if (!reg || !args.reference) {
    return NO_INK("no reference image or manifest region for this capture");
  }
  const measurement = reg.textInkMeasurement;
  if (!measurement) return NO_INK("the manifest records no text ink measurement for this region");
  const rule = parseInkThreshold(measurement.threshold);
  const probeBounds = reg.textProbeBounds ?? measurement.bounds;
  const referenceStats = inkStats(cropRegion(args.reference, roundBounds(probeBounds)), rule);
  const base: InkReading = {
    ...NO_INK(""),
    threshold: measurement.threshold,
    referenceProbe: [...probeBounds] as [number, number, number, number],
    reference: referenceStats
      ? { medianRgb: referenceStats.medianRgb, pixelCount: referenceStats.pixelCount }
      : null,
    referenceRelative: relativeRect(reg.bounds, probeBounds),
    reason: null,
  };
  if (!referenceStats) {
    return { ...base, reason: "the manifest probe finds no ink in the reference crop" };
  }
  if (!args.liveRect) {
    return { ...base, reason: "no live counterpart to probe" };
  }
  const live: [number, number, number, number] = [
    args.liveRect.x,
    args.liveRect.y,
    args.liveRect.width,
    args.liveRect.height,
  ];
  const derived = deriveInkProbe({
    referenceBounds: reg.bounds,
    referenceProbeBounds: probeBounds,
    liveRect: live,
    excludeLeftOfX: args.iconRight,
  });
  if (!derived.ok) return { ...base, reason: derived.reason };
  const liveProbe = roundBounds(derived.probe.rect);
  const liveStats = inkStats(cropRegion(args.render, liveProbe), rule);
  if (!liveStats) {
    return {
      ...base,
      liveProbe: derived.probe.rect,
      liveRelative: derived.probe.liveRelative,
      coverage: derived.probe.coverage,
      reason: "the derived probe finds no ink in the render crop at this region",
    };
  }
  return {
    ...base,
    liveProbe: derived.probe.rect,
    liveRelative: derived.probe.liveRelative,
    live: { medianRgb: liveStats.medianRgb, pixelCount: liveStats.pixelCount },
    delta: channelDelta(liveStats.medianRgb, referenceStats.medianRgb),
    coverage: derived.probe.coverage,
    reason: null,
  };
}

async function recordRegions(args: {
  themeKey: "daylight" | "night";
  manifestFile: string | null;
  capturePath: string;
  captureRel: string;
  rects: Record<string, [number, number, number, number] | null>;
  counts?: Record<string, number>;
  samples: Record<string, [number, number, number, number] | null>;
  defs: Record<string, LiveRegionDef>;
  /** Live icon-column right edge per pane; the ink probe is cut to start
   *  after it so host icon artwork is never averaged into "text ink". */
  iconRight?: Record<string, number | null>;
  keyPrefix?: string;
  /** Restrict recording to these manifest ids (state-specific captures). */
  only?: string[];
  supplementalReason?: string;
}): Promise<void> {
  const prefix = args.keyPrefix ?? "";
  const render = await decodePng(args.capturePath);
  const reference = args.manifestFile ? await referenceImage(args.manifestFile) : null;
  const theme = (regionsFile.themes[args.themeKey] ??= { captures: {}, regions: {} });
  theme.captures[args.captureRel] = args.captureRel;

  let ids = args.manifestFile
    ? manifestRegions(manifest, args.manifestFile).map((r) => r.id)
    : Object.keys(args.defs);
  if (args.only) ids = ids.filter((id) => args.only!.includes(id));
  for (const id of ids) {
    const def = args.defs[id] ?? { selectors: [] };
    const key = prefix + id;
    const manifestReg = args.manifestFile
      ? manifestRegion(manifest, args.manifestFile, id)
      : null;
    const liveRaw = args.rects[id] ?? null;
    const liveRect = liveRaw ? roundBounds(liveRaw) : null;

    // Skip regions that simply are not in this state (e.g. no selection yet)
    // and carry no deferral — another state records them.
    if (liveRect === null && !def.deferral && !args.supplementalReason) continue;

    const dir = join("foundation", args.themeKey);
    const base = `${dir}/${evidenceFileSlug(key)}`;
    let renderCropPath: string | null = null;
    let sideBySidePath: string | null = null;
    let liveSurface: [number, number, number] | null = null;

    let referenceCrop: RgbaImage | null = null;
    if (reference && manifestReg) {
      referenceCrop = cropRegion(reference, roundBounds(manifestReg.bounds));
      await encodePng(referenceCrop, join(EVIDENCE_DIR, `${base}-reference.png`));
    }

    if (liveRect) {
      const renderCrop = cropRegion(render, liveRect);
      renderCropPath = `${base}-render.png`;
      await encodePng(renderCrop, join(EVIDENCE_DIR, renderCropPath));
      if (referenceCrop) {
        sideBySidePath = `${base}-side-by-side.png`;
        await encodePng(sideBySide(renderCrop, referenceCrop), join(EVIDENCE_DIR, sideBySidePath));
      }
      const sampleRaw = args.samples[id] ?? liveRaw;
      const sampleRect = sampleRaw ? roundBounds(sampleRaw) : liveRect;
      liveSurface = sampleStats(cropRegion(render, sampleRect)).medianRgb;
    }

    const referenceSurface = manifestReg ? manifestReg.surfaceSample.medianRgb : null;
    const delta =
      liveSurface && referenceSurface ? channelDelta(liveSurface, referenceSurface) : null;

    const ink = measureInk({
      manifestReg,
      reference,
      render,
      liveRect,
      iconRight: def.iconColumn ? (args.iconRight?.[def.iconColumn] ?? null) : null,
    });

    const verdict = verdictForRegion({
      surfaceDelta: delta,
      tolerance: SURFACE_TOLERANCE,
      pitch: null,
      deferral: def.deferral ?? null,
      correction: null,
      supplemental: args.supplementalReason ?? null,
    });

    theme.regions[key] = {
      manifestImage: args.manifestFile,
      manifestBounds: manifestReg ? manifestReg.bounds : null,
      liveRect: liveRect ? [liveRect.x, liveRect.y, liveRect.width, liveRect.height] : null,
      liveMatchCount: args.counts?.[id] ?? null,
      surface: { live: liveSurface, reference: referenceSurface, delta },
      ink,
      pitch: null,
      captures: {
        render: renderCropPath,
        reference: referenceCrop ? `${base}-reference.png` : null,
        sideBySide: sideBySidePath,
      },
      verdict,
    };
  }
}

/** The rows block is not a manifest region: its reference crop is derived in
 *  code from the manifest's row bounds extended to four approved-grid rows,
 *  and its verdict is gated on the exact row pitch. */
async function recordRowsBlock(args: {
  themeKey: "daylight" | "night";
  manifestFile: string;
  side: "left" | "right";
  capturePath: string;
  rowsTop: number;
  rowsLeft: number;
  rowsWidth: number;
  diffs: number[];
  expectedPitch: number;
}): Promise<void> {
  const theme = regionsFile.themes[args.themeKey]!;
  const id = `${args.side}-rows-block`;
  const render = await decodePng(args.capturePath);
  const reference = await referenceImage(args.manifestFile);
  const ordinary = manifestRegion(manifest, args.manifestFile, `${args.side}-ordinary-row`);

  const height = args.expectedPitch * 4;
  const liveBounds = roundBounds([args.rowsLeft, args.rowsTop, args.rowsWidth, height]);
  const renderCrop = cropRegion(render, liveBounds);
  // Derived, not invented: the reference's ordinary-row origin extended to
  // four rows of the user-approved grid (the source pitches are normalized —
  // reference-manifest.json mapping).
  const referenceBounds = roundBounds([
    ordinary.bounds[0],
    ordinary.bounds[1],
    ordinary.bounds[2],
    height,
  ]);
  const referenceCrop = cropRegion(reference, referenceBounds);

  const base = join("foundation", args.themeKey, evidenceFileSlug(id));
  await encodePng(renderCrop, join(EVIDENCE_DIR, `${base}-render.png`));
  await encodePng(referenceCrop, join(EVIDENCE_DIR, `${base}-reference.png`));
  await encodePng(sideBySide(renderCrop, referenceCrop), join(EVIDENCE_DIR, `${base}-side-by-side.png`));

  const liveSurface = sampleStats(renderCrop).medianRgb;
  const delta = channelDelta(liveSurface, ordinary.surfaceSample.medianRgb);
  const verdict = verdictForRegion({
    surfaceDelta: delta,
    tolerance: SURFACE_TOLERANCE,
    pitch: { live: args.diffs.every((d) => d === args.expectedPitch) ? args.expectedPitch : args.diffs[0]!, expected: args.expectedPitch },
    deferral: null,
    correction: null,
    supplemental: null,
  });
  theme.regions[id] = {
    manifestImage: args.manifestFile,
    manifestBounds: [referenceBounds.x, referenceBounds.y, referenceBounds.width, referenceBounds.height],
    liveRect: [liveBounds.x, liveBounds.y, liveBounds.width, liveBounds.height],
    liveMatchCount: null,
    surface: { live: liveSurface, reference: ordinary.surfaceSample.medianRgb, delta },
    ink: NO_INK(
      "the rows block is a derived four-row crop, not a manifest region; its text ink is measured per row in the single-row regions",
    ),
    pitch: { live: args.diffs, expected: args.expectedPitch },
    captures: {
      render: `${base}-render.png`,
      reference: `${base}-reference.png`,
      sideBySide: `${base}-side-by-side.png`,
    },
    verdict,
  };
}

/**
 * Icon box, scale and alignment (VISUAL-CONTRACT correction 8).
 *
 * The live box is the row icon's DOM rect; the reference box is the drawn
 * extent inside the same row's icon column, measured with the manifest's own
 * calibrated channel tolerance. The GLYPH is not compared — the host icon
 * theme is Mint-Y-Sand where the reference's is a blue set, and correction 8
 * makes that a disclosed host difference. The BOX is compared, because the
 * box is the foundation's row geometry.
 */
async function recordIconBox(args: {
  themeKey: "daylight" | "night";
  manifestFile: string;
  side: "left" | "right";
  capturePath: string;
  live: { row: [number, number, number, number]; icon: [number, number, number, number]; token: string; tag: string };
  rowHeight: number;
}): Promise<void> {
  const id = `${args.themeKey}/${args.side}-ordinary-row:icon-box`;
  const region = manifestRegion(manifest, args.manifestFile, `${args.side}-ordinary-row`);
  const probe = region.textProbeBounds;
  if (!probe) {
    regionsFile.iconBoxes[id] = {
      verdict: {
        kind: "limit",
        reason: "the manifest records no text probe for this row, so the icon column has no measured right edge",
      } satisfies RegionVerdict,
    };
    return;
  }
  const bandWidth = probe[0] - region.bounds[0];
  const reference = await referenceImage(args.manifestFile);
  const band = roundBounds([region.bounds[0], region.bounds[1], bandWidth, region.bounds[3]]);
  const extent = drawnIconExtent(
    cropRegion(reference, band),
    region.surfaceSample.medianRgb,
    manifest.colorTolerance.maxChannelDelta,
  );
  const liveIcon = args.live.icon;
  const liveRow = args.live.row;
  const liveReading = {
    box: liveIcon,
    token: args.live.token,
    element: args.live.tag,
    widthOverRowHeight: Number((liveIcon[2] / args.rowHeight).toFixed(3)),
    heightOverRowHeight: Number((liveIcon[3] / args.rowHeight).toFixed(3)),
    leftInsetFromRow: Number((liveIcon[0] - liveRow[0]).toFixed(2)),
    verticalCentreOffset: Number(
      (liveIcon[1] + liveIcon[3] / 2 - (liveRow[1] + liveRow[3] / 2)).toFixed(2),
    ),
  };
  if (!extent.ok) {
    regionsFile.iconBoxes[id] = {
      live: liveReading,
      referenceBand: [band.x, band.y, band.width, band.height],
      reference: null,
      verdict: {
        kind: "limit",
        reason: `the reference icon extent is not measurable here: ${extent.reason}`,
      } satisfies RegionVerdict,
    };
    return;
  }
  const refBox: [number, number, number, number] = [
    band.x + extent.bounds[0],
    band.y + extent.bounds[1],
    extent.bounds[2],
    extent.bounds[3],
  ];
  const referenceReading = {
    box: refBox,
    drawnPixels: extent.pixelCount,
    rowRuleScanlinesExcluded: extent.ruleRows,
    widthOverRowHeight: Number((refBox[2] / region.bounds[3]).toFixed(3)),
    heightOverRowHeight: Number((refBox[3] / region.bounds[3]).toFixed(3)),
    leftInsetFromRow: refBox[0] - region.bounds[0],
    verticalCentreOffset: Number(
      (refBox[1] + refBox[3] / 2 - (region.bounds[1] + region.bounds[3] / 2)).toFixed(2),
    ),
  };
  const sizeDelta = [
    Number((liveIcon[2] - refBox[2]).toFixed(2)),
    Number((liveIcon[3] - refBox[3]).toFixed(2)),
  ];
  const alignmentDelta = {
    leftInset: Number((liveReading.leftInsetFromRow - referenceReading.leftInsetFromRow).toFixed(2)),
    verticalCentre: Number(
      (liveReading.verticalCentreOffset - referenceReading.verticalCentreOffset).toFixed(2),
    ),
  };
  // Pane redesign ships medium at 16px on the 27px default row.
  // Remaining size delta, if any, is a measured limit — not an unauthorized
  // axis change.
  const withinOnePixel = Math.abs(sizeDelta[0]!) <= 1 && Math.abs(sizeDelta[1]!) <= 1;
  regionsFile.iconBoxes[id] = {
    capture: args.capturePath.slice(args.capturePath.indexOf("foundation/")),
    referenceBand: [band.x, band.y, band.width, band.height],
    bandRule: `pixels differing from the region surface by more than the manifest's calibrated ${manifest.colorTolerance.maxChannelDelta}/255 tolerance; full-width row rules excluded`,
    live: liveReading,
    reference: referenceReading,
    sizeDelta,
    alignmentDelta,
    glyphArtwork:
      "not compared: the host icon theme is Mint-Y-Sand (tan folders) where the reference draws a blue set — enumerated correction 8, disclosed rather than measured",
    verdict: (withinOnePixel
      ? {
          kind: "match",
          reason: `icon box ${liveIcon[2]}x${liveIcon[3]}px matches the reference's drawn extent ${refBox[2]}x${refBox[3]}px within 1px, alignment Δ ${JSON.stringify(alignmentDelta)}`,
        }
      : {
          kind: "limit",
          reason:
            `icon box ${liveIcon[2]}x${liveIcon[3]}px (--row-icon ${args.live.token}, ${liveReading.widthOverRowHeight} of the ${args.rowHeight}px row) against the reference's drawn extent ` +
            `${refBox[2]}x${refBox[3]}px (${referenceReading.widthOverRowHeight} of its ${region.bounds[3]}px row); left inset Δ ${alignmentDelta.leftInset}px, vertical centre Δ ${alignmentDelta.verticalCentre}px. ` +
            "workspace-pane-redesign ships medium at 16px; remaining box delta is a measured limit",
        }) satisfies RegionVerdict,
  };
}

/**
 * The six disclosed contrast corrections as measured readings.
 *
 * Each one is a colour this change ships deliberately different from the
 * reference measurement. Recording them as region-shaped readings is what
 * makes `corrected` a real verdict rather than a kind nothing produces: the
 * live cascade is still gated against the value `tokens.css` declares (a
 * drifted token fails), and the departure from the reference is stated with
 * both numbers instead of turning up somewhere else as an unexplained delta.
 */
function recordCorrections(args: {
  themeKey: "daylight" | "night";
  tokens: Record<string, string>;
  declared: Record<string, string>;
  /** Live computed colour drawn by the product for this role, when a region
   *  in this capture actually draws it. */
  drawn?: Record<string, string | null>;
}): void {
  for (const id of DISCLOSED_CORRECTIONS) {
    const [theme, role] = id.split(":") as [string, string];
    if (theme !== args.themeKey) continue;
    const record = correctionRecord(manifest, id);
    const declaredValue = args.declared[role];
    if (!declaredValue) throw new Error(`tokens.css does not declare --${role} for ${theme}`);
    const live = parseCssColor(args.tokens[role]!);
    const shipped = parseCssColor(declaredValue);
    const deltaVsShipped = channelDelta(live, shipped);
    const drawnValue = args.drawn?.[role] ?? null;
    const verdict = verdictForRegion({
      surfaceDelta: deltaVsShipped,
      tolerance: TOKEN_ROUNDTRIP,
      pitch: null,
      deferral: null,
      correction: id,
      correctionDetail:
        `the reference measures ${record.measuredSrgb.join(",")} at ${record.measuredRatio}:1, under its floor; ` +
        `shipped ${record.shipped} → ${record.srgb.join(",")} (Δ from the reference measurement [${channelDelta(shipped, record.measuredSrgb).join(",")}])`,
      supplemental: null,
    });
    regionsFile.corrections[id] = {
      role,
      theme,
      liveResolved: live,
      shippedDeclared: shipped,
      deltaVsShipped,
      referenceMeasured: record.measuredSrgb,
      deltaVsReferenceMeasurement: channelDelta(live, record.measuredSrgb),
      measuredRatio: record.measuredRatio,
      shippedRatios: record.ratios,
      drawnByProduct: drawnValue,
      verdict,
    };
  }
}

// ---- shared live state ------------------------------------------------------

let desktop: RunningDesktop | undefined;
let fixture: VisualReferenceFixture | undefined;
let tokensCss: string;

/**
 * A region flagged `singleElement` must have matched exactly one element.
 *
 * `unionRect` unions every match, so a selector that quietly addresses more
 * than one element publishes the union's rect — a different box — under the
 * region's name, with a surface, ink, crop and side-by-side to match. That is
 * a wrong measurement that still looks like evidence, so the count is
 * asserted rather than assumed.
 */
function expectSingleElementRegions(
  state: GatheredState,
  defs: Record<string, LiveRegionDef>,
  label: string,
): void {
  for (const [id, def] of Object.entries(defs)) {
    if (!def.singleElement) continue;
    if (state.regions[id] == null) continue;
    expect(
      state.regionCounts[id],
      `${label}/${id}: selector ${JSON.stringify(def.selectors)} matched ${state.regionCounts[id]} elements, so its recorded rect is a union of several boxes, not this region`,
    ).toBe(1);
  }
}

/** Live icon-column right edges, for cutting host artwork out of ink probes. */
function iconRightEdges(state: GatheredState): Record<string, number | null> {
  const edge = (side: "left" | "right"): number | null => {
    const box = state.rowIcons[side];
    return box ? Math.ceil(box.icon[0] + box.icon[2]) : null;
  };
  return { left: edge("left"), right: edge("right") };
}

function assertRowsAtPitch(state: GatheredState, expected: number): number[] {
  expect(state.rowHeightToken).toBe(`${expected}px`);
  const diffs: number[] = [];
  for (const side of ["left", "right"]) {
    const rows = state.panes[side]!.rows;
    expect(rows.length, `${side} pane shows no rows`).toBeGreaterThan(4);
    for (const row of rows) {
      expect(row.height, `${side} row ${row.label} is ${row.height}px, not ${expected}px`).toBe(
        expected,
      );
    }
    for (let i = 1; i < rows.length; i += 1) {
      diffs.push(rows[i]!.y - rows[i - 1]!.y);
    }
  }
  for (const diff of diffs) {
    expect(diff, `row pitch ${diff}px is not the approved ${expected}px`).toBe(expected);
  }
  return diffs;
}

/** The px value of a type step `tokens.css` declares in rem, at the harness's
 *  pinned root font size. Derived from the stylesheet, never typed here. */
function declaredTypeStepPx(selector: string, role: string): string {
  const declared = cssDeclarations(tokensCss, selector)[role];
  expect(declared, `tokens.css does not declare --${role} under ${selector}`).toBeTruthy();
  const match = /^([0-9.]+)rem$/.exec(declared!.trim());
  expect(match, `--${role} is ${declared}, not a rem step this helper can convert`).not.toBeNull();
  return `${Number(match![1]) * 16}px`;
}

/** Assert a resolved token lands within tolerance of a measured median. */
function expectTokenNear(
  tokens: Record<string, string>,
  role: string,
  expected: [number, number, number],
  tolerance: number,
  provenance: string,
): void {
  const resolved = tokens[role];
  expect(resolved, `--${role} did not resolve`).toBeTruthy();
  const rendered = parseCssColor(resolved!);
  const delta = channelDelta(rendered, expected);
  expect(
    Math.max(...delta),
    `--${role} resolves to ${rendered.join(",")} but ${provenance} measures ${expected.join(",")}`,
  ).toBeLessThanOrEqual(tolerance);
}

/** The live cascade must resolve to exactly the value tokens.css declares
 *  (allowing oklch round-trip rounding). Used where the measurement pin for
 *  the role lives in refreshTokens.test.ts. */
function expectDeclaredRole(
  tokens: Record<string, string>,
  declared: Record<string, string>,
  role: string,
): void {
  const declaredValue = declared[role];
  expect(declaredValue, `tokens.css does not declare --${role}`).toBeTruthy();
  expectTokenNear(tokens, role, parseCssColor(declaredValue!), TOKEN_ROUNDTRIP, "tokens.css");
}

/** Corrected roles: the live value must be the one tokens.css declares, and
 *  the declared value must clear the contrast floor on its surfaces. */
function expectCorrectedRole(
  tokens: Record<string, string>,
  declared: Record<string, string>,
  role: string,
  floor: number,
  surfaces: string[],
): void {
  const declaredValue = declared[role];
  expect(declaredValue, `tokens.css does not declare --${role}`).toBeTruthy();
  expectTokenNear(tokens, role, parseCssColor(declaredValue!), TOKEN_ROUNDTRIP, "tokens.css");
  const rendered = parseCssColor(tokens[role]!);
  for (const surface of surfaces) {
    const ratio = contrastRatio(rendered, parseCssColor(tokens[surface]!));
    expect(ratio, `--${role} on --${surface} is ${ratio.toFixed(2)}:1, under ${floor}:1`).toBeGreaterThanOrEqual(floor);
  }
}

interface PalettePage {
  keyboard: { press(key: string): Promise<void>; type(text: string): Promise<void> };
  locator(selector: string, options?: { hasText: string }): unknown;
}

/** The active-pane edge border animates (`border-color` over --motion-med on
 *  .panel__chrome); a capture taken right after an active-pane switch can
 *  catch it mid-flight. Poll the computed color until it settles. */
async function waitForPaneEdgeSettled(page: { evaluate: (script: string) => Promise<unknown> }) {
  let previous: string | undefined;
  await expect(async () => {
    const current = String(
      await page.evaluate(
        `getComputedStyle(document.querySelector('.pane[data-side="left"] .panel__chrome')).borderBottomColor`,
      ),
    );
    const before = previous;
    previous = current;
    expect(before, "pane edge border-color is still transitioning").toBe(current);
  }).toPass({ timeout: 5_000, intervals: [200, 400] });
}

/**
 * Theme switching transitions colours (`--motion-*` on background/color), so
 * a capture taken straight after the tile click catches the palette
 * mid-flight — whole-window amber/brass pixels that differ run to run. Poll a
 * spread of live computed colours until two consecutive reads agree.
 */
async function waitForThemeSettled(page: { evaluate: (script: string) => Promise<unknown> }) {
  let previous: string | undefined;
  await expect(async () => {
    const current = String(
      await page.evaluate(`JSON.stringify((() => {
        const at = (selector, prop) => {
          const el = document.querySelector(selector);
          return el ? getComputedStyle(el)[prop] : null;
        };
        return {
          body: at("body", "backgroundColor"),
          bodyInk: at("body", "color"),
          overlay: at(".shell-overlay", "backgroundColor"),
          overlayInk: at(".shell-overlay", "color"),
          activeRow: at(".shell-overlay__row--active", "backgroundColor"),
          activeRowInk: at(".shell-overlay__row--active", "color"),
          paneEdge: at('.pane[data-side="left"] .panel__chrome', "borderBottomColor"),
          cursorOutline: at(".row--cursor", "outlineColor"),
          selectedFill: at(".row--selected", "backgroundColor"),
          fnbarCap: at(".fnbar__cap", "color"),
        };
      })())`),
    );
    const before = previous;
    previous = current;
    expect(before, "theme colours are still transitioning").toBe(current);
  }).toPass({ timeout: 10_000, intervals: [200, 400] });
}

async function openSettings(page: PalettePage): Promise<void> {
  await page.keyboard.press("Control+P");
  await expect(page.locator(".shell-overlay__filter")).toBeVisible({ timeout: 15_000 });
  await page.keyboard.type("Open Settings");
  await expect(
    page.locator('.shell-overlay__row--active', { hasText: "Open Settings" }),
  ).toBeVisible();
  await page.keyboard.press("Enter");
  await expect(page.locator('[data-testid="appearance-theme-list"]')).toBeVisible({
    timeout: 15_000,
  });
}

async function closeSettings(page: PalettePage): Promise<void> {
  await page.keyboard.press("Escape");
  await expect(page.locator('[data-testid="appearance-theme-list"]')).toBeHidden({
    timeout: 15_000,
  });
}

/**
 * desktop-visual-fidelity § Reference integrity: "WHEN a redesign comparison
 * starts THEN the original image hashes are verified". The manifest declares
 * a sha256 per reference image; nothing compared anything until this ran, so
 * a swapped or re-encoded reference could have been compared against in
 * silence. Verified before the first crop is taken, and recorded.
 */
async function verifyReferenceHashes(): Promise<void> {
  for (const image of manifest.images) {
    const actual = await sha256File(join(DESIGN_DIR, image.file));
    regionsFile.referenceIntegrity[image.file] = {
      expected: image.sha256,
      actual,
      verified: actual === image.sha256,
    };
    expect(
      actual,
      `${image.file} does not hash to the value reference-manifest.json records; the binding reference has changed and no comparison against it is valid`,
    ).toBe(image.sha256);
  }
}

test.beforeAll(async () => {
  manifest = await loadManifest();
  await verifyReferenceHashes();
  tokensCss = await readFile(TOKENS_CSS_PATH, "utf8");
  await mkdir(join(FOUNDATION_DIR, "daylight"), { recursive: true });
  await mkdir(join(FOUNDATION_DIR, "night"), { recursive: true });
  fixture = await createVisualReferenceFixture({ theme: "light", isolationDir: FIXED_ISOLATION });
  desktop = await startDesktopWithFixture(fixture, 60_000, CHILD_ENV);
});

test.afterAll(async () => {
  await flushRegions();
  if (desktop) {
    await stopDesktop(desktop.process);
    // The fixed isolation dir is wiped at the next run's fixture creation.
  }
});

test.describe("foundation region evidence", () => {
  test.use({ mode: "tauri" });

  test("pins the Daylight base state, verifies the binary, and records Daylight region evidence", async ({
    tauriPage,
  }) => {
    test.setTimeout(240_000);
    if (!desktop || !fixture) throw new Error("desktop did not start");

    const page = await tauriPage.waitForWindow((w) => w.label === "main" || w.visible, {
      timeout: 30_000,
    });
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    // Pin navigation through real product input: project on the left, backup
    // on the right, cursor on the first project row, no selection.
    const leftRow = (name: string) =>
      page.getByTestId("pane-left-rows").locator(`.row[aria-label=${JSON.stringify(name)}]`).first();
    const rightRow = (name: string) =>
      page.getByTestId("pane-right-rows").locator(`.row[aria-label=${JSON.stringify(name)}]`).first();

    await leftRow("project").click();
    await expect(leftRow("project")).toHaveClass(/row--cursor/, { timeout: 10_000 });
    await leftRow("project").dblclick();
    await expect(page.getByTestId("pane-left-breadcrumbs")).toContainText("project", {
      timeout: 10_000,
    });
    await expect(page.getByTestId("pane-left-rows").locator(".row:not(.row--parent)")).toHaveCount(
      fixture.projectEntries.length,
      { timeout: 15_000 },
    );
    await rightRow("backup").click();
    await expect(rightRow("backup")).toHaveClass(/row--cursor/, { timeout: 10_000 });
    await rightRow("backup").dblclick();
    await expect(page.getByTestId("pane-right-breadcrumbs")).toContainText("backup", {
      timeout: 10_000,
    });
    await expect(page.getByTestId("pane-right-rows").locator(".row:not(.row--parent)")).toHaveCount(
      fixture.backupEntries.length,
      { timeout: 15_000 },
    );
    const firstProjectRow = leftRow(fixture.projectEntries[0]!.name);
    await firstProjectRow.click();
    await expect(firstProjectRow).toHaveClass(/row--cursor/, { timeout: 10_000 });
    await expect(page.locator('.pane[data-side="left"][data-active="true"]')).toBeVisible({
      timeout: 10_000,
    });
    await waitForIconsSettled(page);

    const state = (await page.evaluate(gatherScript(WORKSPACE_DEFS))) as GatheredState;

    // --- pinned state -----------------------------------------------------
    expect(state.theme).toBe("light");
    expect(state.density).toBe("default");
    expect(state.iconSize).toBe("medium");
    expect(state.activePane).toBe("left");
    expect(state.panes.left.cursor).toBe(fixture.projectEntries[0]!.name);
    expect(state.panes.right.cursor).toBe(fixture.backupEntries[0]!.name);
    expect(state.panes.left.selected).toEqual([]);
    expect(state.panes.right.selected).toEqual([]);
    expect(state.panes.left.rows.map((r) => r.label)).toEqual(fixture.projectEntries.map((e) => e.name));
    expect(state.viewport).toEqual([1280, 800]);
    expect(state.dpr).toBe(1);

    expectSingleElementRegions(state, WORKSPACE_DEFS, "daylight");

    const defaultPitch = manifest.mapping.densityCssPx.default;
    const diffs = assertRowsAtPitch(state, defaultPitch);

    // --- token measurements against the manifest (Daylight) ---------------
    expectTokenNear(
      state.tokens,
      "surface-base",
      manifestRegion(manifest, "daylight-workspace.png", "left-ordinary-row").surfaceSample.medianRgb,
      SURFACE_TOLERANCE,
      "the reference listing",
    );
    expectTokenNear(
      state.tokens,
      "surface-raised",
      manifestRegion(manifest, "daylight-workspace.png", "toolbar").surfaceSample.medianRgb,
      SURFACE_TOLERANCE,
      "the reference toolbar",
    );
    expectTokenNear(
      state.tokens,
      "selection-bg",
      manifestRegion(manifest, "daylight-workspace.png", "left-selected-row").surfaceSample.medianRgb,
      SURFACE_TOLERANCE,
      "the reference selected rows",
    );
    expectTokenNear(
      state.tokens,
      "action",
      manifestRegion(manifest, "appearance-settings.png", "done").surfaceSample.medianRgb,
      SURFACE_TOLERANCE,
      "the reference Done button",
    );
    expectTokenNear(
      state.tokens,
      "text-primary",
      await referenceInkMedian("daylight-workspace.png", "left-ordinary-row"),
      SURFACE_TOLERANCE,
      "the reference row-name ink",
    );
    // Corrected roles: asserted against the values tokens.css declares and
    // their contrast floors, not the raw measurement.
    const light = cssDeclarations(tokensCss, ':root[data-theme="light"]');
    expectCorrectedRole(state.tokens, light, "cursor-outline", 3, ["surface-base", "surface-raised"]);
    expectCorrectedRole(state.tokens, light, "accent", 4.5, ["surface-base", "surface-raised", "surface-sunken"]);
    expectCorrectedRole(state.tokens, light, "accent-edge", 3, ["surface-base", "surface-raised"]);
    expectCorrectedRole(state.tokens, light, "danger", 4.5, ["surface-base", "surface-raised", "surface-sunken"]);
    recordCorrections({ themeKey: "daylight", tokens: state.tokens, declared: light });

    // --- fn-bar type: what the size actually does, measured -----------------
    // The bar sits one step under the measured 16px chrome step. The recorded
    // reason for that has to be something the captures agree with, so the
    // real webview is asked directly at every candidate step.
    const fnBarType = (await page.evaluate(`(() => {
      const bar = document.querySelector(".fnbar");
      if (!bar) return null;
      const labels = [...bar.querySelectorAll(".fnbar__label")];
      const previous = bar.style.fontSize;
      const at = (size) => {
        bar.style.fontSize = size;
        bar.getBoundingClientRect();
        const per = labels.map((label) => ({
          text: label.textContent,
          visiblePx: label.clientWidth,
          fullPx: label.scrollWidth,
          truncated: label.scrollWidth > label.clientWidth,
        }));
        return {
          size,
          labels: per.length,
          truncated: per.filter((l) => l.truncated).length,
          meanVisibleFraction:
            per.reduce((sum, l) => sum + l.visiblePx / l.fullPx, 0) / per.length,
          barScrollWidth: bar.scrollWidth,
          barClientWidth: bar.clientWidth,
          documentScrollWidth: document.documentElement.scrollWidth,
          documentClientWidth: document.documentElement.clientWidth,
          per,
        };
      };
      const steps = ["12px", "13px", "14px", "15px", "16px"].map(at);
      bar.style.fontSize = previous;
      bar.getBoundingClientRect();
      return {
        shipped: getComputedStyle(bar).fontSize,
        viewportWidth: innerWidth,
        steps,
      };
    })()`)) as {
      shipped: string;
      viewportWidth: number;
      steps: {
        size: string;
        labels: number;
        truncated: number;
        meanVisibleFraction: number;
        barScrollWidth: number;
        barClientWidth: number;
        documentScrollWidth: number;
        documentClientWidth: number;
      }[];
    } | null;
    expect(fnBarType, "the fn bar was not present to measure").not.toBeNull();
    // The shipped bar is the step tokens.css declares, resolved through the
    // real cascade — not a number typed here.
    //
    // `text-chrome`, not `text-sm`. The bar moved onto the chrome step in
    // workspace-shell-redesign, and the user's 2026-09-08 correction then took
    // that step from 16px to 14px. Asserting `text-sm` would now pass by
    // arithmetic coincidence — the two tokens hold the same 14px — while
    // claiming the bar ships at a step it does not name. Name the role the
    // stylesheet actually declares, so the assertion still fails if the bar is
    // moved off it.
    expect(fnBarType!.shipped).toBe(declaredTypeStepPx(":root", "text-chrome"));
    // The recorded justification must be the measured one: if truncation were
    // what the size buys, the step below would show fewer truncated labels.
    const truncationBySize = Object.fromEntries(
      fnBarType!.steps.map((step) => [step.size, step.truncated]),
    );
    const shippedStep = fnBarType!.steps.find((step) => step.size === fnBarType!.shipped)!;
    expect(shippedStep, "the shipped step was not among the measured steps").toBeTruthy();
    for (const step of fnBarType!.steps) {
      // No step overflows the document: the bar's own layout absorbs the
      // difference by ellipsising labels, at every step.
      expect(
        step.documentScrollWidth,
        `fn bar at ${step.size} overflows the document`,
      ).toBeLessThanOrEqual(step.documentClientWidth);
    }
    regionsFile.typography["fn-bar"] = {
      shipped: fnBarType!.shipped,
      declaredToken: "--text-chrome",
      viewportWidth: fnBarType!.viewportWidth,
      truncatedLabelsBySize: truncationBySize,
      steps: fnBarType!.steps,
      finding:
        `${shippedStep.truncated} of ${shippedStep.labels} full registry titles ellipsise at the shipped ${fnBarType!.shipped}, and the same ${shippedStep.truncated} ellipsise at every step from 12px to 16px — ` +
        "truncation here is the full titles sharing a 1280px bar, not the type step. What the step changes is how much of each title survives " +
        `(mean visible ${fnBarType!.steps.map((step) => `${step.size} ${(step.meanVisibleFraction * 100).toFixed(0)}%`).join(", ")}). ` +
        "That trade-off is now historical: workspace-shell-redesign cut the roster to eight ids with SHORT typed labels (View, Copy, New folder — " +
        "fnbar/shortcutRoster.ts SHORTCUT_COMPACT_TITLES), each centred in its own eighth of the bar, so nothing truncates at any step and the full " +
        "registry title survives in each button's aria-label/title. The size is therefore free, and the user's 2026-09-08 correction set it at 14px " +
        "rather than the reference's measured 16px — see design/workspace-refresh/VISUAL-CONTRACT.md.",
      verdict: {
        kind: "corrected",
        correction: "chrome:type-step",
        reason:
          "the reference's 16px shortcut bar is superseded by the user's 2026-09-08 type correction (--text-chrome 16px → 14px, VISUAL-CONTRACT.md); " +
          "the short presentation labels the 16px bar assumed shipped in workspace-shell-redesign, closing the deferral this region used to carry",
      } satisfies RegionVerdict,
    };

    // --- no document-level horizontal overflow at the pinned size ---------
    expect(
      state.documentOverflow.scrollWidth,
      `document scrollWidth ${state.documentOverflow.scrollWidth} exceeds clientWidth ${state.documentOverflow.clientWidth} at 1280x800`,
    ).toBeLessThanOrEqual(state.documentOverflow.clientWidth);
    regionsFile.overflow["1280x800"] = {
      measured: state.documentOverflow,
      verdict: { kind: "match", reason: "no document-level horizontal overflow at 1280x800" },
    };

    // --- the binary under test embeds the current frontend ----------------
    const assetCheck = await verifyBinaryFrontendAssets(desktop.binary);
    for (const asset of assetCheck.assets) {
      expect(
        asset.embeddedInBinary,
        `binary does not embed current ${asset.file} — rebuild quickthorn-desktop after npm run build`,
      ).toBe(true);
    }

    // --- capture + region evidence ----------------------------------------
    const captureRel = "foundation/daylight/workspace-base.png";
    await page.screenshot({ path: join(EVIDENCE_DIR, captureRel), type: "png" });
    await recordRegions({
      themeKey: "daylight",
      manifestFile: "daylight-workspace.png",
      capturePath: join(EVIDENCE_DIR, captureRel),
      captureRel,
      rects: state.regions,
      counts: state.regionCounts,
      samples: state.regionSamples,
      defs: WORKSPACE_DEFS,
      iconRight: iconRightEdges(state),
    });
    for (const side of ["left", "right"] as const) {
      const rows = state.panes[side]!.rows;
      await recordRowsBlock({
        themeKey: "daylight",
        manifestFile: "daylight-workspace.png",
        side,
        capturePath: join(EVIDENCE_DIR, captureRel),
        rowsTop: rows[0]!.y,
        rowsLeft: state.regions[`${side}-ordinary-row`]![0],
        rowsWidth: state.regions[`${side}-ordinary-row`]![2],
        diffs: diffsFor(rows),
        expectedPitch: defaultPitch,
      });
    }
    for (const side of ["left", "right"] as const) {
      const box = state.rowIcons[side];
      expect(box, `${side} pane has no row icon to measure`).not.toBeNull();
      await recordIconBox({
        themeKey: "daylight",
        manifestFile: "daylight-workspace.png",
        side,
        capturePath: captureRel,
        live: box!,
        rowHeight: defaultPitch,
      });
    }

    regionsFile.densities.default = {
      expectedPitch: defaultPitch,
      livePitches: diffs,
      capture: captureRel,
      verdict: { kind: "match", reason: `default density rows at exactly ${defaultPitch}px` },
    };

    // --- environment record -------------------------------------------------
    const environment = await collectEnvironment({
      binaryPath: desktop.binary,
      purpose:
        "Foundation region evidence (task 4.3): real-webview captures of the pinned reference states.",
      childEnv: CHILD_ENV,
    });
    await writeEvidenceJson("foundation/environment.json", {
      ...environment,
      runtime: {
        cssViewport: state.viewport,
        dpr: state.dpr,
        theme: state.theme,
        density: state.density,
        iconSize: state.iconSize,
        rowHeightToken: state.rowHeightToken,
        activePane: state.activePane,
      },
      fixture: {
        isolation: fixture.isolation,
        projectEntries: fixture.projectEntries,
        backupEntries: fixture.backupEntries,
        settings: await readFile(fixture.settingsFile, "utf8"),
      },
      limitations: [
        "Linux/X11 WebKitGTK 2.52.6 only — no Windows/macOS capture is claimed.",
        "DPR 1 only — the harness has no 2x output-scale switch.",
        "1024x768 is reached by resizing the real window through the WM (wmctrl); the harness itself has no resize seam.",
        "System-theme resolution and the neutral Dark tile are not captured here; the reference's additional-themes disclosure is workspace-settings-redesign's.",
        `The fn bar reads at --text-chrome (14px after the 2026-09-08 chrome correction). Measured, not assumed: ${shippedStep.truncated} of the ${shippedStep.labels} roster labels ellipsise at EVERY step from ${fnBarType!.steps[0]!.size} to ${fnBarType!.steps[fnBarType!.steps.length - 1]!.size} at ${fnBarType!.viewportWidth}px and no step overflows the document, so the step does not fix truncation — it only changes how much of each title survives (mean visible ${fnBarType!.steps.map((step) => `${step.size} ${(step.meanVisibleFraction * 100).toFixed(0)}%`).join(", ")}). The reference's 16px bar draws short labels; workspace-shell-redesign shipped them, and the user's correction then set the step at 14px rather than 16. Full table in regions.json \`typography.fn-bar\`.`,
        "Host icon theme is Mint-Y-Sand: folder artwork is tan where the reference's is blue (enumerated correction 8) — glyph artwork is disclosed, not compared.",
        "Icon BOX is compared against the pane-redesign medium size (16px). Remaining delta, if any, is recorded as a measured limit in regions.json `iconBoxes`. Host glyph artwork stays disclosed (enumerated correction 8).",
        "The reference's night left-ordinary row and both Daylight state rows (cursor, selected) cannot yield an isolated icon extent — the cursor outline and the selection fill cross the icon column — so the icon-box comparison is measured on the ordinary rows and recorded as a limit elsewhere.",
        "Job states: the strip is captured idle in every pinned reference state and once more with a REAL copy job held parked on a real filename collision (`activity-real-job`). Paused, conflicted, recovered, failed, indeterminate and multi-job strips are NOT captured here — the acceptance matrix's remaining job states are unverified runtime coverage for workspace-shell-redesign, which owns the strip.",
        "Per-region text ink is compared probe-to-probe, but it is not a colour-equality test: the median moves with glyph coverage and antialiasing, and the two probes hold different words. Regions whose live geometry cannot host an equivalent probe record `ink.live = null` with the reason.",
      ],
    });

    await flushRegions();
  });

  test("captures Daylight cursor+selection and the inactive-pane state", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop || !fixture) throw new Error("desktop did not start");
    const page = await tauriPage.waitForWindow((w) => w.label === "main" || w.visible, {
      timeout: 30_000,
    });

    // The reference shows the cursor on a file row (README.md) with two rows
    // selected (architecture.pdf, benchmarks.csv). Select via real Insert
    // toggles, then move the cursor onto README.md.
    const leftRow = (name: string) =>
      page.getByTestId("pane-left-rows").locator(`.row[aria-label=${JSON.stringify(name)}]`).first();
    await leftRow("architecture.pdf").click();
    await expect(leftRow("architecture.pdf")).toHaveClass(/row--cursor/, { timeout: 10_000 });
    await page.keyboard.press("Insert");
    await expect(leftRow("architecture.pdf")).toHaveClass(/row--selected/, { timeout: 10_000 });
    await expect(leftRow("benchmarks.csv")).toHaveClass(/row--cursor/, { timeout: 10_000 });
    await page.keyboard.press("Insert");
    await expect(leftRow("benchmarks.csv")).toHaveClass(/row--selected/, { timeout: 10_000 });
    for (let i = 0; i < 5; i += 1) await page.keyboard.press("ArrowDown");
    await expect(leftRow("README.md")).toHaveClass(/row--cursor/, { timeout: 10_000 });
    await waitForIconsSettled(page);

    const state = (await page.evaluate(gatherScript(WORKSPACE_DEFS))) as GatheredState;
    expect(state.panes.left.selected.sort()).toEqual(["architecture.pdf", "benchmarks.csv"]);
    expect(state.panes.left.cursor).toBe("README.md");

    // Cursor and selection are different channels: the selected fill is not
    // the cursor outline, and both classes are present in the DOM.
    expect(state.regions["left-selected-row"]).not.toBeNull();
    expect(state.regions["left-cursor-row"]).not.toBeNull();
    const selectionBg = parseCssColor(state.tokens["selection-bg"]!);
    const cursorOutline = parseCssColor(state.tokens["cursor-outline"]!);
    expect(
      Math.max(...channelDelta(selectionBg, cursorOutline)),
      "selected fill and cursor outline must be visually distinct",
    ).toBeGreaterThan(30);

    const captureRel = "foundation/daylight/workspace-selected.png";
    await page.screenshot({ path: join(EVIDENCE_DIR, captureRel), type: "png" });
    await recordRegions({
      themeKey: "daylight",
      manifestFile: "daylight-workspace.png",
      capturePath: join(EVIDENCE_DIR, captureRel),
      captureRel,
      rects: state.regions,
      counts: state.regionCounts,
      samples: state.regionSamples,
      defs: WORKSPACE_DEFS,
      iconRight: iconRightEdges(state),
      only: ["left-cursor-row", "left-selected-row"],
    });

    // Right pane active: the left cursor/selection drop to their inactive
    // roles — captured in both themes as the inactive-state evidence.
    const rightRow = (name: string) =>
      page.getByTestId("pane-right-rows").locator(`.row[aria-label=${JSON.stringify(name)}]`).first();
    await rightRow(fixture.backupEntries[0]!.name).click();
    await expect(page.locator('.pane[data-side="right"][data-active="true"]')).toBeVisible({
      timeout: 10_000,
    });
    const inactive = (await page.evaluate(`(() => {
      const cursor = document.querySelector('.pane[data-side="left"] .row.row--cursor');
      const selected = document.querySelector('.pane[data-side="left"] .row.row--selected');
      return {
        cursorOutline: cursor ? getComputedStyle(cursor).outlineColor : null,
        selectionBg: selected ? getComputedStyle(selected).backgroundColor : null,
      };
    })()`)) as { cursorOutline: string | null; selectionBg: string | null };
    expect(inactive.cursorOutline).not.toBeNull();
    expect(inactive.selectionBg).not.toBeNull();
    expect(
      Math.max(
        ...channelDelta(parseCssColor(inactive.cursorOutline!), parseCssColor(inactive.selectionBg!)),
      ),
      "inactive cursor outline and inactive selection fill must remain distinct",
    ).toBeGreaterThan(10);

    await waitForPaneEdgeSettled(page);
    const rightActiveRel = "foundation/daylight/workspace-right-active.png";
    await page.screenshot({ path: join(EVIDENCE_DIR, rightActiveRel), type: "png" });
    const theme = regionsFile.themes.daylight!;
    theme.states = {
      ...(theme.states ?? {}),
      "right-pane-active": {
        capture: rightActiveRel,
        activePane: "right",
        inactiveCursorOutline: inactive.cursorOutline,
        inactiveSelectionBg: inactive.selectionBg,
        note: "Left pane keeps its cursor (README.md) and two selected rows with the inactive roles while the right pane drives.",
      },
    };

    // Back to the left pane so the dialog opens over the reference state.
    await leftRow("README.md").click();
    await expect(page.locator('.pane[data-side="left"][data-active="true"]')).toBeVisible({
      timeout: 10_000,
    });

    await flushRegions();
  });

  test("captures the Appearance dialog in Daylight with per-region evidence", async ({
    tauriPage,
  }) => {
    test.setTimeout(180_000);
    if (!desktop || !fixture) throw new Error("desktop did not start");
    const page = await tauriPage.waitForWindow((w) => w.label === "main" || w.visible, {
      timeout: 30_000,
    });

    await openSettings(page);
    // Wait out the 200ms entrance animation: the capture must be the settled
    // dialog, so poll until two consecutive geometry reads are identical.
    let previousProps: string | undefined;
    await expect(async () => {
      const current = JSON.stringify(await page.evaluate(OVERLAY_PROPS_SCRIPT));
      const before = previousProps;
      previousProps = current;
      expect(before, "dialog geometry is still moving").toBe(current);
    }).toPass({ timeout: 10_000, intervals: [300, 600] });

    const overlayProps = (await page.evaluate(OVERLAY_PROPS_SCRIPT)) as {
      rect: [number, number, number, number];
      borderRadius: string;
      boxShadow: string;
    } | null;
    expect(overlayProps).not.toBeNull();
    // Derived from the stylesheet: the dialog rounds at the dialog radius the
    // token declares, whatever that value is.
    const rootTokens = cssDeclarations(tokensCss, ":root");
    expect(rootTokens["radius-lg"], "tokens.css does not declare --radius-lg").toBeTruthy();
    expect(overlayProps!.borderRadius).toBe(rootTokens["radius-lg"]!.trim());
    expect(overlayProps!.boxShadow).not.toBe("none");

    const state = (await page.evaluate(gatherScript(APPEARANCE_DEFS))) as GatheredState;
    expectSingleElementRegions(state, APPEARANCE_DEFS, "daylight/appearance");
    // A second, independent check on the same defect: the sidebar is a column
    // of the dialog, so its rect cannot be as wide as the dialog it sits in.
    const sidebarRect = state.regions.sidebar;
    expect(sidebarRect, "the settings sections list was not found").not.toBeNull();
    expect(
      sidebarRect![2],
      `the sidebar rect is ${sidebarRect![2]}px wide against a ${overlayProps!.rect[2]}px dialog — that is the dialog body, not the sidebar`,
    ).toBeLessThan(overlayProps!.rect[2] * 0.6);
    const navigationRect = state.regions.navigation;
    expect(navigationRect, "the active settings section row was not found").not.toBeNull();
    expect(
      navigationRect![2],
      "the active nav row must sit inside the sidebar column",
    ).toBeLessThanOrEqual(sidebarRect![2]);

    // The backdrop has no DOM element: sample the pixels over the left tab
    // strip (raised chrome), outside the dialog — the same surface the
    // manifest's backdrop probe sits over.
    const tabs = (await page.evaluate(`(() => {
      const el = document.querySelector('nav.tabstrip[aria-label="left pane tabs"]');
      if (!el) return null;
      const r = el.getBoundingClientRect();
      return [r.x, r.y, r.width, r.height];
    })()`)) as [number, number, number, number] | null;
    expect(tabs).not.toBeNull();
    const dialogX = overlayProps!.rect[0];
    const sampleX = Math.min(tabs![0] + 220, dialogX - 80);
    expect(sampleX, "backdrop sample box must land outside the dialog").toBeGreaterThan(tabs![0]);
    const rects = { ...state.regions, backdrop: [0, 0, ...state.viewport] as [number, number, number, number] };
    const samples = {
      ...state.regionSamples,
      backdrop: [sampleX, tabs![1] + 6, 60, 20] as [number, number, number, number],
    };

    const captureRel = "foundation/daylight/appearance.png";
    await page.screenshot({ path: join(EVIDENCE_DIR, captureRel), type: "png" });
    await recordRegions({
      themeKey: "daylight",
      manifestFile: "appearance-settings.png",
      capturePath: join(EVIDENCE_DIR, captureRel),
      captureRel,
      rects,
      counts: state.regionCounts,
      samples,
      defs: APPEARANCE_DEFS,
      keyPrefix: "appearance:",
    });

    await flushRegions();
  });

  test("switches to Night Quickthorn through the real tile and records Night evidence", async ({
    tauriPage,
  }) => {
    test.setTimeout(240_000);
    if (!desktop || !fixture) throw new Error("desktop did not start");
    const page = await tauriPage.waitForWindow((w) => w.label === "main" || w.visible, {
      timeout: 30_000,
    });

    // The dialog is still open from the Daylight appearance capture.
    await page.locator('[data-testid="appearance-theme-night-quickthorn"]').click();
    await expect(async () => {
      expect(await page.getAttribute("html", "data-theme")).toBe("night-quickthorn");
    }).toPass({ timeout: 15_000 });
    expect(await readFile(desktop.fixture.settingsFile, "utf8")).toContain('theme = "night-quickthorn"');
    await waitForThemeSettled(page);

    // Night Appearance has no reference image: captured as supplemental
    // coverage, explicitly not a match claim.
    const nightAppearanceState = (await page.evaluate(gatherScript(APPEARANCE_DEFS))) as GatheredState;
    const nightAppearanceRel = "foundation/night/appearance.png";
    await page.screenshot({ path: join(EVIDENCE_DIR, nightAppearanceRel), type: "png" });
    await recordRegions({
      themeKey: "night",
      manifestFile: null,
      capturePath: join(EVIDENCE_DIR, nightAppearanceRel),
      captureRel: nightAppearanceRel,
      rects: nightAppearanceState.regions,
      counts: nightAppearanceState.regionCounts,
      samples: nightAppearanceState.regionSamples,
      defs: APPEARANCE_DEFS,
      keyPrefix: "appearance:",
      supplementalReason:
        "no Night appearance reference exists; supplemental runtime coverage, not a visual match claim",
    });

    await closeSettings(page);
    await waitForIconsSettled(page);
    await waitForThemeSettled(page);

    const state = (await page.evaluate(gatherScript(WORKSPACE_DEFS))) as GatheredState;
    expect(state.theme).toBe("night-quickthorn");
    expect(state.density).toBe("default");
    expect(state.iconSize).toBe("medium");
    // The Daylight selection persists across the theme switch — the same
    // state the Night reference shows (cursor README.md, two selected rows).
    expect(state.panes.left.selected.sort()).toEqual(["architecture.pdf", "benchmarks.csv"]);
    expect(state.panes.left.cursor).toBe("README.md");
    const diffs = assertRowsAtPitch(state, manifest.mapping.densityCssPx.default);

    // Night token measurements against the manifest.
    expectTokenNear(
      state.tokens,
      "surface-base",
      manifestRegion(manifest, "night-workspace.png", "left-ordinary-row").surfaceSample.medianRgb,
      SURFACE_TOLERANCE,
      "the night reference listing",
    );
    expectTokenNear(
      state.tokens,
      "surface-raised",
      manifestRegion(manifest, "night-workspace.png", "shortcuts").surfaceSample.medianRgb,
      SURFACE_TOLERANCE,
      "the night reference shortcut bar",
    );
    expectTokenNear(
      state.tokens,
      "selection-bg",
      manifestRegion(manifest, "night-workspace.png", "left-selected-row").surfaceSample.medianRgb,
      SURFACE_TOLERANCE,
      "the night reference selected rows",
    );
    const night = cssDeclarations(tokensCss, ':root[data-theme="night-quickthorn"]');
    // Night text-primary is pinned to its reference measurement by
    // refreshTokens.test.ts (240,243,246); the manifest's clipped night ink
    // probe reads a few channels lower, so here the live cascade is asserted
    // against the value tokens.css declares.
    expectDeclaredRole(state.tokens, night, "text-primary");
    expectCorrectedRole(state.tokens, night, "cursor-outline", 3, ["surface-base", "surface-raised"]);
    expectCorrectedRole(state.tokens, night, "danger", 4.5, ["surface-base", "surface-raised", "surface-sunken"]);
    expectCorrectedRole(state.tokens, night, "action", 4.5, ["surface-base", "surface-raised", "surface-sunken"]);

    const selectionBg = parseCssColor(state.tokens["selection-bg"]!);
    const cursorOutline = parseCssColor(state.tokens["cursor-outline"]!);
    expect(Math.max(...channelDelta(selectionBg, cursorOutline))).toBeGreaterThan(30);

    expectSingleElementRegions(state, WORKSPACE_DEFS, "night");
    recordCorrections({ themeKey: "night", tokens: state.tokens, declared: night });

    const captureRel = "foundation/night/workspace-selected.png";
    await page.screenshot({ path: join(EVIDENCE_DIR, captureRel), type: "png" });
    await recordRegions({
      themeKey: "night",
      manifestFile: "night-workspace.png",
      capturePath: join(EVIDENCE_DIR, captureRel),
      captureRel,
      rects: state.regions,
      counts: state.regionCounts,
      samples: state.regionSamples,
      defs: WORKSPACE_DEFS,
      iconRight: iconRightEdges(state),
    });
    for (const side of ["left", "right"] as const) {
      const rows = state.panes[side]!.rows;
      await recordRowsBlock({
        themeKey: "night",
        manifestFile: "night-workspace.png",
        side,
        capturePath: join(EVIDENCE_DIR, captureRel),
        rowsTop: rows[0]!.y,
        rowsLeft: state.regions[`${side}-ordinary-row`]![0],
        rowsWidth: state.regions[`${side}-ordinary-row`]![2],
        diffs: diffsFor(rows),
        expectedPitch: manifest.mapping.densityCssPx.default,
      });
    }
    for (const side of ["left", "right"] as const) {
      const box = state.rowIcons[side];
      expect(box, `${side} pane has no row icon to measure`).not.toBeNull();
      await recordIconBox({
        themeKey: "night",
        manifestFile: "night-workspace.png",
        side,
        capturePath: captureRel,
        live: box!,
        rowHeight: manifest.mapping.densityCssPx.default,
      });
    }

    // Night inactive-pane state.
    const rightRow = (name: string) =>
      page.getByTestId("pane-right-rows").locator(`.row[aria-label=${JSON.stringify(name)}]`).first();
    await rightRow(fixture.backupEntries[0]!.name).click();
    await expect(page.locator('.pane[data-side="right"][data-active="true"]')).toBeVisible({
      timeout: 10_000,
    });
    const inactive = (await page.evaluate(`(() => {
      const cursor = document.querySelector('.pane[data-side="left"] .row.row--cursor');
      const selected = document.querySelector('.pane[data-side="left"] .row.row--selected');
      return {
        cursorOutline: cursor ? getComputedStyle(cursor).outlineColor : null,
        selectionBg: selected ? getComputedStyle(selected).backgroundColor : null,
      };
    })()`)) as { cursorOutline: string | null; selectionBg: string | null };
    expect(
      Math.max(
        ...channelDelta(parseCssColor(inactive.cursorOutline!), parseCssColor(inactive.selectionBg!)),
      ),
    ).toBeGreaterThan(10);
    await waitForPaneEdgeSettled(page);
    const rightActiveRel = "foundation/night/workspace-right-active.png";
    await page.screenshot({ path: join(EVIDENCE_DIR, rightActiveRel), type: "png" });
    const theme = regionsFile.themes.night!;
    theme.states = {
      ...(theme.states ?? {}),
      "right-pane-active": {
        capture: rightActiveRel,
        activePane: "right",
        inactiveCursorOutline: inactive.cursorOutline,
        inactiveSelectionBg: inactive.selectionBg,
      },
    };

    await flushRegions();
  });

  test("captures compact and comfortable Daylight densities at their exact pitches", async ({
    tauriPage,
  }) => {
    test.setTimeout(240_000);
    if (!desktop || !fixture) throw new Error("desktop did not start");
    const page = await tauriPage.waitForWindow((w) => w.label === "main" || w.visible, {
      timeout: 30_000,
    });

    // Back to Daylight first: the density captures are Daylight evidence.
    await openSettings(page);
    await page.locator('[data-testid="appearance-theme-light"]').click();
    await expect(async () => {
      expect(await page.getAttribute("html", "data-theme")).toBe("light");
    }).toPass({ timeout: 15_000 });
    await waitForThemeSettled(page);

    for (const density of ["compact", "comfortable"] as const) {
      const expected = manifest.mapping.densityCssPx[density]!;
      await page.locator(`[data-testid="appearance-density-${density}"]`).click();
      await expect(async () => {
        expect(await page.getAttribute("html", "data-density")).toBe(density);
      }).toPass({ timeout: 15_000 });
      expect(await readFile(desktop!.fixture.settingsFile, "utf8")).toContain(
        `density = "${density}"`,
      );
      await closeSettings(page);

      const state = (await page.evaluate(gatherScript(WORKSPACE_DEFS))) as GatheredState;
      const diffs = assertRowsAtPitch(state, expected);
      const captureRel = `foundation/daylight/workspace-${density}.png`;
      await page.screenshot({ path: join(EVIDENCE_DIR, captureRel), type: "png" });
      regionsFile.densities[density] = {
        expectedPitch: expected,
        livePitches: diffs,
        capture: captureRel,
        verdict: { kind: "match", reason: `${density} density rows at exactly ${expected}px` },
      };

      await openSettings(page);
    }

    // Restore the fixture's pinned default for a clean handoff.
    await page.locator('[data-testid="appearance-density-default"]').click();
    // Default density is the ABSENCE of the attribute (tokens.css: absent
    // means the default 27px grid) — the picker removes it.
    await expect(async () => {
      expect(await page.getAttribute("html", "data-density")).toBeNull();
    }).toPass({ timeout: 15_000 });
    await closeSettings(page);
    const restored = (await page.evaluate(gatherScript(WORKSPACE_DEFS))) as GatheredState;
    assertRowsAtPitch(restored, manifest.mapping.densityCssPx.default);

    await flushRegions();
  });

  test("checks document overflow at 1280x800 and, through the WM, at 1024x768", async ({
    tauriPage,
  }) => {
    test.setTimeout(180_000);
    if (!desktop || !fixture) throw new Error("desktop did not start");
    const page = await tauriPage.waitForWindow((w) => w.label === "main" || w.visible, {
      timeout: 30_000,
    });

    const overflow = async () =>
      (await page.evaluate(`(() => ({
        viewport: [innerWidth, innerHeight],
        clientWidth: document.documentElement.clientWidth,
        scrollWidth: document.documentElement.scrollWidth,
      }))()`)) as { viewport: [number, number]; clientWidth: number; scrollWidth: number };

    const before = await overflow();
    expect(before.viewport).toEqual([1280, 800]);
    expect(before.scrollWidth).toBeLessThanOrEqual(before.clientWidth);

    const resizeTo = async (width: number, height: number): Promise<boolean> => {
      let wid: string | null = null;
      try {
        // Match the window by PID (wmctrl -lp), not title: a previous worker's
        // window can still be closing and would win a title match.
        const { stdout } = await execFileAsync("wmctrl", ["-lp"]);
        for (const line of stdout.split("\n")) {
          const parts = line.trim().split(/\s+/);
          if (parts.length >= 5 && parts[2] === String(desktop!.process.pid)) {
            wid = parts[0]!;
            break;
          }
        }
        if (!wid) {
          console.error(`[resize] no window for pid ${desktop!.process.pid}; wmctrl -lp:\n${stdout}`);
          return false;
        }
        await execFileAsync("wmctrl", ["-i", "-r", wid, "-b", "remove,maximized_vert,maximized_horz"]);
        await execFileAsync("wmctrl", ["-i", "-r", wid, "-e", `0,60,60,${width},${height}`]);
      } catch {
        return false;
      }
      const deadline = Date.now() + 10_000;
      while (Date.now() < deadline) {
        const current = (await page.evaluate("[innerWidth, innerHeight]")) as [number, number];
        if (current[0] === width && current[1] === height) return true;
        await new Promise((resolve) => setTimeout(resolve, 250));
      }
      return false;
    };

    const resized = await resizeTo(1024, 768);
    if (!resized) {
      regionsFile.overflow["1024x768"] = {
        measured: null,
        verdict: {
          kind: "limit",
          reason:
            "the harness has no window-resize seam and the WM did not take the 1024x768 request; only the 1280x800 pinned size is verified",
        },
      };
    } else {
      const small = await overflow();
      expect(small.viewport).toEqual([1024, 768]);
      expect(
        small.scrollWidth,
        `document scrollWidth ${small.scrollWidth} exceeds clientWidth ${small.clientWidth} at 1024x768`,
      ).toBeLessThanOrEqual(small.clientWidth);
      const captureRel = "foundation/daylight/workspace-1024x768.png";
      await page.screenshot({ path: join(EVIDENCE_DIR, captureRel), type: "png" });
      regionsFile.overflow["1024x768"] = {
        measured: small,
        verdict: {
          kind: "match",
          reason: "no document-level horizontal overflow at 1024x768 (window resized through the WM)",
        },
      };
      const restored = await resizeTo(1280, 800);
      expect(restored, "the window did not restore to 1280x800").toBe(true);
    }

    await flushRegions();
  });

  test("holds a real copy job at a parked conflict and captures the non-idle activity strip", async ({
    tauriPage,
  }) => {
    test.setTimeout(240_000);
    if (!desktop || !fixture) throw new Error("desktop did not start");
    const page = await tauriPage.waitForWindow((w) => w.label === "main" || w.visible, {
      timeout: 30_000,
    });

    // The reference draws the activity strip mid-copy; every capture above
    // shows it idle, which is the truthful state of an untouched fixture but
    // is not the reference's state. VISUAL-CONTRACT § Deterministic evidence
    // allows exactly two honest routes here, and forbids the third: a real
    // operation held at a deterministic state, or idle plus a separate
    // real-job capture — never a frozen percentage or patched DOM text.
    //
    // This is a real copy of two real fixture files through the shipped
    // command, held by a real filename collision the queue parks on. Nothing
    // about the strip is simulated; the percentage is whatever the copy
    // genuinely reached before the park.
    // The queue walks the plan in item order and parks at the item that
    // collides, so the collision is placed on the LAST item: the first file
    // copies for real, and the strip is held with genuine progress on it
    // rather than at zero.
    const collision = "settings.toml";
    const firstCopied = "architecture.pdf";
    const collidingBytes = Buffer.from("occupied by the backup copy\n", "utf8");
    // Fixture files carry a pinned mtime; so must the two this capture
    // creates, or the Modified column shows the wall clock and the window
    // bytes change every run. Pinning the fixture's own timestamp is the
    // contract's determinism rule, not a mask over a real difference.
    const fixtureMtime = new Date(fixture.backupEntries[0]!.mtimeIso);
    await writeFile(join(fixture.backupDir, collision), collidingBytes);
    await utimes(join(fixture.backupDir, collision), fixtureMtime, fixtureMtime);

    const leftRow = (name: string) =>
      page.getByTestId("pane-left-rows").locator(`.row[aria-label=${JSON.stringify(name)}]`).first();
    await leftRow("apps").click();
    await expect(page.locator('.pane[data-side="left"][data-active="true"]')).toBeVisible({
      timeout: 10_000,
    });

    // Start from a known selection: clear whatever earlier states left, then
    // select the two files by real Insert toggles.
    const selected = async (): Promise<string[]> =>
      (await page.evaluate(`(() => [...document.querySelectorAll('.pane[data-side="left"] .row.row--selected')]
        .map((row) => row.getAttribute("aria-label")))()`)) as string[];
    for (let attempt = 0; attempt < 8; attempt += 1) {
      const current = await selected();
      if (current.length === 0) break;
      for (const name of current) {
        await leftRow(name).click();
        await expect(leftRow(name)).toHaveClass(/row--cursor/, { timeout: 10_000 });
        await page.keyboard.press("Insert");
        // The Tauri shim's `not.toHaveClass(regex)` compares the pattern as a
        // literal string, so absence is polled through the DOM instead.
        await expect(async () => {
          expect(await selected(), `${name} is still selected`).not.toContain(name);
        }).toPass({ timeout: 10_000, intervals: [100, 250] });
      }
    }
    await expect(async () => {
      expect(await selected(), "earlier states left a selection this capture cannot start from").toEqual([]);
    }).toPass({ timeout: 15_000 });
    const copied = [firstCopied, collision];
    for (const name of copied) {
      await leftRow(name).click();
      await expect(leftRow(name)).toHaveClass(/row--cursor/, { timeout: 10_000 });
      await page.keyboard.press("Insert");
      await expect(leftRow(name)).toHaveClass(/row--selected/, { timeout: 10_000 });
    }
    expect((await selected()).sort()).toEqual([...copied].sort());

    // Copy through the shipped command, from the bar the user clicks.
    await page.locator('[data-testid="fnbar-file-copy"]').click();
    await confirmTransferRequest(page);
    await expect(page.getByRole("dialog", { name: "Conflict decision" })).toBeVisible({
      timeout: 30_000,
    });
    // Dismiss ≠ resolve: the job stays parked, so the strip keeps showing a
    // live operation with the card out of the capture.
    await page.locator('.conflict-card__dismiss').click();
    await expect(page.getByRole("dialog", { name: "Conflict decision" })).toHaveCount(0, {
      timeout: 10_000,
    });

    const readJobs = async () => {
      await openQueue(page);
      const jobs = (await page.evaluate(`(() => [...document.querySelectorAll('#job-panel .job-panel__row')].map((row) => ({
        id: row.getAttribute("data-job-id"),
        state: row.getAttribute("data-job-state"),
        title: row.querySelector(".job-panel__title")?.textContent ?? null,
        progress: row.querySelector(".job-panel__progress")?.textContent ?? null,
      })))()`)) as { id: string | null; state: string | null; title: string | null; progress: string | null }[];
      await closeQueue(page);
      return jobs;
    };

    const jobs = await readJobs();
    const parked = jobs.filter((job) => job.state === "AwaitingDecision");
    expect(parked, `no parked copy job; queue was ${JSON.stringify(jobs)}`).toHaveLength(1);
    expect(parked[0]!.title, `parked job title was ${JSON.stringify(parked[0]!.title)}`).toMatch(/copy/i);

    // The copy changes the destination listing, and the right pane refreshes
    // on its own clock: capturing before that settles makes the window bytes
    // (scrollbar thumb) differ run to run. Wait for the listing to stop
    // moving, then record what it settled on.
    const rightPaneRows = async (): Promise<number> =>
      (await page.evaluate(
        `(() => document.querySelectorAll('[data-testid="pane-right-rows"] .row').length)()`,
      )) as number;
    let settledRightRows = -1;
    await expect(async () => {
      const first = await rightPaneRows();
      const second = await rightPaneRows();
      expect(first, "the destination listing is still changing").toBe(second);
      settledRightRows = second;
    }).toPass({ timeout: 20_000, intervals: [400, 800] });
    // Pin the copy's own mtime the same way, then re-read the listing
    // through the pane's real refresh control so the capture shows the
    // pinned value rather than the wall clock.
    await utimes(join(fixture.backupDir, firstCopied), fixtureMtime, fixtureMtime);
    await page.locator('[data-testid="pane-right-refresh"]').click();
    // The refresh control lives in the right pane's chrome, so the active
    // pane can move with the click; the edge border animates when it does.
    // Let it settle and record which pane drives this capture rather than
    // forcing it back.
    await waitForPaneEdgeSettled(page);
    const activePaneForCapture = (await page.evaluate(
      `(() => document.querySelector('.pane[data-active="true"]')?.getAttribute("data-side") ?? null)()`,
    )) as string | null;
    await waitForIconsSettled(page);
    const strip = (await page.evaluate(`(() => {
      const row = document.querySelector('[data-testid="global-activity-row"]');
      if (!row) return null;
      const bar = row.querySelector(".activity-row__bar");
      const rect = row.getBoundingClientRect();
      return {
        rect: [rect.x, rect.y, rect.width, rect.height],
        label: row.querySelector(".activity-row__label")?.textContent ?? null,
        activity: row.getAttribute("data-activity"),
        barWidth: bar ? getComputedStyle(bar).width : null,
        trackWidth: row.querySelector(".activity-row__track")
          ? getComputedStyle(row.querySelector(".activity-row__track")).width
          : null,
      };
    })()`)) as {
      rect: [number, number, number, number];
      label: string | null;
      activity: string | null;
      barWidth: string | null;
      trackWidth: string | null;
    } | null;
    expect(strip, "the activity strip was not present").not.toBeNull();
    // The strip is genuinely showing work, not the idle copy the earlier
    // captures record. An implementation that never reached a real job state
    // fails right here. Close the drawer first (task 8.5 unmounts the band
    // while it is open); idle is `data-activity="idle"`, not the old class.
    expect(strip!.activity, "the activity strip is still in its idle state").not.toBe("idle");
    expect(strip!.label).not.toBe("Queue idle");
    expect(strip!.barWidth, "a running job must draw a progress bar").not.toBeNull();
    expect(
      Number.parseFloat(strip!.barWidth!),
      `the held job shows no progress (${strip!.label}); the first file should have copied before the park`,
    ).toBeGreaterThan(0);
    // The first file really was copied — the progress the strip draws is a
    // filesystem fact, not a rendered number.
    const copiedOnDisk = await readFile(join(fixture.backupDir, firstCopied));
    expect(copiedOnDisk.length, `${firstCopied} was not actually copied`).toBeGreaterThan(0);

    const captureRel = "foundation/daylight/workspace-activity-job.png";
    await page.screenshot({ path: join(EVIDENCE_DIR, captureRel), type: "png" });
    const render = await decodePng(join(EVIDENCE_DIR, captureRel));
    const reference = await referenceImage("daylight-workspace.png");
    const region = manifestRegion(manifest, "daylight-workspace.png", "activity");
    const liveBounds = roundBounds(strip!.rect);
    const renderCrop = cropRegion(render, liveBounds);
    const referenceCrop = cropRegion(reference, roundBounds(region.bounds));
    const base = `foundation/daylight/${evidenceFileSlug("activity-real-job")}`;
    await encodePng(renderCrop, join(EVIDENCE_DIR, `${base}-render.png`));
    await encodePng(referenceCrop, join(EVIDENCE_DIR, `${base}-reference.png`));
    await encodePng(sideBySide(renderCrop, referenceCrop), join(EVIDENCE_DIR, `${base}-side-by-side.png`));

    const liveSurface = sampleStats(renderCrop).medianRgb;
    const delta = channelDelta(liveSurface, region.surfaceSample.medianRgb);
    const theme = (regionsFile.themes.daylight ??= { captures: {}, regions: {} });
    theme.captures[captureRel] = captureRel;
    theme.regions["activity-real-job"] = {
      manifestImage: "daylight-workspace.png",
      manifestBounds: region.bounds,
      liveRect: [liveBounds.x, liveBounds.y, liveBounds.width, liveBounds.height],
      liveMatchCount: 1,
      surface: { live: liveSurface, reference: region.surfaceSample.medianRgb, delta },
      ink: measureInk({
        manifestReg: region,
        reference,
        render,
        liveRect: liveBounds,
        iconRight: null,
      }),
      pitch: null,
      captures: {
        render: `${base}-render.png`,
        reference: `${base}-reference.png`,
        sideBySide: `${base}-side-by-side.png`,
      },
      verdict: verdictForRegion({
        surfaceDelta: delta,
        tolerance: SURFACE_TOLERANCE,
        pitch: null,
        deferral: {
          change: "workspace-shell-redesign",
          gap:
            `a real copy job held parked on a real filename collision reads "${strip!.label}" with a ${strip!.barWidth} bar in a ${strip!.trackWidth} track; ` +
            'the reference draws "Copying 2 files to Backup". workspace-shell-redesign shipped the byte readout and the addressed Pause/Cancel, and compares this strip for real in visual-shell-redesign.spec.ts; what remains is the destination, which JobInfo carries only once a job parks (deferral 02-4-activity-strip). This spec owns the strip surface, type and height, not its composition',
          scope: "PLAN.md:13 (workspace-shell-redesign owns the activity/shortcut bars)",
        },
        correction: null,
        supplemental: null,
      }),
    };
    theme.states = {
      ...(theme.states ?? {}),
      "activity-real-job": {
        capture: captureRel,
        route:
          "VISUAL-CONTRACT § Deterministic evidence, second route: idle is shown in every other capture, and this is a separate real-job capture. The operation is a real copy of two real fixture files through the shipped file.copy command, held by a real destination collision the queue parks on — no frozen percentage, no patched DOM text",
        collidingFile: collision,
        copiedSelection: copied,
        destinationRowsAfterCopy: settledRightRows,
        activePane: activePaneForCapture,
        pinnedTimestamps:
          "both files this capture creates in the destination carry the fixture's pinned mtime, re-read through the pane's own refresh control — so the Modified column shows a fixture value, not the wall clock",
        jobs,
        strip,
        dynamicText:
          "`Queue <n>%` is genuinely dynamic. It is recorded here as measured rather than masked, and the determinism check re-runs the same held state",
      },
    };

    // Leave the queue as it was found: cancel the parked job through its real
    // control, so nothing downstream inherits an active operation.
    await openQueue(page);
    await activateControl(page, '#job-panel .job-panel__row[data-job-state="AwaitingDecision"] [data-action="cancel"]');
    await page.locator("dialog.cancel-operation[open] .shell-overlay__btn--danger").click();
    await closeQueue(page);
    await expect(page.getByTestId("global-activity-row")).toHaveAttribute("data-activity", "idle", {
      timeout: 20_000,
    });

    await flushRegions();
  });

  test("the evidence on disk is complete and no region verdict is a failure", async () => {
    const workspaceIds = manifestRegions(manifest, "daylight-workspace.png").map((r) => r.id);
    const appearanceIds = manifestRegions(manifest, "appearance-settings.png").map((r) => r.id);

    const regionsRaw = await readFile(join(FOUNDATION_DIR, "regions.json"), "utf8");
    const regions = JSON.parse(regionsRaw) as {
      themes: Record<string, { regions: Record<string, RegionReading>; states?: Record<string, unknown> }>;
      densities: Record<string, { expectedPitch: number; verdict: { kind: string } }>;
      overflow: Record<string, { verdict: { kind: string } }>;
      referenceIntegrity: Record<string, { expected: string; actual: string; verified: boolean }>;
      corrections: Record<string, { verdict: { kind: string } }>;
      iconBoxes: Record<string, { verdict: { kind: string } }>;
      typography: Record<string, { verdict: { kind: string } }>;
    };

    // Reference integrity is part of the artifact, not just a runtime check.
    for (const image of manifest.images) {
      const record = regions.referenceIntegrity[image.file];
      expect(record, `${image.file} has no recorded hash verification`).toBeDefined();
      expect(record.verified, `${image.file} hash was not verified`).toBe(true);
      expect(record.actual).toBe(image.sha256);
    }

    // Every disclosed correction is recorded as a measured reading, so the
    // `corrected` verdict names something real instead of being unreachable.
    for (const id of DISCLOSED_CORRECTIONS) {
      const entry = regions.corrections[id];
      expect(entry, `correction ${id} has no recorded reading`).toBeDefined();
      expect(entry.verdict.kind, `correction ${id} did not hold its shipped value`).toBe("corrected");
    }

    for (const theme of ["daylight", "night"]) {
      const themeEntry = regions.themes[theme];
      expect(themeEntry, `regions.json has no ${theme} theme`).toBeDefined();
      for (const id of [...workspaceIds, "left-rows-block", "right-rows-block"]) {
        const entry = themeEntry.regions[id];
        expect(entry, `${theme}/${id} has no reading`).toBeDefined();
        expect(
          entry.verdict.kind,
          `${theme}/${id} verdict failed: ${JSON.stringify(entry.verdict)}`,
        ).not.toBe("fail");
        expect(entry.captures.reference, `${theme}/${id} has no reference crop`).not.toBeNull();
        if (entry.liveRect !== null) {
          expect(entry.captures.render, `${theme}/${id} has no render crop`).not.toBeNull();
          expect(entry.captures.sideBySide, `${theme}/${id} has no side-by-side`).not.toBeNull();
        }
      }
      // Pane-owned row composition is now live: full names, checkboxes, and
      // the measured icon box. A fail still fails; a match is allowed.
      for (const id of [
        "left-ordinary-row",
        "right-ordinary-row",
        "left-cursor-row",
        "left-selected-row",
        "left-rows-block",
        "right-rows-block",
      ]) {
        const entry = themeEntry.regions[id];
        expect(entry, `${theme}/${id} has no reading`).toBeDefined();
        expect(
          entry.verdict.kind,
          `${theme}/${id} verdict failed: ${JSON.stringify(entry.verdict)}`,
        ).not.toBe("fail");
      }
      // The activity strip differs from the reference in content, so it is
      // not a match in either theme.
      expect(
        themeEntry.regions.activity!.verdict.kind,
        `${theme}/activity claims a match while the reference shows a running job`,
      ).not.toBe("match");
    }

    // Every recorded ink reading is like-for-like: a live probe that sits
    // where the manifest's probe sits inside its own region. A live median
    // taken over the whole region rect (different area, different content,
    // icon artwork included) fails both checks below.
    for (const [theme, themeEntry] of Object.entries(regions.themes)) {
      for (const [id, entry] of Object.entries(themeEntry.regions)) {
        if (entry.ink.live === null) {
          expect(
            entry.ink.reason,
            `${theme}/${id} has no live ink and no reason recorded for its absence`,
          ).toBeTruthy();
          continue;
        }
        expect(entry.ink.liveProbe, `${theme}/${id} records live ink with no probe`).not.toBeNull();
        expect(entry.ink.coverage, `${theme}/${id} does not record what its probe covers`).toBeTruthy();
        expect(
          entry.ink.liveProbe,
          `${theme}/${id} probed the whole region rect instead of the manifest's probe box`,
        ).not.toEqual(entry.liveRect);
        const live = entry.ink.liveRelative!;
        const ref = entry.ink.referenceRelative!;
        for (let axis = 0; axis < 4; axis += 1) {
          expect(
            Math.abs(live[axis]! - ref[axis]!),
            `${theme}/${id} ink probe sits at ${JSON.stringify(live)} of its region where the reference probe sits at ${JSON.stringify(ref)} — not a like-for-like comparison`,
          ).toBeLessThanOrEqual(0.05);
        }
      }
    }

    // Icon box, scale and alignment are compared for every row where the
    // reference extent is measurable, and carry a stated limit where it is
    // not (VISUAL-CONTRACT correction 8).
    expect(Object.keys(regions.iconBoxes).length, "no icon-box comparison was recorded").toBeGreaterThanOrEqual(4);
    for (const [id, entry] of Object.entries(regions.iconBoxes)) {
      expect(["match", "limit"], `icon box ${id} has verdict ${entry.verdict.kind}`).toContain(
        entry.verdict.kind,
      );
    }

    // The fn-bar type step is justified by a measurement, not a claim.
    const fnBar = regions.typography["fn-bar"] as unknown as
      | { truncatedLabelsBySize: Record<string, number>; finding: string }
      | undefined;
    expect(fnBar, "no fn-bar type measurement was recorded").toBeDefined();
    expect(Object.keys(fnBar!.truncatedLabelsBySize).length).toBeGreaterThanOrEqual(3);

    // Real, non-idle job coverage exists and is a real held operation.
    const realJob = regions.themes.daylight!.regions["activity-real-job"];
    expect(realJob, "no real-job activity capture was recorded").toBeDefined();
    expect(realJob.verdict.kind).toBe("deferred");
    const realJobState = regions.themes.daylight!.states?.["activity-real-job"] as
      | { strip: { label: string | null; activity: string | null }; jobs: { state: string | null }[] }
      | undefined;
    expect(realJobState, "the real-job state was not recorded").toBeDefined();
    expect(realJobState!.strip.activity).not.toBe("idle");
    expect(realJobState!.jobs.some((job) => job.state === "AwaitingDecision")).toBe(true);

    const daylight = regions.themes.daylight!;
    for (const id of appearanceIds) {
      const entry = daylight.regions[`appearance:${id}`];
      expect(entry, `daylight/appearance:${id} has no reading`).toBeDefined();
      expect(entry.verdict.kind, `appearance:${id} verdict failed`).not.toBe("fail");
    }
    const nightDialog = regions.themes.night!.regions["appearance:dialog"];
    expect(nightDialog, "night appearance dialog was not captured").toBeDefined();
    expect(nightDialog.verdict.kind).toBe("supplemental");

    for (const [density, expected] of Object.entries(manifest.mapping.densityCssPx)) {
      const entry = regions.densities[density];
      expect(entry, `no ${density} density reading`).toBeDefined();
      expect(entry.expectedPitch).toBe(expected);
      expect(entry.verdict.kind, `density ${density} failed`).toBe("match");
    }

    expect(regions.overflow["1280x800"]?.verdict.kind).toBe("match");
    expect(["match", "limit"], "1024x768 must be verified or recorded as a limit").toContain(
      regions.overflow["1024x768"]?.verdict.kind,
    );

    const environment = JSON.parse(
      await readFile(join(FOUNDATION_DIR, "environment.json"), "utf8"),
    ) as {
      commit: string | null;
      binarySha256: string;
      frontend: { assets: { file: string; embeddedInBinary: boolean }[] };
    };
    expect(environment.commit).not.toBeNull();
    expect(environment.binarySha256).toMatch(/^[0-9a-f]{64}$/);
    for (const asset of environment.frontend.assets) {
      expect(asset.embeddedInBinary, `${asset.file} is not embedded in the captured binary`).toBe(true);
    }
  });
});

/** Consecutive row-top deltas for one pane's visible rows. */
function diffsFor(rows: { y: number }[]): number[] {
  const diffs: number[] = [];
  for (let i = 1; i < rows.length; i += 1) {
    diffs.push(rows[i]!.y - rows[i - 1]!.y);
  }
  return diffs;
}
