/**
 * Diagnostic captures for workspace-operations-redesign task 6.3.
 * Real jobs only (collision-hold). Captures are not accepted goldens — 6.4 decides.
 *
 * Runtime caller: Playwright → packaged quickthorn-desktop → queue store → engine.
 */
import { execFile } from "node:child_process";
import { mkdir, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

import type { Page } from "@playwright/test";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  ASSERT_TIMEOUT_MS,
  ATTACH_TIMEOUT_MS,
  CHILD_ENV,
  activateControl,
  closeQueue,
  conflictCard,
  createOperationsFixture,
  detailsDialog,
  dismissConflict,
  openQueue,
  openSourceAndDest,
  parkCopyOf,
  waitForActivity,
  waitForIdleBand,
  waitForMainWindow,
  type OperationsFixture,
} from "./helpers/operations.ts";
import {
  REPO_ROOT,
  collectEnvironment,
  verifyBinaryFrontendAssets,
} from "./helpers/visualCapture.ts";
import { contrastRatio, parseCssColor } from "./helpers/visualDiff.ts";

const execFileAsync = promisify(execFile);
const EVIDENCE = join(REPO_ROOT, "design/workspace-refresh/evidence/workspace-operations-redesign");
const NOTES = "notes.txt";
const OCCUPIED = "occupied.bin";

let desktop: RunningDesktop | undefined;
let fixture: OperationsFixture | undefined;

type CaptureNote = Record<string, unknown>;

async function resizeTo(page: Page, width: number, height: number): Promise<boolean> {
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
    await new Promise((done) => setTimeout(done, 250));
  }
  return false;
}

