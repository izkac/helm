/** Native geometry and History routing for the roomier operations bar. */
import { join, resolve } from "node:path";
import { chmod } from "node:fs/promises";

import type { Page } from "@playwright/test";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  ATTACH_TIMEOUT_MS,
  CHILD_ENV,
  COPY_TIMEOUT_MS,
  createOperationsFixture,
  openSourceAndDest,
  parkCopyOnCollision,
  dismissConflict,
  activateControl,
  selectNames,
  startCopy,
  waitForActivity,
  waitForIdleBand,
  waitForMainWindow,
  type OperationsFixture,
} from "./helpers/operations.ts";
import { verifyBinaryFrontendAssets } from "./helpers/visualCapture.ts";

interface Measured {
  error?: string;
  mode: string | null;
  bandHeight: number;
  borderTop: number;
  controlHeightToken: string;
  undo: { w: number; h: number } | null;
  queueToggle: { w: number; h: number; text: string } | null;
  tallestOnLine: { name: string; h: number } | null;
}

const PROBE = `(() => {
  const band = document.querySelector('[data-testid="global-activity-row"]');
  if (!band) return { error: "no activity band on screen" };
  const size = (el) => {
    if (!el) return null;
    const r = el.getBoundingClientRect();
    return { w: r.width, h: r.height };
  };
  const undo = band.querySelector(".activity-row__undo-button");
  const toggle = band.querySelector(".activity-row__queue-toggle");
  let tallestOnLine = null;
  for (const el of band.querySelectorAll("button, span, svg, div")) {
    const cs = getComputedStyle(el);
    // Only things that actually take part in the strip's height: an
    // out-of-flow or hidden box (the Undo tooltip) cannot set it.
    if (cs.position === "absolute" || cs.position === "fixed") continue;
    if (cs.visibility === "hidden" || cs.display === "none") continue;
    const r = el.getBoundingClientRect();
    if (r.height <= 0) continue;
    if (!tallestOnLine || r.height > tallestOnLine.h) {
      tallestOnLine = { name: el.className && el.className.baseVal !== undefined ? el.className.baseVal : String(el.className || el.tagName), h: r.height };
    }
  }
  return {
    mode: band.getAttribute("data-activity"),
    bandHeight: band.getBoundingClientRect().height,
    borderTop: parseFloat(getComputedStyle(band).borderTopWidth),
    controlHeightToken: getComputedStyle(document.documentElement).getPropertyValue("--control-height").trim(),
    undo: size(undo),
    queueToggle: toggle ? { ...size(toggle), text: (toggle.textContent ?? "").trim() } : null,
    tallestOnLine,
  };
})()`;

async function measure(page: Page): Promise<Measured> {
  const measured = (await page.evaluate(PROBE)) as Measured;
  expect(measured.error, `${measured.error}`).toBeUndefined();
  return measured;
}

let desktop: RunningDesktop | undefined;
let fixture: OperationsFixture | undefined;

test.beforeAll(async () => {
  test.setTimeout(180_000);
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
  fixture = await createOperationsFixture();
  desktop = await startDesktopWithFixture(fixture, ATTACH_TIMEOUT_MS, CHILD_ENV);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
  const assets = await verifyBinaryFrontendAssets(desktop.binary);
  expect(
    assets.assets.every((asset) => asset.embeddedInBinary),
    "quickthorn-desktop must embed the current frontend dist — rebuild the frontend AND the binary",
  ).toBe(true);
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
});

test.describe("operations bar spacing and feedback", () => {
  test.use({ mode: "tauri" });
  test("keeps padded controls, opens History directly, and preserves working controls", async ({ tauriPage }) => {
    test.setTimeout(300_000);
    if (!desktop || !fixture) throw new Error("operations fixture did not start");
    const page = await waitForMainWindow(tauriPage);
    await openSourceAndDest(page, fixture);
    await waitForIdleBand(page);
    for (const theme of ["light", "night-quickthorn", "dark"]) {
      await page.getByTestId("toolbar-menu").click();
      await page.getByTestId(`toolbar-theme-${theme}`).click();
      await page.keyboard.press("Escape");
      const idle = await measure(page);
      expect(idle.mode).toBe("idle");
      expect(idle.undo!.h).toBe(30);
      expect(idle.queueToggle!.h).toBe(30);
      expect(idle.bandHeight).toBe(39);
      expect(idle.undo!.w).toBeGreaterThanOrEqual(60);
      await page.screenshot({ path: `/tmp/quickthorn-operations-idle-${theme}.png` });
    }
    await page.locator(".activity-row__queue-toggle").click();
    await expect(page.locator('.job-panel__tab[aria-selected="true"]')).toContainText("History");
    await page.locator(".job-panel__collapse").click();
    // Hold real work before introducing an unreviewed failure: the queue
    // deliberately features that failure ahead of subsequent active work.
    await parkCopyOnCollision(page, fixture);
    await dismissConflict(page);
    await waitForActivity(page, "single");
    await expect(page.locator('.activity-row__control[data-action="cancel"]')).toBeVisible();
    const working = await measure(page);
    expect(working.undo!.h).toBe(parseFloat(working.controlHeightToken));
    await page.screenshot({ path: "/tmp/quickthorn-operations-active.png" });
    await activateControl(page, '.activity-row__control[data-action="cancel"]');
    await page.locator("dialog.cancel-operation[open] .shell-overlay__btn--danger").click();
    await waitForIdleBand(page);
    // A real unreadable source produces the retained failure the bar reviews.
    const unreadable = join(fixture.sourceDir, "alpha.txt");
    await chmod(unreadable, 0);
    try {
      await selectNames(page, ["alpha.txt"]);
      await startCopy(page);
      // The copy stops and asks about the file it cannot read.
      await page.locator('.conflict-card [data-decision="Skip"]').click();
      const review = page.locator("button.activity-row__issue");
      await expect(review).toBeVisible({ timeout: COPY_TIMEOUT_MS });
      await expect(review).toContainText("Review");
      await expect(review).toContainText(/Failed|Finished with/);
      const failedJobs = await page.evaluate(`window.__TAURI_INTERNALS__.invoke("run_query", {query: "Jobs"}).then(result => result.Jobs.filter(job => job.failure_count > 0).length)`);
      expect(failedJobs).toBeGreaterThan(0);
      await page.screenshot({ path: "/tmp/quickthorn-operations-error.png" });
      await review.click();
      await expect(page.locator(".transfer-details")).toBeVisible();
      await page.keyboard.press("Escape");
    } finally {
      await chmod(unreadable, 0o600);
    }

  });
});
