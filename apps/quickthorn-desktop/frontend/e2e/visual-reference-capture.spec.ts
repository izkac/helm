/**
 * Deterministic visual harness for the workspace visual foundation:
 * pinned fixture/environment, repeated-capture calibration of color
 * tolerances, per-region comparison with an intentionally-shifted negative
 * proof, and diagnostic (not accepted-golden) baselines of the current
 * product.
 *
 * Change: openspec/changes/workspace-visual-foundation (tasks 2.1-2.3).
 * Contract: design/workspace-refresh/VISUAL-CONTRACT.md § Deterministic evidence.
 */
import { copyFile, mkdir, readFile, rm } from "node:fs/promises";
import { join } from "node:path";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  EVIDENCE_DIR,
  collectEnvironment,
  decodePng,
  encodePng,
  pngSize,
  verifyBinaryFrontendAssets,
  writeEvidenceJson,
} from "./helpers/visualCapture.ts";
import {
  compareRegionImages,
  contrastRatio,
  cropRegion,
  differenceImage,
  overlayImage,
  parseCssColor,
  roundBounds,
  type RegionBounds,
  type RegionTolerance,
  type RgbaImage,
} from "./helpers/visualDiff.ts";
import {
  createVisualReferenceFixture,
  type VisualReferenceFixture,
} from "./helpers/visualFixture.ts";
import { expect, test } from "./fixtures.ts";

/** Pre-registered sanity bound, chosen before any capture ran: a pipeline
 *  failure (animating UI, wrong window, placeholder) must trip this; the
 *  calibrated tolerance is derived from the observed data separately. */
const SANITY_TOLERANCE: RegionTolerance = { maxChannelDelta: 32, maxMismatchRatio: 0.02 };
/** Floor for the calibrated per-channel tolerance: sub-pixel rasterizer
 *  noise allowance on this software-rendering host. */
const TOLERANCE_FLOOR = 4;
/** Intentional shift for the negative proof, in CSS pixels. */
const NEGATIVE_SHIFT_PX = 4;

const REGION_DEFS: ReadonlyArray<readonly [string, string]> = [
  ["left-tabs", 'nav.tabstrip[aria-label="left pane tabs"]'],
  ["right-tabs", 'nav.tabstrip[aria-label="right pane tabs"]'],
  ["left-chrome", '.pane[data-side="left"] .panel__chrome'],
  ["right-chrome", '.pane[data-side="right"] .panel__chrome'],
  ["left-columns", '.pane[data-side="left"] .panel__sort'],
  ["right-columns", '.pane[data-side="right"] .panel__sort'],
  ["left-cursor-row", '.pane[data-side="left"] .row.row--cursor'],
  ["right-cursor-row", '.pane[data-side="right"] .row.row--cursor'],
  ["left-footer", '.pane[data-side="left"] .panel__footer'],
  ["right-footer", '.pane[data-side="right"] .panel__footer'],
  ["splitter", '[data-testid="pane-separator"]'],
  ["activity", '[data-testid="global-activity-row"]'],
  ["shortcuts", ".fnbar"],
  ["statusbar", "footer.statusbar"],
];

/** Regions with guaranteed structure: the shifted negative proof must reject
 *  every one of these (a flat region honestly cannot). */
const NEGATIVE_PROOF_REGIONS = [
  "left-tabs",
  "left-columns",
  "left-rows-block",
  "left-cursor-row",
  "shortcuts",
] as const;

const CONTRAST_PROBE_DEFS: ReadonlyArray<readonly [string, string]> = [
  ["left-ordinary-row-text", '[data-testid="pane-left-rows"] .row:nth-of-type(2) .row__name'],
  ["left-cursor-row-text", '.pane[data-side="left"] .row.row--cursor .row__name'],
  ["left-active-tab-text", '.pane[data-side="left"] .tabstrip__tab--active .tabstrip__label'],
  ["left-sort-header-text", '.pane[data-side="left"] .panel__sort-button'],
  ["shortcut-bar-text", ".fnbar__button .fnbar__label"],
  ["statusbar-text", "footer.statusbar"],
];

/** Child-process pins: fixed timezone/locale so timestamps and collation are
 *  stable; dmabuf renderer disabled (the binary also sets this itself). */