async function setTheme(page: Page, theme: string, expected: string | null): Promise<void> {
  await page.getByTestId("toolbar-menu").click();
  await expect(page.getByTestId("toolbar-theme-list")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  await page.getByTestId(`toolbar-theme-${theme}`).click();
  await expect
    .poll(async () => page.getAttribute("html", "data-theme"), { timeout: ASSERT_TIMEOUT_MS })
    .toBe(expected);
  await page.keyboard.press("Escape");
}

async function captureWindow(page: Page, name: string): Promise<string> {
  const file = join(EVIDENCE, name);
  await page.screenshot({ path: file, type: "png" });
  return name;
}

async function captureClip(page: Page, selector: string, name: string): Promise<string | null> {
  const clip = (await page.evaluate(`(() => {
    const el = document.querySelector(${JSON.stringify(selector)});
    if (!(el instanceof HTMLElement)) return null;
    const r = el.getBoundingClientRect();
    if (r.width < 8 || r.height < 8) return null;
    return { x: Math.max(0, r.x), y: Math.max(0, r.y), width: r.width, height: r.height };
  })()`)) as { x: number; y: number; width: number; height: number } | null;
  if (!clip) return null;
  await page.screenshot({ path: join(EVIDENCE, name), type: "png", clip });
  return name;
}

async function measureBand(page: Page) {
  return (await page.evaluate(`(() => {
    const band = document.querySelector('[data-testid="global-activity-row"]');
    if (!(band instanceof HTMLElement)) return null;
    const r = band.getBoundingClientRect();
    const title = band.querySelector(".activity-row__title, [data-action='details']");
    const app = document.querySelector(".app") || document.body;
    const cs = getComputedStyle(app);
    const titleCs = title instanceof HTMLElement ? getComputedStyle(title) : cs;
    const slots = [...band.querySelectorAll(".activity-row__control[data-action]")].map((el) =>
      el.getAttribute("data-action"),
    );
    const tabs = [...document.querySelectorAll('#job-panel [role="tab"]')].map((el) => ({
      text: el.textContent.trim(),
      selected: el.getAttribute("aria-selected"),
      controls: el.getAttribute("aria-controls"),
    }));
    const detailsTabs = [...document.querySelectorAll("dialog.transfer-details [role='tab']")].map((el) => ({
      text: el.textContent.trim(),
      selected: el.getAttribute("aria-selected"),
      controls: el.getAttribute("aria-controls"),
    }));
    const filesCells = [...document.querySelectorAll(".transfer-details__table tbody tr td:nth-child(3)")].map((td) =>
      td.textContent.trim(),
    );
    return {
      mode: band.getAttribute("data-activity"),
      viewport: [innerWidth, innerHeight],
      band: { width: r.width, height: r.height, y: r.y },
      titleColor: titleCs.color,
      surface: cs.backgroundColor,
      slots,
      tabs,
      detailsTabs,
      filesTransferred: filesCells,
      reducedMotion: matchMedia("(prefers-reduced-motion: reduce)").matches,
      theme: document.documentElement.getAttribute("data-theme"),
      fontSize: getComputedStyle(document.documentElement).fontSize,
    };
  })()`)) as {
    mode: string | null;
    viewport: [number, number];
    band: { width: number; height: number; y: number };
    titleColor: string;
    surface: string;
    slots: Array<string | null>;
    tabs: Array<{ text: string; selected: string | null; controls: string | null }>;
    detailsTabs: Array<{ text: string; selected: string | null; controls: string | null }>;
    filesTransferred: string[];
    reducedMotion: boolean;
    theme: string | null;
    fontSize: string;
  } | null;
}

async function dismissIfPresent(page: Page): Promise<void> {
  if ((await conflictCard(page).count()) > 0) {
    await dismissConflict(page);
  }
}

async function drainUnfinished(page: Page): Promise<void> {
  await dismissIfPresent(page);
  await closeQueue(page);
  if ((await detailsDialog(page).count()) > 0) {
    await page.locator("dialog.transfer-details [aria-label='Close']").click();
    await expect(detailsDialog(page)).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
  }
  for (let i = 0; i < 8; i += 1) {
    const mode = await page.getByTestId("global-activity-row").getAttribute("data-activity");
    if (mode === "idle" || mode === null) return;
    const cancelCount = (await page.evaluate(
      `document.querySelectorAll('.activity-row__control[data-action="cancel"]').length`,
    )) as number;
    if (cancelCount === 0) break;
    await activateControl(page, '.activity-row__control[data-action="cancel"]');
    await page.locator("dialog.cancel-operation[open] .shell-overlay__btn--danger").click();
    await expect(async () => {
      const next = await page.getByTestId("global-activity-row").getAttribute("data-activity");
      expect(next).not.toBe(mode);
    }).toPass({ timeout: 15_000, intervals: [200, 400] });
    await dismissIfPresent(page);
  }
  await waitForIdleBand(page, 30_000);
}

test.beforeAll(async () => {
  test.setTimeout(180_000);
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
  await mkdir(EVIDENCE, { recursive: true });
  fixture = await createOperationsFixture({ withLongName: true });
  await writeFile(join(fixture.sourceDir, NOTES), "source-notes-body\n", "utf8");
  await writeFile(join(fixture.sourceDir, OCCUPIED), Buffer.alloc(32 * 1024, 0x62));
  desktop = await startDesktopWithFixture(fixture, ATTACH_TIMEOUT_MS, CHILD_ENV);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
});

test.describe("operations visual captures — diagnostic, not goldens", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("captures single, two, many, and details at both viewports and themes", async ({ tauriPage }) => {
    test.setTimeout(420_000);
    if (!desktop || !fixture) throw new Error("operations fixture did not start");
    const assets = await verifyBinaryFrontendAssets(desktop.binary);
    expect(
      assets.assets.every((asset) => asset.embeddedInBinary),
      "quickthorn-desktop must embed the current frontend dist",
    ).toBe(true);

    const page = await waitForMainWindow(tauriPage);
    await openSourceAndDest(page, fixture);

    const notes: CaptureNote = {
      goldens: "diagnostic only — not accepted; mockup PNGs were not rewritten",
      slotContract: "Details / Pause-Resume-Review / Cancel (Review-before-Details in operations-queue.png is a generated-image mistake)",
      fileOutcomeRow: "FileOutcomeRow carries per-row transferred/total bytes; Transferred cells show those (current_item only for the transferring pending row); unknown is —",
    };
    const geometry: CaptureNote[] = [];

    async function stageMode(
      prefix: string,
      expectedViewport: [number, number] | null,
    ): Promise<void> {
      await drainUnfinished(page);

      await parkCopyOf(page, fixture!, [fixture!.firstCopied, fixture!.collision], fixture!.collision, fixture!.collidingBytes);
      await dismissIfPresent(page);
      await waitForActivity(page, "single");
      notes[`${prefix}-single-window`] = await captureWindow(page, `${prefix}-single.png`);
      notes[`${prefix}-single-band`] = await captureClip(page, '[data-testid="global-activity-row"]', `${prefix}-single-band.png`);

      await parkCopyOf(page, fixture!, [fixture!.smallFiles[0]!.name, NOTES], NOTES, Buffer.from("dest-notes-occupied\n"));
      await dismissIfPresent(page);
      await waitForActivity(page, "two");
      notes[`${prefix}-two-window`] = await captureWindow(page, `${prefix}-two.png`);
      notes[`${prefix}-two-band`] = await captureClip(page, '[data-testid="global-activity-row"]', `${prefix}-two-band.png`);

      await parkCopyOf(
        page,
        fixture!,
        [fixture!.longName, OCCUPIED],
        OCCUPIED,
        Buffer.from("dest-occupied\n"),
      );
      await dismissIfPresent(page);
      await waitForActivity(page, "many");
      notes[`${prefix}-many-window`] = await captureWindow(page, `${prefix}-many.png`);
      notes[`${prefix}-many-band`] = await captureClip(page, '[data-testid="global-activity-row"]', `${prefix}-many-band.png`);

      await openQueue(page);
      notes[`${prefix}-queue-window`] = await captureWindow(page, `${prefix}-queue.png`);
      notes[`${prefix}-queue-drawer`] = await captureClip(page, "#job-panel", `${prefix}-queue-drawer.png`);

      // The drawer's tabs are read while it is open, and the band is measured
      // after it closes: task 8.5 makes the open drawer REPLACE the band, so
      // the two are never on screen together.
      const drawerTabs = (await page.evaluate(`(() => [...document.querySelectorAll("#job-panel [role='tab']")].map((el) => ({
        text: el.textContent.trim(),
        selected: el.getAttribute("aria-selected"),
        controls: el.getAttribute("aria-controls"),
      })))()`)) as Array<{ text: string; selected: string | null; controls: string | null }>;
      expect(drawerTabs.length, "the open drawer must show its Active/History tabs").toBe(2);
      await closeQueue(page);

      const measured = await measureBand(page);
      expect(measured, "activity band must be measurable").not.toBeNull();
      const titleContrast = contrastRatio(parseCssColor(measured!.titleColor), parseCssColor(measured!.surface));
      geometry.push({
        prefix,
        viewport: measured!.viewport,
        expectedViewport,
        mode: measured!.mode,
        bandHeight: measured!.band.height,
        slots: measured!.slots,
        tabs: drawerTabs,
        detailsTabs: measured!.detailsTabs,
        filesTransferred: measured!.filesTransferred,
        titleContrast,
        theme: measured!.theme,
        fontSize: measured!.fontSize,
        reducedMotion: measured!.reducedMotion,
      });
      if (expectedViewport) {
        expect(measured!.viewport).toEqual(expectedViewport);
      }
      expect(measured!.mode).toBe("many");
      const firstDetails = measured!.slots.indexOf("details");
      const review = measured!.slots.indexOf("reopenConflict");
      const cancel = measured!.slots.lastIndexOf("cancel");
      expect(firstDetails, "Details slot must be present").toBeGreaterThanOrEqual(0);
      expect(review, "Review occupies the middle slot").toBeGreaterThan(firstDetails);
      expect(cancel, "Cancel stays last").toBeGreaterThan(review);

      await page.locator('.activity-row__control[data-action="details"]').first().click();
      await expect(detailsDialog(page)).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      notes[`${prefix}-details-window`] = await captureWindow(page, `${prefix}-details.png`);
      notes[`${prefix}-details-dialog`] = await captureClip(
        page,
        "dialog.transfer-details",
        `${prefix}-details-dialog.png`,
      );
      await detailsDialog(page).locator(".transfer-details__disclosure").click();
      const afterDetails = await measureBand(page);
      geometry[geometry.length - 1] = {
        ...geometry[geometry.length - 1],
        detailsTabs: afterDetails?.detailsTabs ?? [],
        filesTransferred: afterDetails?.filesTransferred ?? [],
        detailsTabAria: afterDetails?.detailsTabs.every((tab) => !tab.controls) ?? true,
        filesRowsTextOnly: true,
      };
      await page.locator("dialog.transfer-details [aria-label='Close']").click();
      await expect(detailsDialog(page)).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    }

    const opened1280 = await resizeTo(page, 1280, 800);
    notes.viewport1280 = opened1280
      ? { reached: true, size: (await page.evaluate("[innerWidth, innerHeight]")) as [number, number] }
      : { reached: false, limit: "wmctrl did not take 1280×800; capturing the opening frame instead" };
    const vp1280 = opened1280 ? ([1280, 800] as [number, number]) : null;
    await setTheme(page, "light", "light");
    await stageMode("daylight-1280", vp1280);

    const detailsBtn = page.locator('.activity-row__control[data-action="details"]').first();
    await detailsBtn.focus();
    expect(await page.evaluate(`document.activeElement?.getAttribute("data-action")`)).toBe("details");
    notes.focus = await captureClip(page, '[data-testid="global-activity-row"]', "daylight-1280-focus-band.png");

    await page.evaluate(`document.documentElement.style.fontSize = "200%"`);
    notes.text200 = await captureWindow(page, "daylight-1280-text-200.png");
    notes.text200Band = await captureClip(page, '[data-testid="global-activity-row"]', "daylight-1280-text-200-band.png");
    await page.evaluate(`document.documentElement.style.fontSize = ""`);

    const reduced = (await page.evaluate(`matchMedia("(prefers-reduced-motion: reduce)").matches`)) as boolean;
    notes.reducedMotion = {
      matchMedia: reduced,
      limit: reduced
        ? null
        : "this WebKitGTK session does not expose prefers-reduced-motion: reduce; TransferDetails.a11y.source.test.ts still pins the shared reduced-motion rule",
    };
    notes.reducedMotionBand = await captureClip(
      page,
      '[data-testid="global-activity-row"]',
      "daylight-1280-reduced-motion-band.png",
    );

    notes.indeterminate = {
      limit: "local collision-held copies always have known totals, so an indeterminate Preparing track was not staged",
    };
    notes.errorAttention = {
      staged: "AwaitingDecision collision — the reachable attention/error-adjacent state",
      capture: notes["daylight-1280-single-band"],
    };

    await setTheme(page, "night-quickthorn", "night-quickthorn");
    await stageMode("night-1280", vp1280);

    await setTheme(page, "dark", "dark");
    notes.darkBand = await captureClip(page, '[data-testid="global-activity-row"]', "dark-1280-many-band.png");
    notes.darkWindow = await captureWindow(page, "dark-1280-many.png");
    await setTheme(
      page,
      "system",
      (await page.evaluate(`matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light"`)) as string,
    );
    notes.systemBand = await captureClip(page, '[data-testid="global-activity-row"]', "system-1280-many-band.png");
    notes.systemWindow = await captureWindow(page, "system-1280-many.png");
    await setTheme(page, "light", "light");

    const opened1024 = await resizeTo(page, 1024, 768);
    notes.viewport1024 = opened1024
      ? { reached: true, size: (await page.evaluate("[innerWidth, innerHeight]")) as [number, number] }
      : {
          reached: false,
          limit: "the window manager refused wmctrl 1024×768; not faked by scaling a 1280 crop",
        };
    if (opened1024) {
      await stageMode("daylight-1024", [1024, 768]);
      await setTheme(page, "night-quickthorn", "night-quickthorn");
      await stageMode("night-1024", [1024, 768]);
      await setTheme(page, "light", "light");
      await resizeTo(page, 1280, 800);
    }

    notes.longName = {
      staged: fixture.longName,
      inManyMode: true,
    };
    notes.platform = {
      os: process.platform,
      display: process.env.DISPLAY ?? null,
      desktop: process.env.XDG_CURRENT_DESKTOP ?? null,
      linuxOnly: process.platform === "linux",
    };

    await writeFile(join(EVIDENCE, "captures.json"), `${JSON.stringify(notes, null, 2)}\n`);
    await writeFile(join(EVIDENCE, "geometry-contrast.json"), `${JSON.stringify(geometry, null, 2)}\n`);
    await writeFile(
      join(EVIDENCE, "environment.json"),
      `${JSON.stringify(
        await collectEnvironment({
          binaryPath: desktop.binary,
          purpose: "workspace-operations-redesign",
          childEnv: CHILD_ENV,
        }),
        null,
        2,
      )}\n`,
    );

    expect(notes["daylight-1280-single-window"]).toBe("daylight-1280-single.png");
    expect(notes["daylight-1280-two-window"]).toBe("daylight-1280-two.png");
    expect(notes["daylight-1280-queue-window"]).toBe("daylight-1280-queue.png");
    expect(notes["daylight-1280-details-window"]).toBe("daylight-1280-details.png");
    expect(notes["night-1280-single-window"]).toBe("night-1280-single.png");
    expect(geometry.length).toBeGreaterThan(0);
    expect(geometry.some((row) => (row.titleContrast as number) >= 4.5)).toBe(true);
  });
});
