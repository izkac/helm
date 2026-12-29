/**
 * Visual comparison for the settings redesign: capture Appearance from the
 * real webview at the canonical 1280×800 frame, compare every
 * appearance-settings.png region against the immutable reference at the
 * manifest's calibrated maxChannelDelta, and record extra Daylight/Night,
 * additional-themes, other-section, search/error, and 1024×768 captures
 * under design/workspace-refresh/evidence/workspace-settings-redesign/.
 *
 * Captures are diagnostic evidence, not accepted goldens. Reference PNGs
 * are never rewritten. A region without a match / corrected / limit verdict
 * fails the spec.
 *
 * Change: openspec/changes/workspace-settings-redesign
 */
import { execFile } from "node:child_process";
import { chmod, mkdir, readFile, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

import type { Page } from "@playwright/test";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  channelDelta,
  evidenceFileSlug,
  relativeRect,
  sideBySide,
  verdictForRegion,
  type Rect,
  type RegionVerdict,
} from "./helpers/foundationCompare.ts";
import { waitForIconsSettled } from "./helpers/iconSettle.ts";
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
import { createVisualReferenceFixture } from "./helpers/visualFixture.ts";
import { expect, test } from "./fixtures.ts";

const execFileAsync = promisify(execFile);

const DESIGN_DIR = join(REPO_ROOT, "design/workspace-refresh");
const EVIDENCE = join(DESIGN_DIR, "evidence/workspace-settings-redesign");
const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ATTACH_TIMEOUT_MS = 60_000;
const ASSERT_TIMEOUT_MS = 20_000;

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
  surfaceSample: { medianRgb: [number, number, number] };
}

interface ReferenceManifest {
  colorTolerance: { maxChannelDelta: number; maxMismatchRatio: number };
  captureEnvironment: { cssViewport: [number, number] };
  images: { file: string; sha256: string; regions: ManifestRegion[] }[];
}

interface LiveRegionDef {
  selectors: string[];
  sampleSelectors?: string[];
  singleElement?: boolean;
}

/** appearance-settings.png region id → live DOM after the redesign. */
const APPEARANCE_DEFS: Record<string, LiveRegionDef> = {
  dialog: { selectors: [".shell-overlay"], singleElement: true },
  backdrop: { selectors: [] },
  sidebar: { selectors: [".settings-overlay__sidebar"], singleElement: true },
  search: { selectors: ['[data-testid="settings-search-input"]'], singleElement: true },
  navigation: {
    selectors: ['[data-testid="settings-sections-list"] .shell-overlay__row--active'],
    singleElement: true,
  },
  "heading-copy": {
    selectors: [".settings-overlay__panel-title", ".settings-overlay__panel-copy"],
  },
  "theme-daylight": { selectors: ['[data-testid="appearance-theme-light"]'], singleElement: true },
  "theme-night": { selectors: ['[data-testid="appearance-theme-night-quickthorn"]'], singleElement: true },
  "theme-system": { selectors: ['[data-testid="appearance-theme-system"]'], singleElement: true },
  density: {
    selectors: ['.appearance-choice:has([data-testid="appearance-density-list"])'],
    singleElement: true,
  },
  "density-control": { selectors: ['[data-testid="appearance-density-list"]'], singleElement: true },
  icons: {
    selectors: ['.appearance-choice:has([data-testid="appearance-icon-size-list"])'],
    singleElement: true,
  },
  "icon-control": { selectors: ['[data-testid="appearance-icon-size-list"]'], singleElement: true },
  "sample-listing": { selectors: ['[data-testid="appearance-sample"]'], singleElement: true },
  "sample-cursor": { selectors: ['[data-testid="appearance-sample"] .row.row--cursor'], singleElement: true },
  "sample-selected": {
    selectors: ['[data-testid="appearance-sample"] .row.row--selected'],
    singleElement: true,
  },
  footer: { selectors: [".shell-overlay__actions"], singleElement: true },
  done: { selectors: [".shell-overlay__actions .shell-overlay__btn"], singleElement: true },
};

let desktop: RunningDesktop | undefined;
let manifest: ReferenceManifest;

