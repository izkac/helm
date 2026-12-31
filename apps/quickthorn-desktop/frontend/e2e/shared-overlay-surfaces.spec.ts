/**
 * Shared-overlay surface inspection (review finding I7).
 *
 * Task 4.3 moved `.shell-overlay` — the dialog chrome behind nineteen
 * components — from `--surface-raised` to `--surface-base`. The task 4.2
 * inspection that claimed "no shared-style regression" predates that change,
 * so this spec redoes it against the shipped CSS, in the real webview, in
 * both shipped themes, and leaves a test behind rather than a claim.
 *
 * Representative interior shapes, one overlay each:
 *   palette         filter input + scrolling result list with an active row
 *   help            scrolling list with inset key caps
 *   find            two-column form, sunken advanced panel, results table
 *   hotlist         list + footer actions
 *   confirm-delete  confirm prompt with an inset target panel
 *   viewer          full-bleed document with toolbar and status strip
 *   settings        two-column form beside a section list
 *
 * What is asserted, per overlay and per theme:
 *  1. the dialog resolves to the `--surface-base` `tokens.css` declares;
 *  2. the dialog is distinguishable from the scrimmed workspace behind it;
 *  3. every opaque-filled box inside the dialog is separable from what is
 *     behind it — by a fill step above the harness's pre-registered
 *     capture-noise floor, or by a drawn hairline on every interior side;
 *  4. nothing is *less* separable than it was when the dialog was
 *     `--surface-raised` (the same live boxes re-measured against the old
 *     dialog fill, read out of `tokens.css`).
 *
 * Every reading — including the ones that pass — is written to
 * `design/workspace-refresh/evidence/workspace-visual-foundation/shared-overlays/separations.json`
 * alongside a full-window capture and a dialog crop per overlay per theme.
 * Nothing here is a colour literal: expected values come from `tokens.css`
 * and the noise floor from `reference-manifest.json`.
 *
 * Change: openspec/changes/workspace-visual-foundation.
 */
