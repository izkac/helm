/**
 * Native desktop product loop for workspace-operations-redesign task 6.2:
 * pause / resume / cancel through band and drawer, pointer and keyboard,
 * with destination bytes and cleanup as the oracle — not printed strings.
 *
 * Runtime caller: Playwright → packaged quickthorn-desktop → queue store → engine.
 */
import { readFile } from "node:fs/promises";
import { join, resolve } from "node:path";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  ASSERT_TIMEOUT_MS,
  ATTACH_TIMEOUT_MS,
  BULK_DIR_NAME,
  CHILD_ENV,
  COPY_TIMEOUT_MS,
  activateControl,
  clearSelection,
  closeQueue,
  confirmTransferRequest,
  copySmallFileAndWait,
  countFiles,
  createOperationsFixture,
  openQueue,
  openSourceAndDest,
  row,
  selectNames,
  stagingArtefacts,
  startCopy,
  waitForActivity,
  waitForIdleBand,
  waitForMainWindow,
  waitUntilFileEquals,
  type OperationsFixture,
} from "./helpers/operations.ts";

let desktop: RunningDesktop | undefined;
let fixture: OperationsFixture | undefined;

test.beforeAll(async () => {
  test.setTimeout(180_000);
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
  fixture = await createOperationsFixture({ withBulk: true });
  desktop = await startDesktopWithFixture(fixture, ATTACH_TIMEOUT_MS, CHILD_ENV);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
});

test.describe("operations controls — pause, resume, cancel, completed copy", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("pause leaves an incomplete copy, cancel cleans up, and a finished copy lands", async ({
    tauriPage,
  }) => {
    test.setTimeout(360_000);
    if (!desktop || !fixture) throw new Error("operations fixture did not start");
    const page = await waitForMainWindow(tauriPage);
    await openSourceAndDest(page, fixture);

    const completed = fixture.smallFiles[0]!;
    await copySmallFileAndWait(page, fixture, completed);
    expect(await readFile(join(fixture.destDir, completed.name))).toEqual(completed.contents);

    await selectNames(page, [BULK_DIR_NAME]);
    await startCopy(page);
    await waitForActivity(page, "single");
    await expect(page.locator('.activity-row__control[data-action="pause"]')).toBeVisible({
      timeout: COPY_TIMEOUT_MS,
    });

    await activateControl(page, '.activity-row__control[data-action="pause"]');
    await expect(page.locator('.activity-row__control[data-action="resume"]')).toBeVisible({
      timeout: COPY_TIMEOUT_MS,
    });
    const pausedCount = await countFiles(join(fixture.destDir, BULK_DIR_NAME));
    expect(
      pausedCount,
      "a paused copy must not have landed every source file",
    ).toBeLessThan(fixture.bulkFileCount);

    const resume = page.locator('.activity-row__control[data-action="resume"]');
    await resume.focus();
    expect(await page.evaluate(`document.activeElement?.getAttribute("data-action")`)).toBe("resume");
    await activateControl(page, '.activity-row__control[data-action="resume"]', "keyboard");
    await expect(page.locator('.activity-row__control[data-action="pause"]')).toBeVisible({
      timeout: COPY_TIMEOUT_MS,
    });

    await openQueue(page);
    const drawerCancel = page.locator('#job-panel .job-panel__row [data-action="cancel"]').first();
    await expect(drawerCancel).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await activateControl(page, '#job-panel .job-panel__row [data-action="cancel"]');
    await page.locator("dialog.cancel-operation[open] .shell-overlay__btn--danger").click();
    await closeQueue(page);
    await waitForIdleBand(page, 120_000);

    expect(await stagingArtefacts(fixture.destDir)).toEqual([]);
    expect(await stagingArtefacts(fixture.sourceDir)).toEqual([]);
    const afterCancel = await countFiles(join(fixture.destDir, BULK_DIR_NAME));
    expect(
      afterCancel,
      "cancel must not finish the bulk copy",
    ).toBeLessThan(fixture.bulkFileCount);

    await clearSelection(page);
    const second = fixture.smallFiles[1]!;
    await selectNames(page, [second.name]);
    await row(page, "left", second.name).click();
    await page.keyboard.press("F5");
    await confirmTransferRequest(page);
    await waitUntilFileEquals(join(fixture.destDir, second.name), second.contents);
    await waitForIdleBand(page);
    expect(await readFile(join(fixture.destDir, second.name))).toEqual(second.contents);
    expect(await readFile(join(fixture.sourceDir, second.name))).toEqual(second.contents);
  });
});