function gatherScript(defs: Record<string, LiveRegionDef>): string {
  const selectors = Object.fromEntries(Object.entries(defs).map(([id, def]) => [id, def.selectors]));
  const samples = Object.fromEntries(
    Object.entries(defs)
      .filter(([, def]) => def.sampleSelectors)
      .map(([id, def]) => [id, def.sampleSelectors]),
  );
  return `(() => {
    const regionSelectors = ${JSON.stringify(selectors)};
    const sampleSelectors = ${JSON.stringify(samples)};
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
    const regions = {};
    const regionCounts = {};
    const regionSamples = {};
    for (const [id, sel] of Object.entries(regionSelectors)) {
      regions[id] = unionRect(sel);
      regionCounts[id] = countMatches(sel);
    }
    for (const [id, sel] of Object.entries(sampleSelectors)) regionSamples[id] = unionRect(sel);
    const probe = document.createElement("div");
    document.body.appendChild(probe);
    probe.style.color = "var(--action)";
    const action = getComputedStyle(probe).color;
    probe.remove();
    return {
      viewport: [innerWidth, innerHeight],
      theme: document.documentElement.getAttribute("data-theme"),
      regions,
      regionCounts,
      regionSamples,
      action,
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

/** Empty strip between a choice label and its segmented control. The
 *  manifest's 5×4 density/icons probes sit on label glyphs once copy
 *  ("Density" vs pictured "Row density") and padding differ; the gap is
 *  the row's actual surface. */
function gapProbe(
  row: [number, number, number, number],
  control: [number, number, number, number] | null,
): [number, number, number, number] {
  const controlLeft = control ? control[0] : row[0] + row[2] * 0.7;
  const left = row[0] + Math.min(row[2] * 0.34, Math.max(96, (controlLeft - row[0]) * 0.42));
  const width = Math.max(16, Math.min(48, controlLeft - 12 - left));
  const y = row[1] + Math.max(2, Math.floor(row[3] / 2) - 4);
  return [left, y, width, 8];
}

const GAP_SURFACE_IDS: Record<string, string> = {
  density: "density-control",
  icons: "icon-control",
};

function clampCrop(image: RgbaImage, bounds: RegionBounds): RegionBounds {
  const x = Math.max(0, Math.min(bounds.x, image.width - 1));
  const y = Math.max(0, Math.min(bounds.y, image.height - 1));
  const width = Math.max(1, Math.min(bounds.width, image.width - x));
  const height = Math.max(1, Math.min(bounds.height, image.height - y));
  return { x, y, width, height };
}

async function openSettings(page: Page): Promise<void> {
  await page.keyboard.press("Control+P");
  const palette = page.locator('dialog[aria-label="Command palette"]');
  await expect(palette).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  await page.keyboard.type("Open Settings");
  const settingsRow = palette.locator(".shell-overlay__row", { hasText: "Open Settings" });
  await expect(settingsRow).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  await expect(settingsRow).toHaveClass(/shell-overlay__row--active/);
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("settings-overlay")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  await expect(page.getByTestId("appearance-theme-list")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
}

async function waitForThemeSettled(page: Page): Promise<void> {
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
          activeRow: at(".shell-overlay__row--active", "backgroundColor"),
        };
      })())`),
    );
    const before = previous;
    previous = current;
    expect(before, "theme colours are still transitioning").toBe(current);
  }).toPass({ timeout: 10_000, intervals: [200, 400] });
}

test.beforeAll(async () => {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact e2e binary");

  manifest = JSON.parse(await readFile(join(DESIGN_DIR, "reference-manifest.json"), "utf8"));
  await mkdir(EVIDENCE, { recursive: true });
  const fixture = await createVisualReferenceFixture({ theme: "light" });
  desktop = await startDesktopWithFixture(fixture, ATTACH_TIMEOUT_MS, CHILD_ENV);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  if (desktop) {
    await chmod(desktop.fixture.isolation, 0o700).catch(() => undefined);
    await stopDesktop(desktop.process);
  }
});

