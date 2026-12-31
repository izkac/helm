/** Cancel and retry a genuinely stalled listing in the packaged Tauri webview. */
import { mkdir, rm } from "node:fs/promises";
import { join, resolve } from "node:path";

import {
  paneBackTestId,
  paneCancelTestId,
  paneListingStateTestId,
  paneProgressTestId,
  paneRetryTestId,
  paneRowsTestId,
  paneTestId,
} from "../src/panel/paneTestIds.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { createSmokeFixture, type SmokeFixture } from "./helpers/fixture.ts";
import { expect, test } from "./fixtures.ts";

const ATTACH_TIMEOUT_MS = 45_000;
const ASSERT_TIMEOUT_MS = 30_000;

let desktop: RunningDesktop | undefined;
let fixture: SmokeFixture | undefined;

async function captureState(page: { screenshot(options: { path: string }): Promise<Buffer> }, name: string) {
  const directory = process.env.QUICKTHORN_E2E_SCREENSHOT_DIR;
  if (!directory) return;
  await mkdir(directory, { recursive: true });
  await page.screenshot({ path: join(directory, name) });
}

test.beforeAll(async () => {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact debug e2e binary");
  fixture = await createSmokeFixture();
  desktop = await startDesktopWithFixture(fixture, ATTACH_TIMEOUT_MS, {
    QUICKTHORN_E2E_LIST_STALL_PATH: fixture.root,
  });
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
  if (fixture) await rm(fixture.isolation, { recursive: true, force: true });
  desktop = undefined;
  fixture = undefined;
});

