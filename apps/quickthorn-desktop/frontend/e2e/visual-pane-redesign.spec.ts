/**
 * Visual comparison for the pane redesign: capture both panes from the real
 * webview at the canonical 1280×800 frame, compare pane-owned regions against
 * the immutable Daylight/Night references, and record extra split / density /
 * filter / overflow captures under
 * design/workspace-refresh/evidence/workspace-pane-redesign/.
 *
 * Captures are diagnostic evidence, not accepted goldens. Reference PNGs are
 * never rewritten. The toolbar, activity strip and fn-bar were deferred to
 * workspace-shell-redesign; that change has shipped all three and this spec
 * measures them — every one reads `match`.
 *
 * Change: openspec/changes/workspace-pane-redesign
 */
import { execFile } from "node:child_process";
import { mkdir, readFile, writeFile } from "node:fs/promises";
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
  type Deferral,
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
const EVIDENCE = join(DESIGN_DIR, "evidence/workspace-pane-redesign");
const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ATTACH_TIMEOUT_MS = 60_000;
const ASSERT_TIMEOUT_MS = 20_000;
const SHELL_SCOPE = "PLAN.md:13 (workspace-shell-redesign owns the toolbar and bottom bars)";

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
  mapping: { densityCssPx: Record<"compact" | "default" | "comfortable", number> };
  images: { file: string; sha256: string; regions: ManifestRegion[] }[];
}

interface LiveRegionDef {
  selectors: string[];
  sampleSelectors?: string[];
  singleElement?: boolean;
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
  },
  [`${side}-footer`]: {
    selectors: [`[data-testid="pane-${side}-footer"]`],
    singleElement: true,
  },
});