const CHILD_ENV: NodeJS.ProcessEnv = {
  TZ: "UTC",
  LC_ALL: "C.UTF-8",
  LANG: "C.UTF-8",
  WEBKIT_DISABLE_DMABUF_RENDERER: "1",
};

const GATHER_SCRIPT = `(() => {
  const regionDefs = ${JSON.stringify(REGION_DEFS)};
  const probeDefs = ${JSON.stringify(CONTRAST_PROBE_DEFS)};
  const rectOf = (el) => { const r = el.getBoundingClientRect(); return [r.x, r.y, r.width, r.height]; };
  const regions = {};
  for (const [id, selector] of regionDefs) {
    const el = document.querySelector(selector);
    regions[id] = el ? { rect: rectOf(el), label: el.getAttribute("aria-label") } : null;
  }
  for (const side of ["left", "right"]) {
    const rows = [...document.querySelectorAll('[data-testid="pane-' + side + '-rows"] .row')];
    const ordinary = rows[1];
    regions[side + "-ordinary-row"] = ordinary
      ? { rect: rectOf(ordinary), label: ordinary.getAttribute("aria-label") }
      : null;
    const block = rows.slice(0, 4);
    if (block.length > 0) {
      const rects = block.map((r) => r.getBoundingClientRect());
      const x0 = Math.min(...rects.map((r) => r.x));
      const y0 = Math.min(...rects.map((r) => r.y));
      const x1 = Math.max(...rects.map((r) => r.x + r.width));
      const y1 = Math.max(...rects.map((r) => r.y + r.height));
      regions[side + "-rows-block"] = { rect: [x0, y0, x1 - x0, y1 - y0], label: null };
    } else {
      regions[side + "-rows-block"] = null;
    }
  }
  const effectiveColors = (el) => {
    if (!el) return null;
    let node = el;
    let bg = getComputedStyle(el).backgroundColor;
    while (node && (bg === "rgba(0, 0, 0, 0)" || bg === "transparent")) {
      node = node.parentElement;
      bg = node ? getComputedStyle(node).backgroundColor : "rgb(0, 0, 0)";
    }
    return { color: getComputedStyle(el).color, backgroundColor: bg };
  };
  const contrastProbes = {};
  for (const [id, selector] of probeDefs) {
    contrastProbes[id] = effectiveColors(document.querySelector(selector));
  }
  const paneState = (side) => {
    const rows = [...document.querySelectorAll('[data-testid="pane-' + side + '-rows"] .row')];
    return {
      rowCount: rows.length,
      cursor: rows.find((r) => r.classList.contains("row--cursor"))?.getAttribute("aria-label") ?? null,
      selected: rows.filter((r) => r.classList.contains("row--selected")).map((r) => r.getAttribute("aria-label")),
      rows: rows.slice(0, 20).map((r) => {
        const rr = r.getBoundingClientRect();
        return { label: r.getAttribute("aria-label"), y: rr.y, height: rr.height };
      }),
      sort: [...document.querySelectorAll('.pane[data-side="' + side + '"] .panel__sort-button')]
        .map((b) => (b.textContent ?? "").trim()),
      breadcrumbs: (document.querySelector('[data-testid="pane-' + side + '-breadcrumbs"]')?.textContent ?? "").trim(),
    };
  };
  const leftPane = document.querySelector('.pane[data-side="left"]');
  const panesEl = document.querySelector(".panes");
  return {
    viewport: [innerWidth, innerHeight],
    dpr: devicePixelRatio,
    fontFamily: getComputedStyle(document.body).fontFamily,
    fontSize: getComputedStyle(document.body).fontSize,
    theme: document.documentElement.getAttribute("data-theme"),
    density: document.documentElement.getAttribute("data-density") ?? "default",
    iconSize: document.documentElement.getAttribute("data-icon-size") ?? "medium",
    rowHeightToken: getComputedStyle(document.documentElement).getPropertyValue("--row-height").trim(),
    iconToken: getComputedStyle(document.documentElement).getPropertyValue("--row-icon").trim(),
    activePane: document.querySelector('.pane[data-active="true"]')?.getAttribute("data-side") ?? null,
    splitRatio: leftPane && panesEl
      ? leftPane.getBoundingClientRect().width / panesEl.getBoundingClientRect().width
      : null,
    panes: { left: paneState("left"), right: paneState("right") },
    regions,
    contrastProbes,
  };
})()`;

