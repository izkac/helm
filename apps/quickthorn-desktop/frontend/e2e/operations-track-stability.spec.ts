/**
 * Progress-track width stability in the real webview —
 * workspace-operations-redesign task 8.6.
 *
 * The track sits beside metadata whose text length changes constantly: speed
 * and ETA disappear entirely when a job pauses (correct — OPERATIONS.md:
 * "Paused; suppress live speed and ETA"), byte text grows from `0 B` to
 * `222 MB of 833 MB`, percentages gain a digit. While every one of those was
 * a content-sized column beside a flexible track, each change reflowed the
 * track and the bar visibly jumped width mid-copy.
 *
 * This is measured, not eyeballed, and it is measured across a REAL state
 * transition: a real copy is paused through the shipped control, so the
 * metadata genuinely changes (the rate and ETA go away and must not be
 * replaced by an invented placeholder). The expected width is the width
 * measured moments earlier in this same run — there is no number in this file
 * that did not come off the live view.
 *
 * Runtime caller: Playwright → packaged quickthorn-desktop → queue store → engine.
 */
import { resolve } from "node:path";

import type { Page } from "@playwright/test";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  ASSERT_TIMEOUT_MS,
  ATTACH_TIMEOUT_MS,
  BULK_DIR_NAME,
  CHILD_ENV,
  COPY_TIMEOUT_MS,
  activateControl,
  createOperationsFixture,
  openQueue,
  openSourceAndDest,
  selectNames,
  startCopy,
  waitForActivity,
  waitForMainWindow,
  type OperationsFixture,
} from "./helpers/operations.ts";
import { verifyBinaryFrontendAssets } from "./helpers/visualCapture.ts";

interface Metric {
  present: boolean;
  text: string;
  width: number;
}

interface Snapshot {
  error?: string;
  /** The one measurement this whole spec is about. */
  trackWidth: number;
  trackLeft: number;
  percent: Metric;
  bytes: Metric;
  speedEta: Metric;
  currentFile: Metric;
}

/**
 * @param scope   CSS scope of the surface being measured (band or drawer row).
 * @param track   Selector of the progress track inside that scope.
 */
function snapshotProbe(scope: string, track: string, percent: string, bytes: string, speedEta: string, currentFile: string): string {
  return `(() => {
    const root = document.querySelector(${JSON.stringify(scope)});
    if (!root) return { error: "missing surface " + ${JSON.stringify(scope)} };
    const trackEl = root.querySelector(${JSON.stringify(track)});
    if (!trackEl) return { error: "missing track " + ${JSON.stringify(track)} };
    const metric = (selector) => {
      const el = root.querySelector(selector);
      if (!el) return { present: false, text: "", width: 0 };
      const r = el.getBoundingClientRect();
      return { present: true, text: (el.textContent ?? "").trim(), width: r.width };
    };
    const r = trackEl.getBoundingClientRect();
    return {
      trackWidth: r.width,
      trackLeft: r.x,
      percent: metric(${JSON.stringify(percent)}),
      bytes: metric(${JSON.stringify(bytes)}),
      speedEta: metric(${JSON.stringify(speedEta)}),
      currentFile: metric(${JSON.stringify(currentFile)}),
    };
  })()`;
}

const BAND_PROBE = snapshotProbe(
  '[data-testid="global-activity-row"]',
  ".activity-row__track",
  ".activity-row__percent",
  ".activity-row__bytes",
  ".activity-row__speed-eta",
  ".activity-row__current-file",
);

const DRAWER_PROBE = snapshotProbe(
  "#job-panel .job-panel__row--active",
  ".job-panel__track",
  ".job-panel__track-label",
  ".job-panel__bytes",
  ".job-panel__speed-eta",
  ".job-panel__current-file",
);

async function snapshot(page: Page, probe: string): Promise<Snapshot> {
  const measured = (await page.evaluate(probe)) as Snapshot;
  expect(measured.error, `probe failed: ${measured.error}`).toBeUndefined();
  return measured;
}

/**
 * The whole point: the same track, before and after a transition that really
 * did change the metadata beside it, at the same width and the same left
 * edge. Both numbers come from `before`; nothing is a constant.
 */
function assertTrackHeld(before: Snapshot, after: Snapshot, surface: string): void {
  expect(
    Math.abs(after.trackWidth - before.trackWidth),
    `${surface}: the track changed width when its neighbouring metadata changed — ${JSON.stringify({ before, after })}`,
  ).toBeLessThanOrEqual(1);
  expect(
    Math.abs(after.trackLeft - before.trackLeft),
    `${surface}: the track moved when its neighbouring metadata changed — ${JSON.stringify({ before, after })}`,
  ).toBeLessThanOrEqual(1);
}

