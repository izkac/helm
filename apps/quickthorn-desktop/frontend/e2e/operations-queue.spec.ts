/**
 * Native desktop product loop for workspace-operations-redesign task 6.2:
 * History cannot bury Active work, and Queue vs Details are separate targets.
 *
 * Runtime caller: Playwright → packaged quickthorn-desktop → queue store → engine.
 */
import { readFile } from "node:fs/promises";
import { join, resolve } from "node:path";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  ATTACH_TIMEOUT_MS,
  CHILD_ENV,
  closeQueue,
  copySmallFileAndWait,
  createOperationsFixture,
  detailsDialog,
  dismissConflict,
  openQueue,
  openSourceAndDest,
  parkCopyOnCollision,
  readDrawerJobs,
  waitForMainWindow,
  type OperationsFixture,
} from "./helpers/operations.ts";

let desktop: RunningDesktop | undefined;
let fixture: OperationsFixture | undefined;

test.beforeAll(async () => {
  test.setTimeout(180_000);
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
  fixture = await createOperationsFixture();
  desktop = await startDesktopWithFixture(fixture, ATTACH_TIMEOUT_MS, CHILD_ENV);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
});

test.describe("operations queue — Active-first History and Queue/Details targets", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("opens Active unfinished work after History jobs, and Details is not the drawer", async ({
    tauriPage,
  }) => {
    test.setTimeout(240_000);
    if (!desktop || !fixture) throw new Error("operations fixture did not start");
    const page = await waitForMainWindow(tauriPage);
    await openSourceAndDest(page, fixture);

    // Three completed copies become History. Each destination is the source bytes.
    for (const file of fixture.smallFiles) {
      await copySmallFileAndWait(page, fixture, file);
      expect(await readFile(join(fixture.destDir, file.name))).toEqual(file.contents);
    }

    await parkCopyOnCollision(page, fixture);
    await dismissConflict(page);

    const copiedFirst = await readFile(join(fixture.destDir, fixture.firstCopied));
    expect(copiedFirst).toEqual(fixture.firstCopiedBytes);
    expect(await readFile(join(fixture.destDir, fixture.collision))).toEqual(fixture.collidingBytes);

    await expect(page.getByTestId("global-activity-row")).not.toHaveAttribute("data-activity", "idle", {
      timeout: 15_000,
    });
    const toggle = page.locator(".activity-row__queue-toggle");
    await expect(toggle).toHaveText(/Queue \d+/);

    await openQueue(page);
    // No space after the label: `.job-panel__tab` is a flex container, so its
    // count chip is a flex item and `innerText` reads "Active\n1\n".
    const activeTab = page.locator('#job-panel [role="tab"]').filter({ hasText: /^Active/ });
    const historyTab = page.locator('#job-panel [role="tab"]').filter({ hasText: /^History/ });
    await expect(activeTab).toHaveAttribute("aria-selected", "true");
    await expect(historyTab).toHaveAttribute("aria-selected", "false");
    await expect(historyTab).toContainText(/History\s*[1-9]/);

    const visible = await readDrawerJobs(page);
    expect(visible.length, "Active must show unfinished work without a History scroll").toBeGreaterThan(0);
    expect(
      visible.every((job) => job.state !== "Completed" && job.state !== "Cancelled"),
      `Active listed terminal work: ${JSON.stringify(visible)}`,
    ).toBe(true);
    expect(
      visible.some((job) => job.state === "AwaitingDecision"),
      `no parked copy in Active: ${JSON.stringify(visible)}`,
    ).toBe(true);

    const listTop = (await page.evaluate(`(() => {
      const list = document.querySelector("#job-panel .job-panel__list");
      return list ? list.scrollTop : null;
    })()`)) as number | null;
    expect(listTop, "opening Queue must not start scrolled into History").toBe(0);

    await closeQueue(page);
    await expect(detailsDialog(page)).toHaveCount(0);

    await page.locator('.activity-row__control[data-action="details"]').click();
    await expect(detailsDialog(page)).toBeVisible({ timeout: 15_000 });
    await expect(page.locator("#job-panel")).toHaveCount(0);
    await expect(detailsDialog(page)).toHaveClass(/shell-overlay/);
    await expect(detailsDialog(page)).toHaveClass(/transfer-details/);

    await page.keyboard.press("Escape");
    await expect(detailsDialog(page)).toHaveCount(0, { timeout: 15_000 });
    await expect(page.getByTestId("global-activity-row")).not.toHaveAttribute("data-activity", "idle");
    expect(await readFile(join(fixture.destDir, fixture.collision))).toEqual(fixture.collidingBytes);
  });
});