const ICON_SIGNATURE_SCRIPT = `JSON.stringify([...document.querySelectorAll(".row__icon")].map((e) =>
  e.tagName + ":" + (e.getAttribute("src") ?? "").length + ":" + (e.complete ? 1 : 0)
))`;

interface GatheredState {
  viewport: [number, number];
  dpr: number;
  fontFamily: string;
  fontSize: string;
  theme: string | null;
  density: string;
  iconSize: string;
  rowHeightToken: string;
  iconToken: string;
  activePane: string | null;
  splitRatio: number | null;
  panes: Record<string, {
    rowCount: number;
    cursor: string | null;
    selected: string[];
    rows: Array<{ label: string | null; y: number; height: number }>;
    sort: string[];
    breadcrumbs: string;
  }>;
  regions: Record<string, { rect: [number, number, number, number]; label: string | null } | null>;
  contrastProbes: Record<string, { color: string; backgroundColor: string } | null>;
}

let desktop: RunningDesktop | undefined;
let fixture: VisualReferenceFixture | undefined;

/** State shared sequentially between the tests in this file (workers: 1). */
let workspaceState: GatheredState | undefined;
let workspaceCaptures: RgbaImage[] = [];
let calibratedTolerance: RegionTolerance | undefined;

const calibrationDir = join(EVIDENCE_DIR, "calibration");
const negativeProofDir = join(EVIDENCE_DIR, "negative-proof");
const baselinesDir = join(EVIDENCE_DIR, "baselines");

function regionBounds(state: GatheredState, id: string): RegionBounds {
  const region = state.regions[id];
  if (!region) {
    throw new Error(`region ${id} is absent from the live DOM`);
  }
  return roundBounds(region.rect);
}

async function waitForIconsSettled(page: { evaluate: (script: string) => Promise<unknown> }) {
  let previous: string | undefined;
  await expect(async () => {
    const current = String(await page.evaluate(ICON_SIGNATURE_SCRIPT));
    const before = previous;
    previous = current;
    expect(current.length, "no row icons in the DOM at all").toBeGreaterThan(2);
    expect(before, "icon signature must be identical across two consecutive polls").toBe(current);
  }).toPass({ timeout: 30_000, intervals: [500, 1_000, 2_000] });
}

test.beforeAll(async () => {
  fixture = await createVisualReferenceFixture({ theme: "light" });
  desktop = await startDesktopWithFixture(fixture, 60_000, CHILD_ENV);
  await mkdir(join(calibrationDir, "regions"), { recursive: true });
  await mkdir(negativeProofDir, { recursive: true });
  await mkdir(baselinesDir, { recursive: true });
});

test.afterAll(async () => {
  if (desktop) {
    await stopDesktop(desktop.process);
    await rm(desktop.fixture.isolation, { recursive: true, force: true });
  }
});