/** A guard that never observed the metadata change is decoration, so the
 *  transition itself is asserted before the width claim is trusted. */
function assertMetadataReallyChanged(before: Snapshot, after: Snapshot, surface: string): void {
  expect(
    before.speedEta.present && before.speedEta.text.length > 0,
    `${surface}: the running job never reported a rate/ETA, so pausing changes nothing to measure — ${JSON.stringify(before)}`,
  ).toBe(true);
  expect(
    after.speedEta.present && after.speedEta.text.length > 0,
    `${surface}: a paused job must not keep claiming a live rate/ETA — ${JSON.stringify(after)}`,
  ).toBe(false);
}

let desktop: RunningDesktop | undefined;
let fixture: OperationsFixture | undefined;

test.beforeAll(async () => {
  test.setTimeout(180_000);
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
  fixture = await createOperationsFixture({ withBulk: true });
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

test.describe("progress tracks hold one width while their neighbours change", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("band and drawer tracks keep width and position across running → paused", async ({
    tauriPage,
  }) => {
    test.setTimeout(360_000);
    if (!desktop || !fixture) throw new Error("operations fixture did not start");
    const page = await waitForMainWindow(tauriPage);
    await openSourceAndDest(page, fixture);

    await selectNames(page, [BULK_DIR_NAME]);
    await startCopy(page);
    await waitForActivity(page, "single");

    // Wait until the band is reporting a measured rate and ETA — that is the
    // text pausing will take away.
    await expect(async () => {
      const running = await snapshot(page, BAND_PROBE);
      expect(running.speedEta.present, "the band has not reported a rate/ETA yet").toBe(true);
      expect(running.speedEta.text.length, "the rate/ETA is empty").toBeGreaterThan(0);
      expect(running.trackWidth, "the band track has no width").toBeGreaterThan(0);
    }).toPass({ timeout: COPY_TIMEOUT_MS, intervals: [200, 500] });

    // Two readings while it is still running: byte text and percentage grow
    // as the copy advances, and the track must already be holding still.
    const bandRunningA = await snapshot(page, BAND_PROBE);
    await expect(async () => {
      const later = await snapshot(page, BAND_PROBE);
      expect(later.bytes.text, "byte text never advanced, so nothing changed to measure").not.toBe(
        bandRunningA.bytes.text,
      );
    }).toPass({ timeout: COPY_TIMEOUT_MS, intervals: [200, 400] });
    const bandRunningB = await snapshot(page, BAND_PROBE);
    assertTrackHeld(bandRunningA, bandRunningB, "band, running → running (byte text grew)");

    await activateControl(page, '.activity-row__control[data-action="pause"]');
    await expect(page.locator('.activity-row__control[data-action="resume"]')).toBeVisible({
      timeout: COPY_TIMEOUT_MS,
    });
    const bandPaused = await snapshot(page, BAND_PROBE);
    assertMetadataReallyChanged(bandRunningB, bandPaused, "band");
    assertTrackHeld(bandRunningB, bandPaused, "band, running → paused");

    // The drawer's own row track, across the same real transition.
    await activateControl(page, '.activity-row__control[data-action="resume"]');
    await expect(page.locator('.activity-row__control[data-action="pause"]')).toBeVisible({
      timeout: COPY_TIMEOUT_MS,
    });
    await openQueue(page);
    await expect(async () => {
      const running = await snapshot(page, DRAWER_PROBE);
      expect(running.speedEta.present, "the drawer row has not reported a rate/ETA yet").toBe(true);
      expect(running.speedEta.text.length, "the drawer rate/ETA is empty").toBeGreaterThan(0);
      expect(running.trackWidth, "the drawer track has no width").toBeGreaterThan(0);
    }).toPass({ timeout: COPY_TIMEOUT_MS, intervals: [200, 500] });

    const drawerRunning = await snapshot(page, DRAWER_PROBE);
    await activateControl(page, '#job-panel .job-panel__row [data-action="pause"]');
    await expect(page.locator('#job-panel .job-panel__row [data-action="resume"]')).toBeVisible({
      timeout: COPY_TIMEOUT_MS,
    });
    const drawerPaused = await snapshot(page, DRAWER_PROBE);
    assertMetadataReallyChanged(drawerRunning, drawerPaused, "drawer");
    assertTrackHeld(drawerRunning, drawerPaused, "drawer, running → paused");

    await activateControl(page, '#job-panel .job-panel__row [data-action="cancel"]');
    await page.locator("dialog.cancel-operation[open] .shell-overlay__btn--danger").click();
    await expect(page.locator("#job-panel")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  });
});