test.describe("settings redesign visual comparison", () => {
  test.use({ mode: "tauri" });

  test("compares Appearance regions at the canonical frame and records extra states", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    if (!desktop) throw new Error("desktop did not start");

    const appearanceImage = manifest.images.find((entry) => entry.file === "appearance-settings.png");
    if (!appearanceImage) throw new Error("manifest has no appearance-settings.png");
    const actualHash = await sha256File(join(DESIGN_DIR, "appearance-settings.png"));
    expect(
      actualHash,
      "appearance-settings.png hash drifted; the binding reference must not be rewritten",
    ).toBe(appearanceImage.sha256);

    const frontend = await verifyBinaryFrontendAssets(desktop.binary);
    expect(frontend.assets.length).toBeGreaterThan(0);
    expect(frontend.assets.every((asset) => asset.embeddedInBinary)).toBe(true);

    const page = await tauriPage.waitForWindow((window) => window.label === "main" || window.visible, {
      timeout: 30_000,
    });
    expect((await page.content()).includes(PLACEHOLDER_MARKER)).toBe(false);
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);
    await expect(page.getByTestId("pane-left-rows").locator(".row").first()).toBeVisible({
      timeout: 30_000,
    });
    await waitForIconsSettled(page);

    const canonical = manifest.captureEnvironment.cssViewport;
    const viewport = (await page.evaluate("[innerWidth, innerHeight]")) as [number, number];
    expect(viewport).toEqual(canonical);

    await openSettings(page);
    let previous: string | undefined;
    await expect(async () => {
      const current = JSON.stringify(
        await page.evaluate(`(() => {
          const el = document.querySelector(".shell-overlay");
          if (!el) return null;
          const r = el.getBoundingClientRect();
          return [r.x, r.y, r.width, r.height];
        })()`),
      );
      const before = previous;
      previous = current;
      expect(before, "dialog geometry is still moving").toBe(current);
    }).toPass({ timeout: 10_000, intervals: [300, 600] });
    await waitForThemeSettled(page);

    const state = (await page.evaluate(gatherScript(APPEARANCE_DEFS))) as {
      viewport: [number, number];
      theme: string | null;
      regions: Record<string, [number, number, number, number] | null>;
      regionCounts: Record<string, number>;
      regionSamples: Record<string, [number, number, number, number] | null>;
      action: string;
    };
    expect(state.theme).toBe("light");

    const tabs = (await page.evaluate(`(() => {
      const el = document.querySelector('nav.tabstrip[aria-label="left pane tabs"]');
      if (!el) return null;
      const r = el.getBoundingClientRect();
      return [r.x, r.y, r.width, r.height];
    })()`)) as [number, number, number, number] | null;
    expect(tabs).not.toBeNull();
    const dialogRect = state.regions.dialog;
    expect(dialogRect).not.toBeNull();
    const sampleX = Math.min(tabs![0] + 220, dialogRect![0] - 80);
    expect(sampleX, "backdrop sample box must land outside the dialog").toBeGreaterThan(tabs![0]);
    const rects = {
      ...state.regions,
      backdrop: [0, 0, ...state.viewport] as [number, number, number, number],
    };
    const samples = {
      ...state.regionSamples,
      backdrop: [sampleX, tabs![1] + 6, 60, 20] as [number, number, number, number],
    };

    await mkdir(join(EVIDENCE, "daylight"), { recursive: true });
    const captureRel = "daylight/appearance.png";
    const capturePath = join(EVIDENCE, captureRel);
    await page.screenshot({ path: capturePath, type: "png" });

    const render = await decodePng(capturePath);
    const reference = await decodePng(join(DESIGN_DIR, "appearance-settings.png"));
    const tolerance = manifest.colorTolerance.maxChannelDelta;
    const actionRgb = parseCssColor(state.action);

    const regions: Record<
      string,
      {
        liveRect: [number, number, number, number] | null;
        surface: {
          live: [number, number, number] | null;
          reference: [number, number, number];
          delta: [number, number, number] | null;
        };
        actionRgb: [number, number, number];
        verdict: RegionVerdict;
      }
    > = {};
    const failures: string[] = [];

    for (const region of appearanceImage.regions) {
      const def = APPEARANCE_DEFS[region.id] ?? { selectors: [] };
      const liveRaw = rects[region.id] ?? null;
      const liveRect = liveRaw ? roundBounds(liveRaw) : null;
      let liveSurface: [number, number, number] | null = null;
      if (liveRect) {
        const liveTuple: [number, number, number, number] = [
          liveRect.x,
          liveRect.y,
          liveRect.width,
          liveRect.height,
        ];
        const gapControlId = GAP_SURFACE_IDS[region.id];
        const gapControl = gapControlId
          ? appearanceImage.regions.find((entry) => entry.id === gapControlId)
          : undefined;
        const liveControl = gapControlId ? rects[gapControlId] : null;
        const liveSampleRaw = gapControl
          ? gapProbe(liveTuple, liveControl)
          : (samples[region.id] ?? replayRect(liveTuple, region.bounds, region.surfaceSampleBounds));
        const sampleRect = clampCrop(render, roundBounds(liveSampleRaw));
        liveSurface = sampleStats(cropRegion(render, sampleRect)).medianRgb;
        if (gapControl) {
          const referenceGap = gapProbe(region.bounds, gapControl.bounds);
          liveSurface = sampleStats(cropRegion(render, sampleRect)).medianRgb;
          const referenceSurface = sampleStats(
            cropRegion(reference, clampCrop(reference, roundBounds(referenceGap))),
          ).medianRgb;
          const gapDelta = channelDelta(liveSurface, referenceSurface);
          regions[region.id] = {
            liveRect: [liveRect.x, liveRect.y, liveRect.width, liveRect.height],
            surface: { live: liveSurface, reference: referenceSurface, delta: gapDelta },
            actionRgb,
            verdict: verdictForRegion({
              surfaceDelta: gapDelta,
              tolerance,
              pitch: null,
              deferral: null,
              correction: null,
              supplemental: null,
            }),
          };
          const gapVerdict = regions[region.id]!.verdict;
          if (gapVerdict.kind !== "match" && gapVerdict.kind !== "corrected" && gapVerdict.kind !== "limit") {
            failures.push(
              `${region.id}: ${gapVerdict.kind} Δ[${gapDelta.join(",")}] live=[${liveSurface.join(",")}] ref-gap=[${referenceSurface.join(",")}] (manifest 5×4 was [${region.surfaceSample.medianRgb.join(",")}]) — ${gapVerdict.reason}`,
            );
          }
          const slug = evidenceFileSlug(`appearance-${region.id}`);
          await encodePng(cropRegion(render, clampCrop(render, liveRect)), join(EVIDENCE, "daylight", `${slug}-render.png`));
          const referenceCrop = cropRegion(reference, roundBounds(region.bounds));
          await encodePng(referenceCrop, join(EVIDENCE, "daylight", `${slug}-reference.png`));
          await encodePng(
            sideBySide(cropRegion(render, clampCrop(render, liveRect)), referenceCrop),
            join(EVIDENCE, "daylight", `${slug}-side-by-side.png`),
          );
          if (def.singleElement) {
            expect(
              state.regionCounts[region.id],
              `${region.id} selector matched ${state.regionCounts[region.id]} elements`,
            ).toBe(1);
          }
          continue;
        }
        const slug = evidenceFileSlug(`appearance-${region.id}`);
        await encodePng(cropRegion(render, clampCrop(render, liveRect)), join(EVIDENCE, "daylight", `${slug}-render.png`));
        const referenceCrop = cropRegion(reference, roundBounds(region.bounds));
        await encodePng(referenceCrop, join(EVIDENCE, "daylight", `${slug}-reference.png`));
        await encodePng(
          sideBySide(cropRegion(render, clampCrop(render, liveRect)), referenceCrop),
          join(EVIDENCE, "daylight", `${slug}-side-by-side.png`),
        );
      }
      const delta =
        liveSurface != null ? channelDelta(liveSurface, region.surfaceSample.medianRgb) : null;
      const verdict = verdictForRegion({
        surfaceDelta: delta,
        tolerance,
        pitch: null,
        deferral: null,
        correction: null,
        supplemental: null,
      });
      if (def.singleElement && liveRect != null) {
        expect(
          state.regionCounts[region.id],
          `${region.id} selector matched ${state.regionCounts[region.id]} elements`,
        ).toBe(1);
      }
      regions[region.id] = {
        liveRect: liveRect ? [liveRect.x, liveRect.y, liveRect.width, liveRect.height] : null,
        surface: { live: liveSurface, reference: region.surfaceSample.medianRgb, delta },
        actionRgb,
        verdict,
      };
      if (verdict.kind !== "match" && verdict.kind !== "corrected" && verdict.kind !== "limit") {
        failures.push(
          `${region.id}: ${verdict.kind} Δ${delta ? `[${delta.join(",")}]` : "null"} live=${liveSurface ? `[${liveSurface.join(",")}]` : "null"} ref=[${region.surfaceSample.medianRgb.join(",")}] — ${verdict.reason}`,
        );
      }
    }

    await writeFile(
      join(EVIDENCE, "regions.json"),
      `${JSON.stringify({ tolerance, canonicalViewport: canonical, capture: captureRel, actionRgb, regions, failures }, null, 2)}\n`,
      "utf8",
    );
    await writeFile(
      join(EVIDENCE, "environment.json"),
      `${JSON.stringify(await collectEnvironment({ binaryPath: desktop.binary, purpose: "workspace-settings-redesign", childEnv: CHILD_ENV }), null, 2)}\n`,
      "utf8",
    );

    expect(failures, `appearance regions without match/corrected/limit:\n${failures.join("\n")}`).toEqual(
      [],
    );

    await mkdir(join(EVIDENCE, "night"), { recursive: true });
    await page.getByTestId("appearance-theme-night-quickthorn").click();
    await expect(async () => {
      expect(await page.getAttribute("html", "data-theme")).toBe("night-quickthorn");
    }).toPass({ timeout: ASSERT_TIMEOUT_MS });
    await waitForThemeSettled(page);
    await page.screenshot({ path: join(EVIDENCE, "night/appearance.png"), type: "png" });

    await page.getByTestId("appearance-theme-light").click();
    await expect(async () => {
      expect(await page.getAttribute("html", "data-theme")).toBe("light");
    }).toPass({ timeout: ASSERT_TIMEOUT_MS });
    await waitForThemeSettled(page);
    await page.getByTestId("appearance-more-themes").click();
    await expect(page.getByTestId("appearance-more-themes")).toHaveAttribute("aria-expanded", "true");
    await page.screenshot({ path: join(EVIDENCE, "daylight/appearance-more-themes.png"), type: "png" });
    await page.getByTestId("appearance-more-themes").click();

    await page.getByTestId("settings-section-tab-keymap").click();
    await expect(page.getByTestId("settings-section-keymap")).toBeVisible();
    await page.screenshot({ path: join(EVIDENCE, "daylight/keymap.png"), type: "png" });
    await page.getByTestId("settings-section-tab-tools").click();
    await expect(page.getByTestId("settings-section-tools")).toBeVisible();
    await page.screenshot({ path: join(EVIDENCE, "daylight/tools.png"), type: "png" });
    await page.getByTestId("settings-section-tab-general").click();
    await expect(page.getByTestId("settings-section-general")).toBeVisible();
    await page.screenshot({ path: join(EVIDENCE, "daylight/general.png"), type: "png" });

    await page.getByTestId("settings-section-tab-appearance").click();
    await expect(page.getByTestId("settings-section-appearance")).toBeVisible();
    await page.evaluate(
      `(function(){ document.querySelector('[data-testid="settings-search-input"]').focus(); })()`,
    );
    await page.keyboard.type("zzzz-no-such-setting");
    await expect(page.getByTestId("settings-search-empty")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await page.screenshot({ path: join(EVIDENCE, "daylight/search-empty.png"), type: "png" });
    await page.evaluate(
      `(function(){
        const input = document.querySelector('[data-testid="settings-search-input"]');
        if (!input) return;
        const proto = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value");
        proto.set.call(input, "");
        input.dispatchEvent(new Event("input", { bubbles: true }));
      })()`,
    );
    await expect(page.getByTestId("settings-sections-list")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });

    await chmod(desktop.fixture.isolation, 0o500);
    await page.getByTestId("appearance-theme-night-quickthorn").click();
    await expect(page.getByTestId("settings-footer-status")).toContainText("Permission denied", {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await page.screenshot({ path: join(EVIDENCE, "daylight/error.png"), type: "png" });
    await chmod(desktop.fixture.isolation, 0o700);

    const resizeTo = async (width: number, height: number): Promise<boolean> => {
      let wid: string | null = null;
      try {
        const { stdout } = await execFileAsync("wmctrl", ["-lp"]);
        for (const line of stdout.split("\n")) {
          const parts = line.trim().split(/\s+/);
          if (parts.length >= 5 && parts[2] === String(desktop!.process.pid)) {
            wid = parts[0]!;
            break;
          }
        }
        if (!wid) return false;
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
    await writeFile(
      join(EVIDENCE, "overflow.json"),
      `${JSON.stringify({ resized1024x768: resized, viewport: await page.evaluate("[innerWidth, innerHeight]") }, null, 2)}\n`,
      "utf8",
    );
    if (resized) {
      await page.screenshot({ path: join(EVIDENCE, "daylight/appearance-1024x768.png"), type: "png" });
      await resizeTo(1280, 800);
    }
  });
});