test.describe("stalled listing in the real WebKit product", () => {
  test.use({ mode: "tauri" });

  test("Cancel reaches Cancelled and Retry renders the real fixture rows", async ({
    tauriPage,
  }) => {
    test.setTimeout(120_000);
    if (!desktop || !fixture) throw new Error("quickthorn-desktop fixture did not start");

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: ASSERT_TIMEOUT_MS },
    );
    const leftPane = page.getByTestId(paneTestId("left"));
    await expect(leftPane).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });

    const scroller = leftPane.getByTestId(paneRowsTestId("left"));
    const listingState = leftPane.getByTestId(paneListingStateTestId("left"));
    const progress = listingState.getByTestId(paneProgressTestId("left"));
    await expect(scroller.locator("button")).toHaveCount(0);
    await expect(
      progress,
      "the path-scoped provider must visibly enter the working state",
    ).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });

    const cancel = listingState.getByTestId(paneCancelTestId("left"));
    await expect(cancel).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect(cancel).toHaveText("Cancel");

    const scrollerBox = await scroller.boundingBox();
    const stateBox = await listingState.boundingBox();
    const progressBox = await progress.boundingBox();
    expect(scrollerBox, "left pane scroller must have a layout box").not.toBeNull();
    expect(stateBox, "listing-state overlay must have a layout box").not.toBeNull();
    expect(progressBox, "listing spinner must have a layout box").not.toBeNull();
    expect(progressBox!.width).toBeLessThanOrEqual(24);
    expect(progressBox!.height).toBeLessThanOrEqual(24);
    expect(Math.abs(
      stateBox!.x + stateBox!.width / 2 - (scrollerBox!.x + scrollerBox!.width / 2),
    )).toBeLessThanOrEqual(1);
    expect(Math.abs(
      stateBox!.y + stateBox!.height / 2 - (scrollerBox!.y + scrollerBox!.height / 2),
    )).toBeLessThanOrEqual(1);
    expect(Math.abs(
      progressBox!.x + progressBox!.width / 2 - (scrollerBox!.x + scrollerBox!.width / 2),
    )).toBeLessThanOrEqual(1);
    // The spinner sits on top of its text and the Cancel button; the block as
    // a whole is what is centred.
    const contentBox = await listingState.locator(".panel__listing-state-content").boundingBox();
    expect(contentBox, "listing-state content must have a layout box").not.toBeNull();
    expect(Math.abs(
      contentBox!.y + contentBox!.height / 2 - (scrollerBox!.y + scrollerBox!.height / 2),
    )).toBeLessThanOrEqual(1);
    // By its middle: the spinner turns, so its measured edges move.
    const progressMiddle = progressBox!.y + progressBox!.height / 2;
    expect(progressMiddle).toBeGreaterThan(contentBox!.y);
    expect(progressMiddle).toBeLessThan(contentBox!.y + contentBox!.height / 2);

    const scrollTop = (await page.evaluate(`(() => {
      const scroller = document.querySelector('[data-testid="${paneRowsTestId("left")}"]');
      if (!(scroller instanceof HTMLElement)) throw new Error('missing left pane scroller');
      const spacer = scroller.querySelector('.panel__spacer');
      if (!(spacer instanceof HTMLElement)) throw new Error('missing left pane spacer');
      spacer.style.height = (scroller.clientHeight + 512) + 'px';
      scroller.scrollTop = 192;
      return scroller.scrollTop;
    })()`)) as number;
    expect(scrollTop).toBeGreaterThan(0);

    const scrolledScrollerBox = await scroller.boundingBox();
    const scrolledStateBox = await listingState.boundingBox();
    const scrolledProgressBox = await progress.boundingBox();
    expect(scrolledScrollerBox).not.toBeNull();
    expect(scrolledStateBox).not.toBeNull();
    expect(scrolledProgressBox).not.toBeNull();
    expect(Math.abs(
      scrolledStateBox!.y + scrolledStateBox!.height / 2
        - (scrolledScrollerBox!.y + scrolledScrollerBox!.height / 2),
    )).toBeLessThanOrEqual(1);
    expect(Math.abs(
      scrolledProgressBox!.x + scrolledProgressBox!.width / 2
        - (scrolledScrollerBox!.x + scrolledScrollerBox!.width / 2),
    )).toBeLessThanOrEqual(1);
    expect(Math.abs(
      scrolledProgressBox!.y + scrolledProgressBox!.height / 2 - progressMiddle,
    ), "scrolling must not move the spinner").toBeLessThanOrEqual(1);
    await captureState(page, "listing-stall-centred.png");

    await cancel.click();

    await expect(leftPane.getByTestId("pane-left-status")).toContainText(
      "Reading cancelled.",
      { timeout: ASSERT_TIMEOUT_MS },
    );
    await expect(progress).toHaveCount(0);
    await expect(listingState).toContainText("Loading stopped");
    const retry = listingState.getByTestId(paneRetryTestId("left"));
    const back = listingState.getByTestId(paneBackTestId("left"));
    await expect(retry).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect(retry).toHaveText("Retry");
    await expect(back).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect(back).toHaveText("Back");
    await captureState(page, "listing-cancelled-recovery.png");

    await back.click();
    await expect(leftPane.getByTestId("pane-left-status")).toContainText(
      "Reading cancelled.",
      { timeout: ASSERT_TIMEOUT_MS },
    );
    await expect(listingState).toContainText("Loading stopped");
    await expect(progress).toHaveCount(0);

    const released = (await page.evaluate(
      'window.__TAURI_INTERNALS__.invoke("release_listing_stall_fault")',
    )) as boolean;
    expect(released, "the e2e-featured shell must own the active stall fault").toBe(true);

    await retry.click();

    const rows = leftPane.getByTestId(paneRowsTestId("left")).locator('[role="option"]:not(.row--parent)');
    await expect(rows).toHaveCount(fixture.entryNames.length, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    const renderedNames = (await page.evaluate(`(() => Array.from(
      document.querySelectorAll(
        '[data-testid="${paneRowsTestId("left")}"] [role="option"]:not(.row--parent)'
      ),
      (element) => element.getAttribute("aria-label") ?? ""
    ))()`)) as string[];
    renderedNames.sort();
    expect(renderedNames).toEqual([...fixture.entryNames].sort());
  });
});