test.describe("deterministic visual comparison harness", () => {
  test.use({ mode: "tauri" });

  test("pins state, verifies the binary, and calibrates repeated-capture tolerances", async ({
    tauriPage,
  }) => {
    test.setTimeout(180_000);
    if (!desktop || !fixture) throw new Error("desktop did not start");

    const page = await tauriPage.waitForWindow((w) => w.label === "main" || w.visible, {
      timeout: 30_000,
    });
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    // --- Pin navigation state through real product input --------------------
    // Both panes open the fixture root holding exactly `backup/` and
    // `project/`; enter project on the left and backup on the right, then
    // return focus to the left pane's first row.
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

    const state = (await page.evaluate(GATHER_SCRIPT)) as GatheredState;
    workspaceState = state;

    // --- Environment: pinned, recorded, and asserted -------------------------
    expect(state.theme).toBe("light");
    expect(state.density).toBe("default");
    expect(state.iconSize).toBe("medium");
    expect(state.activePane).toBe("left");
    expect(state.panes.left.selected).toEqual([]);
    expect(state.panes.right.selected).toEqual([]);
    expect(state.panes.left.cursor).toBe(fixture.projectEntries[0]!.name);
    expect(state.panes.right.cursor).toBe(fixture.backupEntries[0]!.name);
    expect(state.panes.left.rows.map((r) => r.label)).toEqual(
      fixture.projectEntries.slice(0, state.panes.left.rows.length).map((e) => e.name),
    );

    const assetCheck = await verifyBinaryFrontendAssets(desktop.binary);
    for (const asset of assetCheck.assets) {
      expect(
        asset.embeddedInBinary,
        `binary does not embed current ${asset.file} — rebuild quickthorn-desktop after npm run build`,
      ).toBe(true);
    }

    // --- Repeated captures of the unchanged state ----------------------------
    const capturePaths: string[] = [];
    workspaceCaptures = [];
    for (let i = 1; i <= 3; i += 1) {
      const path = join(calibrationDir, `capture-${i}.png`);
      await page.screenshot({ path, type: "png" });
      capturePaths.push(path);
      workspaceCaptures.push(await decodePng(path));
    }
    const raster = await pngSize(capturePaths[0]!);
    expect([raster.width, raster.height]).toEqual([
      Math.round(state.viewport[0] * state.dpr),
      Math.round(state.viewport[1] * state.dpr),
    ]);
    expect(workspaceCaptures[0]!.width).toBe(raster.width);

    // --- Calibration: pairwise full-frame + per-region -----------------------
    const pairs: Array<[number, number]> = [[0, 1], [1, 2], [0, 2]];
    const pairStats: Record<string, unknown> = {};
    let observedMaxDelta = 0;
    let observedMaxMismatchPixels = 0;
    for (const [a, b] of pairs) {
      const stats = compareRegionImages(workspaceCaptures[a]!, workspaceCaptures[b]!, SANITY_TOLERANCE);
      pairStats[`capture-${a + 1}-vs-${b + 1}`] = stats;
      observedMaxDelta = Math.max(observedMaxDelta, stats.maxChannelDelta);
      observedMaxMismatchPixels = Math.max(observedMaxMismatchPixels, stats.mismatchPixels);
      expect(stats.pass, `full-frame sanity capture-${a + 1} vs capture-${b + 1}`).toBe(true);
    }

    const regionIds = Object.keys(state.regions).filter((id) => state.regions[id] !== null);
    const regionStats: Record<string, unknown> = {};
    for (const id of regionIds) {
      const bounds = regionBounds(state, id);
      const perPair: Record<string, unknown> = {};
      for (const [a, b] of pairs) {
        const stats = compareRegionImages(
          cropRegion(workspaceCaptures[a]!, bounds),
          cropRegion(workspaceCaptures[b]!, bounds),
          SANITY_TOLERANCE,
        );
        perPair[`capture-${a + 1}-vs-${b + 1}`] = stats;
        observedMaxDelta = Math.max(observedMaxDelta, stats.maxChannelDelta);
        observedMaxMismatchPixels = Math.max(observedMaxMismatchPixels, stats.mismatchPixels);
        expect(stats.pass, `region ${id} sanity capture-${a + 1} vs capture-${b + 1}`).toBe(true);
      }
      // Region evidence: crops from the first two captures plus diff/overlay.
      const cropA = cropRegion(workspaceCaptures[0]!, bounds);
      const cropB = cropRegion(workspaceCaptures[1]!, bounds);
      await encodePng(cropA, join(calibrationDir, "regions", `${id}-a.png`));
      await encodePng(cropB, join(calibrationDir, "regions", `${id}-b.png`));
      await encodePng(differenceImage(cropA, cropB), join(calibrationDir, "regions", `${id}-diff.png`));
      await encodePng(
        overlayImage(cropA, cropB, SANITY_TOLERANCE),
        join(calibrationDir, "regions", `${id}-overlay.png`),
      );
      regionStats[id] = { bounds: [bounds.x, bounds.y, bounds.width, bounds.height], pairs: perPair };
    }

    // Tolerance derived from the UNCHANGED product's repeated captures, with
    // a pre-registered floor for software-rasterizer noise. Never chosen
    // after looking at redesign errors — none exist yet.
    calibratedTolerance = {
      maxChannelDelta: Math.max(TOLERANCE_FLOOR, observedMaxDelta),
      maxMismatchRatio: 0,
    };

    await writeEvidenceJson("calibration/calibration.json", {
      status: "calibrated from repeated captures of the unchanged current product",
      captures: capturePaths.map((p) => p.slice(EVIDENCE_DIR.length + 1)),
      sanityTolerancePreRegistered: SANITY_TOLERANCE,
      fullFramePairs: pairStats,
      regions: regionStats,
      observedMaxChannelDelta: observedMaxDelta,
      observedMaxMismatchPixels,
      chosenTolerance: calibratedTolerance,
      rationale:
        `maxChannelDelta = max(${TOLERANCE_FLOOR} floor, observed ${observedMaxDelta}); ` +
        "maxMismatchRatio = 0 — unchanged renders must not exceed the calibrated channel bound anywhere.",
    });

    // --- Environment record --------------------------------------------------
    const environment = await collectEnvironment({
      binaryPath: desktop.binary,
      purpose:
        "Canonical pinned environment for workspace-visual-foundation tasks 2.1-2.3; diagnostic, not acceptance.",
      childEnv: CHILD_ENV,
    });
    await writeEvidenceJson("capture-environment.json", {
      ...environment,
      runtime: {
        cssViewport: state.viewport,
        dpr: state.dpr,
        rasterSize: [raster.width, raster.height],
        computedFontFamily: state.fontFamily,
        computedFontSize: state.fontSize,
        theme: state.theme,
        density: state.density,
        iconSize: state.iconSize,
        rowHeightToken: state.rowHeightToken,
        iconToken: state.iconToken,
        activePane: state.activePane,
        splitRatio: state.splitRatio,
        panes: state.panes,
      },
      fixture: {
        projectEntries: fixture.projectEntries,
        backupEntries: fixture.backupEntries,
        settings: await readFile(fixture.settingsFile, "utf8"),
      },
      screenshots: {
        calibration: capturePaths.map((p) => p.slice(EVIDENCE_DIR.length + 1)),
      },
    });
  });

  test("rejects an intentionally shifted region so comparison cannot pass vacuously", async () => {
    if (!workspaceState || workspaceCaptures.length < 2 || !calibratedTolerance) {
      throw new Error("calibration test must run first");
    }
    const [captureA, captureB] = workspaceCaptures;
    const tolerance = calibratedTolerance;
    const report: Record<string, unknown> = {};

    for (const id of NEGATIVE_PROOF_REGIONS) {
      const bounds = regionBounds(workspaceState, id);
      const shifted: RegionBounds = { ...bounds, y: bounds.y + NEGATIVE_SHIFT_PX };
      if (shifted.y + shifted.height > captureB!.height) {
        throw new Error(`shifted bounds for ${id} leave the raster`);
      }
      const actualCrop = cropRegion(captureA!, bounds);
      const shiftedCrop = cropRegion(captureB!, shifted);

      // Control: the unshifted comparison must pass at the same tolerance,
      // so the rejection below is attributable to the shift alone.
      const unshifted = compareRegionImages(actualCrop, cropRegion(captureB!, bounds), tolerance);
      expect(unshifted.pass, `control comparison for ${id} must pass before the shift`).toBe(true);

      const verdict = compareRegionImages(actualCrop, shiftedCrop, tolerance);
      await encodePng(
        differenceImage(actualCrop, shiftedCrop),
        join(negativeProofDir, `${id}-shifted-diff.png`),
      );
      await encodePng(
        overlayImage(actualCrop, shiftedCrop, tolerance),
        join(negativeProofDir, `${id}-shifted-overlay.png`),
      );
      report[id] = {
        bounds: [bounds.x, bounds.y, bounds.width, bounds.height],
        shiftPx: NEGATIVE_SHIFT_PX,
        unshifted,
        shifted: verdict,
      };
      expect(
        verdict.pass,
        `region ${id} shifted by ${NEGATIVE_SHIFT_PX}px must be REJECTED (got ` +
          `${verdict.mismatchPixels}/${verdict.totalPixels} mismatches, maxDelta ${verdict.maxChannelDelta})`,
      ).toBe(false);
    }

    await writeEvidenceJson("negative-proof/negative-proof.json", {
      status: "all structural regions rejected at the calibrated tolerance",
      tolerance,
      shiftPx: NEGATIVE_SHIFT_PX,
      regions: report,
      note: "Flat regions (empty activity/statusbar interiors) cannot reject a shift; the proof uses only regions with guaranteed structure.",
    });
  });

  test("records diagnostic baselines of the current product (not accepted goldens)", async ({
    tauriPage,
  }) => {
    test.setTimeout(120_000);
    if (!desktop || !fixture || !workspaceState || workspaceCaptures.length === 0) {
      throw new Error("calibration test must run first");
    }
    const page = await tauriPage.waitForWindow((w) => w.label === "main" || w.visible, {
      timeout: 30_000,
    });

    const contrastReport: Record<string, unknown> = {};
    for (const [id, probe] of Object.entries(workspaceState.contrastProbes)) {
      if (!probe) {
        contrastReport[id] = null;
        continue;
      }
      contrastReport[id] = {
        ...probe,
        contrastRatio: contrastRatio(parseCssColor(probe.color), parseCssColor(probe.backgroundColor)),
      };
    }

    await copyFile(
      join(calibrationDir, "capture-1.png"),
      join(baselinesDir, "diagnostic-daylight-workspace.png"),
    );
    await writeEvidenceJson("baselines/diagnostic-daylight-workspace.geometry.json", {
      status: "diagnostic baseline of the unchanged current product; NOT an accepted redesign golden",
      capture: "calibration/capture-1.png",
      theme: workspaceState.theme,
      regions: workspaceState.regions,
      rows: workspaceState.panes.left.rows,
      contrast: contrastReport,
    });

    // Settings (Appearance) view in Daylight.
    await page.keyboard.press("Control+P");
    await page.keyboard.type("Open Settings");
    await expect(page.locator('.shell-overlay__row--active', { hasText: "Open Settings" })).toBeVisible();
    await page.keyboard.press("Enter");
    await expect(page.locator('[data-testid="appearance-theme-list"]')).toBeVisible({
      timeout: 15_000,
    });
    const settingsGeometry = (await page.evaluate(`(() => {
      const rectOf = (el) => { const r = el.getBoundingClientRect(); return [r.x, r.y, r.width, r.height]; };
      const overlay = document.querySelector('[data-testid="appearance-theme-list"]')?.closest(".shell-overlay");
      return {
        viewport: [innerWidth, innerHeight],
        dpr: devicePixelRatio,
        theme: document.documentElement.getAttribute("data-theme"),
        overlay: overlay ? rectOf(overlay) : null,
        themeList: rectOf(document.querySelector('[data-testid="appearance-theme-list"]')),
        densityList: rectOf(document.querySelector('[data-testid="appearance-density-list"]')),
        iconSizeList: rectOf(document.querySelector('[data-testid="appearance-icon-size-list"]')),
      };
    })()`)) as Record<string, unknown>;
    await page.screenshot({ path: join(baselinesDir, "diagnostic-daylight-settings.png"), type: "png" });
    await writeEvidenceJson("baselines/diagnostic-daylight-settings.geometry.json", {
      status: "diagnostic baseline of the unchanged current product; NOT an accepted redesign golden",
      ...settingsGeometry,
    });

    // Night workspace via the real Appearance theme tile.
    await page.locator('[data-testid="appearance-theme-night-quickthorn"]').click();
    await expect(async () => {
      expect(await page.getAttribute("html", "data-theme")).toBe("night-quickthorn");
    }).toPass({ timeout: 15_000 });
    await page.keyboard.press("Escape");
    await expect(page.locator('[data-testid="appearance-theme-list"]')).toBeHidden({
      timeout: 15_000,
    });
    await waitForIconsSettled(page);
    const nightState = (await page.evaluate(GATHER_SCRIPT)) as GatheredState;
    expect(nightState.theme).toBe("night-quickthorn");
    expect(await readFile(desktop.fixture.settingsFile, "utf8")).toContain('theme = "night-quickthorn"');
    await page.screenshot({ path: join(baselinesDir, "diagnostic-night-workspace.png"), type: "png" });
    await writeEvidenceJson("baselines/diagnostic-night-workspace.geometry.json", {
      status: "diagnostic baseline of the unchanged current product; NOT an accepted redesign golden",
      theme: nightState.theme,
      regions: nightState.regions,
      rows: nightState.panes.left.rows,
    });
  });
});