import { mkdir, readFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { channelDelta, cssDeclarations } from "./helpers/foundationCompare.ts";
import { waitForIconsSettled } from "./helpers/iconSettle.ts";
import {
  dedupeBoxes,
  measureSeparation,
  type ProbedBox,
  type SeparationReading,
} from "./helpers/overlaySeparation.ts";
import {
  EVIDENCE_DIR,
  REPO_ROOT,
  decodePng,
  encodePng,
  writeEvidenceJson,
} from "./helpers/visualCapture.ts";
import {
  contrastRatio,
  cropRegion,
  parseCssColor,
  roundBounds,
  sampleStats,
} from "./helpers/visualDiff.ts";
import { createVisualReferenceFixture, type VisualReferenceFixture } from "./helpers/visualFixture.ts";
import { expect, test } from "./fixtures.ts";

const SHARED_REL = "shared-overlays";
const SHARED_DIR = join(EVIDENCE_DIR, SHARED_REL);
const TOKENS_CSS_PATH = join(REPO_ROOT, "apps/quickthorn-desktop/frontend/src/styles/tokens.css");
const MANIFEST_PATH = join(REPO_ROOT, "design/workspace-refresh/reference-manifest.json");
const FIXED_ISOLATION = join(tmpdir(), "quickthorn-pw-shared-overlays");

/** oklch round-trip rounding through the computed style, as in the
 *  foundation spec: a resolved token may land 2/255 off its declaration. */
const TOKEN_ROUNDTRIP = 2;
/** Ratio slack when comparing a now-reading against a before-reading; both
 *  sides come from the same oklch round trip. */
const REGRESSION_EPSILON = 0.005;
/** Reported, not gated. WCAG 2.1 SC 1.4.11's non-text floor is the yardstick
 *  every hairline reading below is quoted against; `--border-subtle` is a
 *  pre-existing role that this change did not introduce and does not gate
 *  (`scripts/check-contrast.mjs` gates no border role in any theme). Same
 *  treatment as that script's INACTIVE_CURSOR_PAIR: measured for every theme,
 *  published, not enforced. */
const WCAG_NON_TEXT_FLOOR = 3;

const CHILD_ENV: NodeJS.ProcessEnv = {
  TZ: "UTC",
  LC_ALL: "C.UTF-8",
  LANG: "C.UTF-8",
  WEBKIT_DISABLE_DMABUF_RENDERER: "1",
};

interface ThemeCase {
  id: string;
  dataTheme: string;
  tokensSelector: string;
}

const THEMES: Record<string, ThemeCase> = {
  daylight: { id: "daylight", dataTheme: "light", tokensSelector: ':root[data-theme="light"]' },
  night: { id: "night", dataTheme: "night-quickthorn", tokensSelector: ':root[data-theme="night-quickthorn"]' },
};

let desktop: RunningDesktop | undefined;
let fixture: VisualReferenceFixture | undefined;
let tokensCss = "";
/** The harness's pre-registered capture-noise floor (task 2.2 calibration,
 *  chosen before any comparison existed). A fill step at or under it is not
 *  a difference this harness is willing to call a difference. */
let noiseFloor = 0;

interface SurfaceRecord {
  tag: string;
  classes: string;
  testid: string | null;
  count: number;
  rect: [number, number, number, number];
  fill: string;
  backdrop: string;
  backdropOwner: string;
  backdropIsDialog: boolean;
  interiorSides: string[];
  now: Readable;
  before: Readable | null;
  regressed: boolean;
}

interface Readable {
  fillRgb: [number, number, number];
  backdropRgb: [number, number, number];
  fillDelta: number;
  fillContrast: number;
  hairlines: {
    edge: string;
    from: string;
    owner: string | null;
    color: string;
    widthPx: number;
    contrast: number;
  }[];
  undelimitedSides: string[];
  score: number;
  scoreFrom: string;
  separated: boolean;
}

interface OverlayRecord {
  theme: string;
  overlay: string;
  shape: string;
  dialogSelector: string;
  dialog: {
    fill: string;
    fillRgb: [number, number, number];
    declaredSurfaceBase: string;
    declaredSurfaceBaseRgb: [number, number, number];
    rect: [number, number, number, number];
    boxShadow: string;
  };
  scrim: {
    outsideMedianRgb: [number, number, number];
    insideMedianRgb: [number, number, number];
    delta: number;
    contrast: number;
  } | null;
  captures: { window: string; dialog: string };
  surfaces: SurfaceRecord[];
}

const records: OverlayRecord[] = [];

// ---- live probe -----------------------------------------------------------

interface ProbeResult {
  theme: string | null;
  dpr: number;
  viewport: [number, number];
  dialog: {
    rect: [number, number, number, number];
    fill: string;
    boxShadow: string;
  };
  boxes: ProbedBox[];
}

/**
 * Walk every rendered descendant of one dialog and record the ones that
 * actually paint a fill, together with what is behind them (the nearest
 * opaque-filled ancestor, which is the dialog unless something between them
 * paints) and which of their sides are interior to that backdrop rather than
 * flush with it.
 */
function probeScript(dialogSelector: string): string {
  return `JSON.stringify((() => {
    const DIALOG = ${JSON.stringify(dialogSelector)};
    const dialog = document.querySelector(DIALOG);
    if (!dialog) throw new Error("no dialog for selector " + DIALOG);
    const cs = (el) => getComputedStyle(el);
    const alphaOf = (raw) => {
      const value = String(raw).trim();
      if (value === "transparent") return 0;
      let m = /^rgba?\\(([^)]+)\\)$/.exec(value);
      if (m) {
        const parts = m[1].split(/[,\\/]/).map((p) => p.trim()).filter(Boolean);
        if (parts.length < 4) return 1;
        return parts[3].endsWith("%") ? parseFloat(parts[3]) / 100 : parseFloat(parts[3]);
      }
      m = /^oklch\\([^\\/)]*\\/\\s*([0-9.]+%?)\\s*\\)$/.exec(value);
      if (m) return m[1].endsWith("%") ? parseFloat(m[1]) / 100 : parseFloat(m[1]);
      return 1;
    };
    const classesOf = (el) => (typeof el.className === "string" ? el.className : "");
    const nameOf = (el) => {
      const classes = classesOf(el).trim().split(/\\s+/).filter(Boolean);
      return el.tagName.toLowerCase() + (classes.length ? "." + classes.join(".") : "");
    };
    const edge = (style, side) => ({
      color: style["border" + side + "Color"],
      width: parseFloat(style["border" + side + "Width"]) || 0,
      style: style["border" + side + "Style"],
    });
    const dialogStyle = cs(dialog);
    const dialogRect = dialog.getBoundingClientRect();
    const dialogFill = dialogStyle.backgroundColor;

    // Every hairline drawn anywhere in the dialog, as a geometric line. A box
    // with no border of its own can still be bounded by a neighbour's — the
    // viewer's document scroller sits exactly between the toolbar's
    // border-bottom and the status strip's border-top.
    const SIDE_NAMES = ["Top", "Right", "Bottom", "Left"];
    const lines = [];
    for (const el of [dialog, ...dialog.querySelectorAll("*")]) {
      const style = cs(el);
      if (style.display === "none" || style.visibility === "hidden") continue;
      const rect = el.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) continue;
      for (const side of SIDE_NAMES) {
        const width = parseFloat(style["border" + side + "Width"]) || 0;
        const lineStyle = style["border" + side + "Style"];
        const color = style["border" + side + "Color"];
        if (width <= 0 || lineStyle === "none" || alphaOf(color) < 1) continue;
        const horizontal = side === "Top" || side === "Bottom";
        lines.push({
          el,
          horizontal,
          at: side === "Top" ? rect.top : side === "Bottom" ? rect.bottom
            : side === "Left" ? rect.left : rect.right,
          from: horizontal ? rect.left : rect.top,
          to: horizontal ? rect.right : rect.bottom,
          color,
          width,
          style: lineStyle,
        });
      }
    }
    const adjacentAt = (el, rect, side) => {
      const horizontal = side === "top" || side === "bottom";
      const at = side === "top" ? rect.top : side === "bottom" ? rect.bottom
        : side === "left" ? rect.left : rect.right;
      const from = horizontal ? rect.left : rect.top;
      const to = horizontal ? rect.right : rect.bottom;
      const span = Math.max(1, to - from);
      for (const line of lines) {
        if (line.el === el || line.horizontal !== horizontal) continue;
        if (Math.abs(line.at - at) > 1.5) continue;
        const overlap = Math.min(line.to, to) - Math.max(line.from, from);
        if (overlap / span >= 0.9) {
          return { color: line.color, width: line.width, style: line.style, owner: nameOf(line.el) };
        }
      }
      return null;
    };

    const boxes = [];
    for (const el of dialog.querySelectorAll("*")) {
      const style = cs(el);
      if (style.display === "none" || style.visibility === "hidden") continue;
      const rect = el.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) continue;
      if (alphaOf(style.backgroundColor) < 1) continue;
      // A slider is its track and thumb; the box around them is not a surface.
      if (el.matches('input[type="range"]')) continue;
      // A switched-off button may fade into the dialog.
      if (el.matches("button:disabled")) continue;
      // The theme tiles hold a small picture of the app, not real surfaces.
      if (el.closest(".appearance-theme-tile__preview")) continue;
      let ancestor = el.parentElement;
      let backdropEl = dialog;
      while (ancestor && ancestor !== dialog) {
        if (alphaOf(cs(ancestor).backgroundColor) >= 1) { backdropEl = ancestor; break; }
        ancestor = ancestor.parentElement;
      }
      const backdropRect = backdropEl.getBoundingClientRect();
      const interior = [];
      if (rect.left > backdropRect.left + 1) interior.push("left");
      if (rect.top > backdropRect.top + 1) interior.push("top");
      if (rect.right < backdropRect.right - 1) interior.push("right");
      if (rect.bottom < backdropRect.bottom - 1) interior.push("bottom");
      boxes.push({
        tag: el.tagName.toLowerCase(),
        classes: classesOf(el),
        testid: el.getAttribute("data-testid"),
        rect: [rect.x, rect.y, rect.width, rect.height],
        fill: style.backgroundColor,
        backdrop: cs(backdropEl).backgroundColor,
        backdropOwner: backdropEl === dialog ? DIALOG : nameOf(backdropEl),
        backdropIsDialog: backdropEl === dialog,
        borders: {
          top: edge(style, "Top"),
          right: edge(style, "Right"),
          bottom: edge(style, "Bottom"),
          left: edge(style, "Left"),
        },
        outline: {
          color: style.outlineColor,
          width: parseFloat(style.outlineWidth) || 0,
          style: style.outlineStyle,
        },
        adjacent: Object.fromEntries(
          interior
            .map((side) => [side, adjacentAt(el, rect, side)])
            .filter((pair) => pair[1] !== null),
        ),
        boxShadow: style.boxShadow,
        interiorSides: interior,
      });
    }
    return {
      theme: document.documentElement.getAttribute("data-theme"),
      dpr: window.devicePixelRatio,
      viewport: [window.innerWidth, window.innerHeight],
      dialog: {
        rect: [dialogRect.x, dialogRect.y, dialogRect.width, dialogRect.height],
        fill: dialogFill,
        boxShadow: dialogStyle.boxShadow,
      },
      boxes,
    };
  })())`;
}

function readable(reading: SeparationReading): Readable {
  return {
    fillRgb: reading.fillRgb,
    backdropRgb: reading.backdropRgb,
    fillDelta: reading.fillDelta,
    fillContrast: Number(reading.fillContrast.toFixed(4)),
    hairlines: reading.delimiters.map((d) => ({
      edge: d.edge,
      from: d.from,
      owner: d.owner,
      color: d.color,
      widthPx: d.widthPx,
      contrast: Number(d.contrast.toFixed(4)),
    })),
    undelimitedSides: reading.undelimitedSides,
    score: Number(reading.score.toFixed(4)),
    scoreFrom: reading.scoreFrom,
    separated: reading.separated,
  };
}

// ---- scenarios ------------------------------------------------------------

/** The attached webview page. `@srsholmes/tauri-playwright` does not export
 *  its page type, and `e2e/` is outside `tsconfig.json`'s `include`, so this
 *  alias is the same shape the other specs work with. */
type Page = any;

interface Scenario {
  id: string;
  shape: string;
  dialog: string;
  /** The token the dialog is filled with; `surface-base` unless said otherwise. */
  fill?: "surface-raised";
  open: (page: Page) => Promise<void>;
  close: (page: Page) => Promise<void>;
}

const PALETTE = 'dialog[aria-label="Command palette"]';

async function openPalette(page: Page): Promise<void> {
  await page.keyboard.press("Control+P");
  await expect(page.locator(PALETTE)).toBeVisible({ timeout: 15_000 });
  await page.keyboard.type("Copy");
  await expect(page.locator(`${PALETTE} .shell-overlay__row--active`)).toBeVisible({
    timeout: 15_000,
  });
}

/** The shell unmounts every overlay on close (`<Show when={…}>` in
 *  main.tsx), so absence — not visibility — is the honest close assertion,
 *  and it is the one shape of matcher the shim polls reliably. */
async function dismiss(page: Page, selector: string): Promise<void> {
  await page.keyboard.press("Escape");
  await expect(page.locator(selector)).toHaveCount(0, { timeout: 15_000 });
}

const SCENARIOS: Scenario[] = [
  {
    id: "palette",
    shape: "filter input + scrolling result list with an active row",
    dialog: PALETTE,
    open: openPalette,
    close: (page) => dismiss(page, PALETTE),
  },
  {
    id: "help",
    shape: "scrolling command list with inset key caps",
    dialog: '[data-testid="help-dialog"]',
    open: async (page) => {
      await page.keyboard.press("F1");
      await expect(page.getByTestId("help-dialog")).toBeVisible({ timeout: 15_000 });
      await expect(
        page.locator('.help-overlay__command[data-testid^="help-command-"]').first(),
      ).toBeVisible({ timeout: 15_000 });
      await expect(page.locator(".help-overlay__binding-cap").first()).toBeVisible({
        timeout: 15_000,
      });
    },
    close: async (page) => {
      await page.getByTestId("help-close").click();
      await expect(page.getByTestId("help-dialog")).toHaveCount(0, { timeout: 15_000 });
    },
  },
  {
    id: "find",
    shape: "two-column criteria form, sunken advanced panel, bordered results table",
    dialog: '[data-testid="find-overlay"]',
    open: async (page) => {
      await page.keyboard.press("Alt+F7");
      await expect(page.getByTestId("find-overlay")).toBeVisible({ timeout: 15_000 });
      // The advanced page takes the name field's place.
      await page.getByTestId("find-name-input").fill("*.md");
      await page.getByTestId("find-advanced-toggle").click();
      await expect(page.getByTestId("find-size-min")).toBeVisible({ timeout: 15_000 });
      await page.getByTestId("find-start").click();
      await expect(page.getByTestId("find-results")).toBeVisible({ timeout: 30_000 });
      await expect(page.getByTestId("find-hit-0")).toBeVisible({ timeout: 30_000 });
    },
    close: (page) => dismiss(page, '[data-testid="find-overlay"]'),
  },
  {
    id: "hotlist",
    shape: "search field over a saved-place list with footer actions",
    dialog: '[data-testid="favorites-picker"]',
    open: async (page) => {
      await page.keyboard.press("Control+d");
      const hotlist = page.locator('[data-testid="favorites-picker"]');
      await expect(hotlist).toBeVisible({ timeout: 15_000 });
      const add = hotlist.locator("button").filter({ hasText: "Add current" });
      await expect(add).toBeEnabled({ timeout: 15_000 });
      await add.click();
      await expect(hotlist.locator('[role="option"]').first()).toBeVisible({ timeout: 15_000 });
    },
    close: (page) => dismiss(page, '[data-testid="favorites-picker"]'),
  },
  {
    id: "confirm-delete",
    shape: "confirm prompt with an inset target panel and a danger primary action",
    dialog: '[data-testid="confirm-delete-prompt"]',
    // The file action dialogs share the raised fill (operations.css).
    fill: "surface-raised",
    open: async (page) => {
      await page.keyboard.press("F8");
      await expect(page.getByTestId("confirm-delete-prompt")).toBeVisible({ timeout: 15_000 });
      await expect(page.getByTestId("confirm-delete-target")).toBeVisible({ timeout: 15_000 });
    },
    close: async (page) => {
      await page.getByTestId("confirm-delete-cancel").click();
      await expect(page.getByTestId("confirm-delete-prompt")).toHaveCount(0, { timeout: 15_000 });
    },
  },
  {
    id: "viewer",
    shape: "full-bleed document with a toolbar, a segmented mode well and a status strip",
    dialog: '[data-testid="viewer-overlay"]',
    open: async (page) => {
      await page.keyboard.press("F3");
      await expect(page.getByTestId("viewer-overlay")).toBeVisible({ timeout: 20_000 });
      // README.md opens as a formatted page.
      await expect(page.getByTestId("viewer-markdown")).toBeVisible({ timeout: 20_000 });
      await expect(page.getByTestId("viewer-mode-controls")).toBeVisible({ timeout: 20_000 });
    },
    close: async (page) => {
      await page.getByTestId("viewer-close").click();
      await expect(page.getByTestId("viewer-overlay")).toHaveCount(0, { timeout: 15_000 });
    },
  },
  {
    id: "settings",
    shape: "two-column settings form beside a bordered section list",
    dialog: '[data-testid="settings-overlay"]',
    open: async (page) => {
      await openPalette(page);
      await page.locator(`${PALETTE} .shell-overlay__filter`).fill("Open Settings");
      await expect(
        page.locator(`${PALETTE} .shell-overlay__row--active`).filter({ hasText: "Open Settings" }),
      ).toBeVisible({ timeout: 15_000 });
      await page.keyboard.press("Enter");
      await expect(page.locator('[data-testid="appearance-theme-list"]')).toBeVisible({
        timeout: 15_000,
      });
    },
    close: (page) => dismiss(page, '[data-testid="settings-overlay"]'),
  },
];

// ---- capture --------------------------------------------------------------

/**
 * Sample the scrimmed workspace just outside the dialog's left edge and the
 * dialog's own fill just inside it, from the real capture. The dialog has to
 * read as a raised sheet over the workspace, and `--surface-base` is now the
 * same role the workspace itself uses — so this is measured, not assumed.
 */
async function measureScrimEdge(
  windowPngPath: string,
  dialogRect: [number, number, number, number],
  dpr: number,
): Promise<OverlayRecord["scrim"]> {
  const image = await decodePng(windowPngPath);
  const rect = roundBounds([
    dialogRect[0] * dpr,
    dialogRect[1] * dpr,
    dialogRect[2] * dpr,
    dialogRect[3] * dpr,
  ]);
  const probe = Math.max(4, Math.round(8 * dpr));
  const gap = Math.max(4, Math.round(6 * dpr));
  const outsideX = rect.x - gap - probe;
  const insideX = rect.x + gap;
  const y = rect.y + Math.round(rect.height / 2) - Math.round(probe / 2);
  if (outsideX < 0 || y < 0 || y + probe > image.height || insideX + probe > image.width) {
    return null;
  }
  const outside = sampleStats(cropRegion(image, { x: outsideX, y, width: probe, height: probe }));
  const inside = sampleStats(cropRegion(image, { x: insideX, y, width: probe, height: probe }));
  return {
    outsideMedianRgb: outside.medianRgb,
    insideMedianRgb: inside.medianRgb,
    delta: Math.max(...channelDelta(outside.medianRgb, inside.medianRgb)),
    contrast: Number(contrastRatio(outside.medianRgb, inside.medianRgb).toFixed(4)),
  };
}

async function cropDialog(
  windowPngPath: string,
  outPath: string,
  dialogRect: [number, number, number, number],
  dpr: number,
): Promise<void> {
  const image = await decodePng(windowPngPath);
  const raw = roundBounds([
    dialogRect[0] * dpr - 8,
    dialogRect[1] * dpr - 8,
    dialogRect[2] * dpr + 16,
    dialogRect[3] * dpr + 16,
  ]);
  const x = Math.max(0, raw.x);
  const y = Math.max(0, raw.y);
  const bounds = {
    x,
    y,
    width: Math.min(raw.width, image.width - x),
    height: Math.min(raw.height, image.height - y),
  };
  await encodePng(cropRegion(image, bounds), outPath);
}

/**
 * Every shell overlay mounts with `chrome-entrance` — a 200ms fade and rise.
 * The computed-style probe is unaffected by it, but a PNG taken mid-fade
 * shows the workspace *through* the dialog, which is not the render anyone
 * is meant to judge. Poll until nothing in the dialog subtree is still
 * animating and the dialog is fully opaque.
 */
async function waitForOverlayEntrance(page: Page, selector: string): Promise<void> {
  await expect(async () => {
    const inFlight = Number(
      await page.evaluate(`(() => {
        const dialog = document.querySelector(${JSON.stringify(selector)});
        if (!dialog) return -1;
        const settledOpacity = getComputedStyle(dialog).opacity === "1" ? 0 : 1;
        const running = typeof dialog.getAnimations === "function"
          ? dialog.getAnimations({ subtree: true }).filter((a) => a.playState === "running").length
          : 0;
        return settledOpacity + running;
      })()`),
    );
    expect(inFlight, `${selector} is still animating in`).toBe(0);
  }).toPass({ timeout: 10_000, intervals: [100, 200] });
}

/**
 * Open one overlay, read every filled surface inside it, capture it, and
 * assert the four properties this spec exists for.
 */
async function inspect(page: Page, theme: ThemeCase, scenario: Scenario): Promise<void> {
  const declared = cssDeclarations(tokensCss, theme.tokensSelector);
  const declaredBase = declared["surface-base"];
  expect(declaredBase, `tokens.css declares no --surface-base under ${theme.tokensSelector}`).toBeTruthy();
  const declaredBaseRgb = parseCssColor(declaredBase!);
  const declaredRaised = declared["surface-raised"];
  expect(
    declaredRaised,
    `tokens.css declares no --surface-raised under ${theme.tokensSelector}; the pre-change dialog fill cannot be reconstructed`,
  ).toBeTruthy();

  await scenario.open(page);
  await waitForOverlayEntrance(page, scenario.dialog);
  const probe = JSON.parse(String(await page.evaluate(probeScript(scenario.dialog)))) as ProbeResult;
  expect(probe.theme, `${scenario.id} was probed under the wrong theme`).toBe(theme.dataTheme);

  const windowRel = `${SHARED_REL}/${theme.id}/${scenario.id}.png`;
  const dialogRel = `${SHARED_REL}/${theme.id}/${scenario.id}-dialog.png`;
  const windowPath = join(EVIDENCE_DIR, windowRel);
  await page.screenshot({ path: windowPath, type: "png" });
  await cropDialog(windowPath, join(EVIDENCE_DIR, dialogRel), probe.dialog.rect, probe.dpr);
  const scrim = await measureScrimEdge(windowPath, probe.dialog.rect, probe.dpr);

  // 1. The dialog is the surface tokens.css declares.
  const dialogRgb = parseCssColor(probe.dialog.fill);
  const fillToken = scenario.fill ?? "surface-base";
  const declaredFillRgb = parseCssColor(declared[fillToken]!);
  expect(
    Math.max(...channelDelta(dialogRgb, declaredFillRgb)),
    `${scenario.id} dialog resolves to ${dialogRgb.join(",")}, not the --${fillToken} ${declaredFillRgb.join(",")} tokens.css declares for ${theme.tokensSelector}`,
  ).toBeLessThanOrEqual(TOKEN_ROUNDTRIP);

  // 2. The dialog reads as a sheet over the scrimmed workspace.
  expect(scrim, `${scenario.id}: the scrim probe did not fit beside the dialog`).not.toBeNull();
  expect(
    scrim!.delta,
    `${scenario.id} dialog fill ${scrim!.insideMedianRgb.join(",")} is within the ${noiseFloor}/255 noise floor of the scrimmed workspace ${scrim!.outsideMedianRgb.join(",")} behind it`,
  ).toBeGreaterThan(noiseFloor);

  // 3 + 4. Every filled interior box.
  const surfaces: SurfaceRecord[] = [];
  for (const { box, count } of dedupeBoxes(probe.boxes)) {
    const now = measureSeparation(box, { indistinguishableFillDelta: noiseFloor });
    const before = box.backdropIsDialog
      ? measureSeparation(box, {
          indistinguishableFillDelta: noiseFloor,
          backdropOverride: declaredRaised!,
        })
      : null;
    surfaces.push({
      tag: box.tag,
      classes: box.classes,
      testid: box.testid,
      count,
      rect: box.rect,
      fill: box.fill,
      backdrop: box.backdrop,
      backdropOwner: box.backdropOwner,
      backdropIsDialog: box.backdropIsDialog,
      interiorSides: box.interiorSides,
      now: readable(now),
      before: before ? readable(before) : null,
      regressed: before !== null && now.score < before.score - REGRESSION_EPSILON,
    });
  }

  records.push({
    theme: theme.id,
    overlay: scenario.id,
    shape: scenario.shape,
    dialogSelector: scenario.dialog,
    dialog: {
      fill: probe.dialog.fill,
      fillRgb: dialogRgb,
      declaredSurfaceBase: declaredBase!,
      declaredSurfaceBaseRgb: declaredBaseRgb,
      rect: probe.dialog.rect,
      boxShadow: probe.dialog.boxShadow,
    },
    scrim,
    captures: { window: windowRel, dialog: dialogRel },
    surfaces,
  });

  const unseparated = surfaces.filter((s) => !s.now.separated);
  expect(
    unseparated.map(
      (s) =>
        `${s.tag}.${s.classes.trim().split(/\s+/).join(".")} fill ${s.now.fillRgb.join(",")} on ${s.backdropOwner} ${s.now.backdropRgb.join(",")} (Δ${s.now.fillDelta}/255, ${s.now.fillContrast}:1) with nothing drawn on ${s.now.undelimitedSides.join("+")}`,
    ),
    `${theme.id}/${scenario.id}: interior surfaces with neither a fill step above the ${noiseFloor}/255 noise floor nor a hairline on every interior side`,
  ).toEqual([]);

  const regressed = surfaces.filter((s) => s.regressed);
  expect(
    regressed.map(
      (s) =>
        `${s.tag}.${s.classes.trim().split(/\s+/).join(".")} scores ${s.now.score}:1 on the shipped --surface-base but scored ${s.before!.score}:1 on --surface-raised`,
    ),
    `${theme.id}/${scenario.id}: interior surfaces less separable than before .shell-overlay moved to --surface-base`,
  ).toEqual([]);

  await scenario.close(page);
}

/**
 * Switch to Night Quickthorn the way a user does: open Settings and click the real
 * theme tile. Colours transition over `--motion-*`, so a probe taken straight
 * after the click reads a blend of the two palettes; poll a spread of live
 * overlay colours until two consecutive reads agree.
 */
async function switchToNight(page: Page): Promise<void> {
  const settings = SCENARIOS.find((s) => s.id === "settings")!;
  await settings.open(page);
  await page.locator('[data-testid="appearance-theme-night-quickthorn"]').click();
  await expect(async () => {
    expect(await page.getAttribute("html", "data-theme")).toBe("night-quickthorn");
  }).toPass({ timeout: 10_000, intervals: [200, 400] });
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
          overlay: at(".shell-overlay", "backgroundColor"),
          filter: at(".shell-overlay__filter", "backgroundColor"),
          filterEdge: at(".shell-overlay__filter", "borderTopColor"),
          activeRow: at(".shell-overlay__row--active", "backgroundColor"),
          btnEdge: at(".shell-overlay__btn", "borderTopColor"),
        };
      })())`),
    );
    const before = previous;
    previous = current;
    expect(before, "theme colours are still transitioning").toBe(current);
  }).toPass({ timeout: 10_000, intervals: [200, 400] });
  await settings.close(page);
}

async function sweepTheme(page: Page, theme: ThemeCase): Promise<void> {
  expect(await page.getAttribute("html", "data-theme")).toBe(theme.dataTheme);
  for (const scenario of SCENARIOS) {
    await inspect(page, theme, scenario);
  }
}

// ---- lifecycle ------------------------------------------------------------

test.beforeAll(async () => {
  tokensCss = await readFile(TOKENS_CSS_PATH, "utf8");
  const manifest = JSON.parse(await readFile(MANIFEST_PATH, "utf8")) as {
    colorTolerance: { maxChannelDelta: number };
  };
  noiseFloor = manifest.colorTolerance.maxChannelDelta;
  expect(noiseFloor, "reference-manifest.json records no calibrated colour tolerance").toBeGreaterThan(0);
  await mkdir(join(SHARED_DIR, "daylight"), { recursive: true });
  await mkdir(join(SHARED_DIR, "night"), { recursive: true });
  fixture = await createVisualReferenceFixture({ theme: "light", isolationDir: FIXED_ISOLATION });
  desktop = await startDesktopWithFixture(fixture, 60_000, CHILD_ENV);
});

test.afterAll(async () => {
  if (records.length > 0) {
    await writeEvidenceJson(`${SHARED_REL}/separations.json`, {
      purpose:
        "Re-inspection of every shared `.shell-overlay` interior surface against the shipped --surface-base dialog, in both themes, in the real webview (review finding I7).",
      capturedAt: new Date().toISOString(),
      rules: {
        indistinguishableFillDelta: noiseFloor,
        indistinguishableFillDeltaSource:
          "reference-manifest.json colorTolerance.maxChannelDelta — the capture-noise floor pre-registered at task 2.2 calibration",
        tokenRoundtrip: TOKEN_ROUNDTRIP,
        regressionEpsilon: REGRESSION_EPSILON,
        reportedOnlyFloor: WCAG_NON_TEXT_FLOOR,
        reportedOnlyFloorNote:
          "WCAG 2.1 SC 1.4.11 non-text contrast, quoted for reference. Border roles are gated in no theme by scripts/check-contrast.mjs; --border-subtle predates this change and is not enforced here.",
        separation:
          "A box is separated when its fill differs from its backdrop by more than the noise floor, or every interior side carries a drawn, opaque hairline.",
        regression:
          "A box regressed when its strongest cue (fill step or weakest wrapping hairline) is weaker against the shipped --surface-base dialog than the same live box measured against the pre-change --surface-raised.",
      },
      overlays: records,
    });
  }
  if (desktop) await stopDesktop(desktop.process);
});

/**
 * One test, not three: Playwright discards the worker process after a failing
 * test, so a per-theme split would lose the Daylight readings the moment the
 * Night sweep found something — exactly the run where the full record matters
 * most. Both themes and the completeness audit therefore live in one test,
 * and the evidence file is written from the readings this run took.
 */
test.describe("shared overlay surfaces on the shipped --surface-base dialog", () => {
  test.use({ mode: "tauri" });

  test("every shared overlay's interior surfaces stay separable, in both themes", async ({
    tauriPage,
  }) => {
    test.setTimeout(600_000);
    if (!desktop || !fixture) throw new Error("desktop did not start");
    const page = await tauriPage.waitForWindow(
      (w: { label: string; visible: boolean }) => w.label === "main" || w.visible,
      { timeout: 30_000 },
    );
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    // Real product input, exactly as the foundation capture does it: project
    // on the left, cursor parked on a text file so F3 opens the viewer on
    // real content and F8 prompts for a real target.
    const leftRow = (name: string) =>
      page.getByTestId("pane-left-rows").locator(`.row[aria-label=${JSON.stringify(name)}]`).first();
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
    await leftRow("README.md").click();
    await expect(leftRow("README.md")).toHaveClass(/row--cursor/, { timeout: 10_000 });
    await waitForIconsSettled(page);

    await sweepTheme(page, THEMES.daylight!);
    await switchToNight(page);
    await sweepTheme(page, THEMES.night!);

    // --- completeness: the sweep covered every representative shape --------
    expect(records.map((r) => `${r.theme}/${r.overlay}`).sort()).toEqual(
      ["daylight", "night"].flatMap((theme) => SCENARIOS.map((s) => `${theme}/${s.id}`)).sort(),
    );
    for (const record of records) {
      expect(
        record.surfaces.length,
        `${record.theme}/${record.overlay} found no filled interior surface at all`,
      ).toBeGreaterThan(0);
      // The dialog fill is the thing this finding is about; every overlay
      // must have at least one box measured directly against it.
      expect(
        record.surfaces.some((s) => s.backdropIsDialog),
        `${record.theme}/${record.overlay} has no surface sitting directly on the dialog fill`,
      ).toBe(true);
    }
    // The palette's search line is the box people type in: it needs a hairline
    // on every side in both themes.
    for (const theme of ["daylight", "night"]) {
      const palette = records.find((r) => r.theme === theme && r.overlay === "palette")!;
      const search = palette.surfaces.filter((s) => s.classes.includes("palette-overlay__search"));
      expect(search.length, `${theme}: no palette search line was probed`).toBeGreaterThan(0);
      for (const box of search) {
        expect(box.now.hairlines.length, `${theme} palette search line draws no full hairline`).toBe(4);
      }
    }
  });
});