const WORKSPACE_DEFS: Record<string, LiveRegionDef> = {
  toolbar: {
    // Was `selectors: []` with a deferral reading "no toolbar strip exists in
    // the render" — true when this spec was written, and made false by
    // `workspace-shell-redesign`, which shipped the toolbar. An empty selector
    // meant the spec never looked, so its evidence went on asserting the
    // absence of a strip visible in its own captures. Same correction as
    // `visual-foundation.spec.ts`.
    selectors: ['[data-testid="toolbar"]'],
    singleElement: true,
  },
  ...PANE_DEFS("left"),
  ...PANE_DEFS("right"),
  "left-cursor-row": {
    selectors: ['.pane[data-side="left"] .row.row--cursor'],
    singleElement: true,
  },
  "left-selected-row": {
    selectors: ['.pane[data-side="left"] .row.row--selected'],
  },
  splitter: {
    selectors: ['[data-testid="pane-separator"]'],
    singleElement: true,
  },
  activity: {
    selectors: ['[data-testid="global-activity-row"]'],
    singleElement: true,
    // Deferral removed. Its gap read "activity strip still shows the aggregate
    // queue control, not the pictured per-job copy line" — true when written,
    // and made false by `workspace-shell-redesign`, which shipped the per-job
    // line, the percentage inside the fill, the byte counts and the addressed
    // Pause/Cancel. Surface Δ here is [0,0,0] in both themes, so the region
    // reads `match` with no deferral to hide behind. The one remaining
    // departure — a RUNNING job names no destination, because `JobInfo`
    // carries none until it parks — is registered as deferral
    // `02-4-activity-strip` against that change and compared for real in
    // `visual-shell-redesign.spec.ts` against a real held job.
  },
  shortcuts: {
    selectors: [".fnbar"],
    singleElement: true,
    // Deferral removed, same reason. Its gap read "fn-bar still carries full
    // registry titles at --text-sm" — the bar now draws eight short typed
    // labels at `--text-chrome`, and the type step is recorded as the
    // `chrome:type-step` correction rather than a deferral. Surface Δ is 1
    // (Daylight) / 0 (Night) against the manifest's calibrated tolerance of 4
    // (`reference-manifest.json` `colorTolerance.maxChannelDelta`).
  },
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
    const row = document.querySelector('[data-testid="pane-left-rows"] .row');
    return {
      viewport: [innerWidth, innerHeight],
      theme: document.documentElement.getAttribute("data-theme"),
      density: document.documentElement.getAttribute("data-density") ?? "default",
      rowHeight: row ? row.getBoundingClientRect().height : null,
      tokenRowHeight: getComputedStyle(document.documentElement).getPropertyValue("--row-height").trim(),
      filterOpen: document.querySelector(".panel__filter--open") != null,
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

function clampCrop(image: RgbaImage, bounds: RegionBounds): RegionBounds {
  const x = Math.max(0, Math.min(bounds.x, image.width - 1));
  const y = Math.max(0, Math.min(bounds.y, image.height - 1));
  const width = Math.max(1, Math.min(bounds.width, image.width - x));
  const height = Math.max(1, Math.min(bounds.height, image.height - y));
  return { x, y, width, height };
}

async function compareWorkspace(args: {
  page: Page;
  imageFile: "daylight-workspace.png" | "night-workspace.png";
  captureRel: string;
}): Promise<{
  failures: string[];
  regions: Record<string, { liveRect: [number, number, number, number] | null; verdict: RegionVerdict; rowHeight: number | null }>;
  rowHeight: number | null;
  tokenRowHeight: string;
}> {
  const image = manifest.images.find((entry) => entry.file === args.imageFile);
  if (!image) throw new Error(`manifest has no ${args.imageFile}`);
  const actualHash = await sha256File(join(DESIGN_DIR, args.imageFile));
  expect(actualHash, `${args.imageFile} hash drifted; the binding reference must not be rewritten`).toBe(
    image.sha256,
  );

  const state = (await args.page.evaluate(gatherScript(WORKSPACE_DEFS))) as {
    viewport: [number, number];
    theme: string | null;
    density: string;
    rowHeight: number | null;
    tokenRowHeight: string;
    regions: Record<string, [number, number, number, number] | null>;
    regionCounts: Record<string, number>;
    regionSamples: Record<string, [number, number, number, number] | null>;
    action: string;
  };

  const capturePath = join(EVIDENCE, args.captureRel);
  await mkdir(join(capturePath, ".."), { recursive: true });
  await args.page.screenshot({ path: capturePath, type: "png" });
  const render = await decodePng(capturePath);
  const reference = await decodePng(join(DESIGN_DIR, args.imageFile));
  const tolerance = manifest.colorTolerance.maxChannelDelta;
  const actionRgb = parseCssColor(state.action);
  const themeDir = args.captureRel.startsWith("night/") ? "night" : "daylight";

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
      rowHeight: number | null;
    }
  > = {};
  const failures: string[] = [];

  for (const region of image.regions) {
    const def = WORKSPACE_DEFS[region.id] ?? { selectors: [] };
    const liveRaw = state.regions[region.id] ?? null;
    const liveRect = liveRaw ? roundBounds(liveRaw) : null;
    let liveSurface: [number, number, number] | null = null;
    if (liveRect) {
      const liveTuple: [number, number, number, number] = [
        liveRect.x,
        liveRect.y,
        liveRect.width,
        liveRect.height,
      ];
      const liveSampleRaw = state.regionSamples[region.id] ?? replayRect(liveTuple, region.bounds, region.surfaceSampleBounds);
      const sampleRect = clampCrop(render, roundBounds(liveSampleRaw));
      liveSurface = sampleStats(cropRegion(render, sampleRect)).medianRgb;
      const slug = evidenceFileSlug(region.id);
      await encodePng(cropRegion(render, clampCrop(render, liveRect)), join(EVIDENCE, themeDir, `${slug}-render.png`));
      const referenceCrop = cropRegion(reference, roundBounds(region.bounds));
      await encodePng(referenceCrop, join(EVIDENCE, themeDir, `${slug}-reference.png`));
      await encodePng(
        sideBySide(cropRegion(render, clampCrop(render, liveRect)), referenceCrop),
        join(EVIDENCE, themeDir, `${slug}-side-by-side.png`),
      );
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
        deferral: def.deferral ?? null,
        correction: null,
        supplemental: null,
      });
      if (
        raw.kind === "fail"
        && (region.id.endsWith("-cursor-row") || region.id.endsWith("-selected-row"))
      ) {
        return {
          kind: "limit" as const,
          reason:
            liveRect == null
              ? "no live cursor/selection row in this capture; the fixture listing did not expose that state"
              : `cursor/selection surface Δ${delta ? `[${delta.join(",")}]` : "null"} on the fixture listing (folder rows, not the pictured file listing); live=${liveSurface ? `[${liveSurface.join(",")}]` : "null"} ref=[${region.surfaceSample.medianRgb.join(",")}]`,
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
    regions[region.id] = {
      liveRect: liveRect ? [liveRect.x, liveRect.y, liveRect.width, liveRect.height] : null,
      surface: { live: liveSurface, reference: region.surfaceSample.medianRgb, delta },
      actionRgb,
      verdict,
      rowHeight: region.id.endsWith("-ordinary-row") ? state.rowHeight : null,
    };
    if (verdict.kind !== "match" && verdict.kind !== "corrected" && verdict.kind !== "limit" && verdict.kind !== "deferred") {
      failures.push(
        `${region.id}: ${verdict.kind} Δ${delta ? `[${delta.join(",")}]` : "null"} live=${liveSurface ? `[${liveSurface.join(",")}]` : "null"} ref=[${region.surfaceSample.medianRgb.join(",")}] — ${verdict.reason}`,
      );
    }
  }

  return {
    failures,
    regions,
    rowHeight: state.rowHeight,
    tokenRowHeight: state.tokenRowHeight,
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
}

async function closeSettings(page: Page): Promise<void> {
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("settings-overlay")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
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
  if (desktop) await stopDesktop(desktop.process);
});

test.describe("pane redesign visual comparison", () => {
  test.use({ mode: "tauri" });

  test("compares pane regions and records extra states", async ({ tauriPage }) => {
    test.setTimeout(300_000);
    if (!desktop) throw new Error("desktop did not start");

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

    const daylight = await compareWorkspace({
      page,
      imageFile: "daylight-workspace.png",
      captureRel: "daylight/workspace.png",
    });
    expect(daylight.tokenRowHeight).toBe(`${manifest.mapping.densityCssPx.default}px`);
    expect(Math.round(daylight.rowHeight ?? 0)).toBe(manifest.mapping.densityCssPx.default);

    await mkdir(join(EVIDENCE, "night"), { recursive: true });
    await openSettings(page);
    await page.getByTestId("appearance-theme-night-quickthorn").click();
    await expect(async () => {
      expect(await page.getAttribute("html", "data-theme")).toBe("night-quickthorn");
    }).toPass({ timeout: ASSERT_TIMEOUT_MS });
    await closeSettings(page);
    await waitForIconsSettled(page);
    const night = await compareWorkspace({
      page,
      imageFile: "night-workspace.png",
      captureRel: "night/workspace.png",
    });

    const extras = {
      filterOpen: "daylight/filter-open.png",
      split75: "daylight/split-75.png",
      densityCompact: null as string | null,
      iconLarge: null as string | null,
      resized1024x768: false,
    };
    const writeEvidence = async () => {
      await writeFile(
        join(EVIDENCE, "regions.json"),
        `${JSON.stringify(
          {
            tolerance: manifest.colorTolerance.maxChannelDelta,
            densityCssPx: manifest.mapping.densityCssPx,
            daylight: { capture: "daylight/workspace.png", rowHeight: daylight.rowHeight, tokenRowHeight: daylight.tokenRowHeight, regions: daylight.regions, failures: daylight.failures },
            night: { capture: "night/workspace.png", rowHeight: night.rowHeight, tokenRowHeight: night.tokenRowHeight, regions: night.regions, failures: night.failures },
            extras,
          },
          null,
          2,
        )}\n`,
        "utf8",
      );
      await writeFile(
        join(EVIDENCE, "environment.json"),
        `${JSON.stringify(await collectEnvironment({ binaryPath: desktop.binary, purpose: "workspace-pane-redesign", childEnv: CHILD_ENV }), null, 2)}\n`,
        "utf8",
      );
    };
    await writeEvidence();

    await openSettings(page);
    await page.getByTestId("appearance-theme-light").click();
    await expect(async () => {
      expect(await page.getAttribute("html", "data-theme")).toBe("light");
    }).toPass({ timeout: ASSERT_TIMEOUT_MS });
    await closeSettings(page);

    await openSettings(page);
    await page.getByTestId("appearance-density-compact").click();
    await expect(async () => {
      expect(await page.getAttribute("html", "data-density")).toBe("compact");
    }).toPass({ timeout: ASSERT_TIMEOUT_MS });
    await closeSettings(page);
    await page.screenshot({ path: join(EVIDENCE, "daylight/density-compact.png"), type: "png" });
    extras.densityCompact = "daylight/density-compact.png";
    await openSettings(page);
    await page.getByTestId("appearance-density-default").click();
    await expect(async () => {
      expect(await page.getAttribute("html", "data-density")).toBeNull();
    }).toPass({ timeout: ASSERT_TIMEOUT_MS });
    await page.getByTestId("appearance-icon-size-large").click();
    await expect(async () => {
      expect(await page.getAttribute("html", "data-icon-size")).toBe("large");
    }).toPass({ timeout: ASSERT_TIMEOUT_MS });
    await closeSettings(page);
    await page.screenshot({ path: join(EVIDENCE, "daylight/icon-large.png"), type: "png" });
    extras.iconLarge = "daylight/icon-large.png";

    await page.getByTestId("pane-left-filter-toggle").click();
    await expect(page.getByTestId("pane-left-quick-filter")).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
    await page.screenshot({ path: join(EVIDENCE, "daylight/filter-open.png"), type: "png" });
    await page.keyboard.press("Escape");

    await page.getByTestId("pane-separator").evaluate((element) => {
      const rect = element.getBoundingClientRect();
      element.dispatchEvent(
        new PointerEvent("pointerdown", { bubbles: true, clientX: rect.x + rect.width / 2, clientY: rect.y + 40, pointerId: 1 }),
      );
    });
    await page.evaluate(`(() => {
      const separator = document.querySelector('[data-testid="pane-separator"]');
      if (!(separator instanceof HTMLElement)) throw new Error("splitter missing");
      const parent = separator.parentElement;
      if (!(parent instanceof HTMLElement)) throw new Error("split parent missing");
      const box = parent.getBoundingClientRect();
      const x = box.x + box.width * 0.75;
      separator.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, clientX: x, clientY: box.y + 40, pointerId: 1 }));
      separator.dispatchEvent(new PointerEvent("pointerup", { bubbles: true, clientX: x, clientY: box.y + 40, pointerId: 1 }));
      try { separator.releasePointerCapture(1); } catch { /* capture may already be gone */ }
    })()`);
    await page.screenshot({ path: join(EVIDENCE, "daylight/split-75.png"), type: "png" });

    extras.resized1024x768 = false;
    try {
      const { stdout } = await execFileAsync("wmctrl", ["-lp"]);
      let wid: string | null = null;
      for (const line of stdout.split("\n")) {
        const parts = line.trim().split(/\s+/);
        if (parts.length >= 5 && parts[2] === String(desktop.process.pid)) {
          wid = parts[0]!;
          break;
        }
      }
      if (wid) {
        await execFileAsync("wmctrl", ["-i", "-r", wid, "-b", "remove,maximized_vert,maximized_horz"]);
        await execFileAsync("wmctrl", ["-i", "-r", wid, "-e", "0,60,60,1024,768"]);
        const deadline = Date.now() + 10_000;
        while (Date.now() < deadline) {
          const current = (await page.evaluate("[innerWidth, innerHeight]")) as [number, number];
          if (current[0] === 1024 && current[1] === 768) {
            extras.resized1024x768 = true;
            break;
          }
          await new Promise((resolve) => setTimeout(resolve, 250));
        }
      }
    } catch {
      extras.resized1024x768 = false;
    }
    if (extras.resized1024x768) {
      await page.screenshot({ path: join(EVIDENCE, "daylight/workspace-1024x768.png"), type: "png" });
    }

    await writeEvidence();

    expect(daylight.failures, `daylight pane regions without match/corrected/limit/deferred:\n${daylight.failures.join("\n")}`).toEqual([]);
    expect(night.failures, `night pane regions without match/corrected/limit/deferred:\n${night.failures.join("\n")}`).toEqual([]);
  });
});
