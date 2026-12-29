import { rowNames } from "./helpers/rowNames.ts";
import { access, readFile, readdir } from "node:fs/promises";
import { resolve, join } from "node:path";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  beginInAppDrag,
  dragInApp,
  dropInAppDrag,
  endInAppDrag,
  exactRowId,
  navigatePaneToChild,
  updateInAppDrag,
} from "./helpers/drag.ts";
import { createDragDropFixture, type DragDropFixture } from "./helpers/fixture.ts";
import { closeQueue, nativeClickSelector, openQueue } from "./helpers/operations.ts";

const ASSERT_TIMEOUT_MS = 20_000;
let desktop: RunningDesktop | undefined;
let fixture: DragDropFixture | undefined;

test.beforeAll(async () => {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
  fixture = await createDragDropFixture();
  desktop = await startDesktopWithFixture(fixture);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
});

test.describe("in-app drag and drop in packaged WebKit", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("proves copy, move, chosen-set, refusal, stale-tab, and feedback outcomes", async ({
    tauriPage,
  }) => {
    test.setTimeout(180_000);
    if (!fixture) throw new Error("drag fixture did not start");
    const page = await tauriPage.waitForWindow((window) => window.label === "main" || window.visible, {
      timeout: 30_000,
    });
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);
    await navigatePaneToChild(page, "right", fixture.destinationName, fixture.destinationDir);

    const listingNames = (side: "left" | "right") =>
      rowNames(page, `[data-testid="pane-${side}-rows"] .row`);
    const sourceSelector = async (name: string) => {
      return `#${await exactRowId(page, "left", name)}`;
    };
    const destinationSelector = '[data-testid="pane-right"]';
    const file = (role: string) => {
      const found = fixture!.sourceFiles.find(({ name }) => name.startsWith(`${role}-`));
      if (!found) throw new Error(`fixture file missing role ${role}`);
      return found;
    };
    const expectBytes = async (name: string, expected: Buffer) => {
      await expect(async () => {
        expect(await readFile(join(fixture!.destinationDir, name))).toEqual(expected);
      }).toPass({ timeout: ASSERT_TIMEOUT_MS });
      await expect(async () => expect(await listingNames("right")).toContain(name)).toPass({
        timeout: ASSERT_TIMEOUT_MS,
      });
    };
    // The Queue disclosure, not the band's progress area: task 4.1 retired the
    // whole-row toggle (`.activity-row__progress` is a plain container now)
    // and task 8.5 made the open drawer replace the band, so opening and
    // closing address two different controls. `openQueue`/`closeQueue`
    // (helpers/operations.ts) own that pair. Completed copy/move jobs live on
    // History (Active-first empty state); identify the new move by title.
    const openJobPanel = async () => {
      await openQueue(page);
      const historyTab = page.locator('#job-panel [role="tab"]').filter({ hasText: /^History/ });
      await page.evaluate(`(() => {
        const tab = [...document.querySelectorAll('#job-panel [role="tab"]')].find((el) =>
          /^\s*History/.test(el.textContent || "")
        );
        if (!(tab instanceof HTMLElement)) throw new Error("History tab missing");
        tab.click();
      })()`);
      await expect(historyTab).toHaveAttribute("aria-selected", "true");
      await expect(page.locator("#job-panel .job-panel__row").first()).toBeVisible({
        timeout: ASSERT_TIMEOUT_MS,
      });
    };
    const closeJobPanel = async () => {
      await closeQueue(page);
    };
    const visibleJobIds = async () => {
      const rows = await page.locator("#job-panel .job-panel__row").all();
      const ids: string[] = [];
      for (const row of rows) {
        const id = await row.getAttribute("data-job-id");
        if (id == null) throw new Error("visible queue row has no job identity");
        ids.push(id);
      }
      return ids.sort((left, right) => left.localeCompare(right, undefined, { numeric: true }));
    };

    const copy = file("copy");
    await dragInApp(page, await sourceSelector(copy.name), destinationSelector);
    await expectBytes(copy.name, copy.contents);
    await expect(page.getByTestId("pane-right")).toHaveAttribute("data-drag-target", "false");
    await expect(page.getByTestId("pane-right-drop-feedback")).toHaveCount(0);
    expect(await readFile(join(fixture.sourceDir, copy.name))).toEqual(copy.contents);
    expect(await listingNames("left")).toContain(copy.name);

    await openJobPanel();
    const moveJobIdsBefore = await visibleJobIds();
    await closeJobPanel();
    const move = file("move");
    await dragInApp(page, await sourceSelector(move.name), destinationSelector, { shiftKey: true });
    await expectBytes(move.name, move.contents);
    await expect(page.getByTestId("pane-right")).toHaveAttribute("data-drag-target", "false");
    await expect(page.getByTestId("pane-right-drop-feedback")).toHaveCount(0);
    await expect(async () => {
      await expect(access(join(fixture!.sourceDir, move.name))).rejects.toThrow();
    }).toPass({ timeout: ASSERT_TIMEOUT_MS });
    await expect(async () => expect(await listingNames("left")).not.toContain(move.name)).toPass({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await openJobPanel();
    const moveJobRows = page.locator("#job-panel .job-panel__row");
    await expect(moveJobRows).toHaveCount(moveJobIdsBefore.length + 1, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    const moveJobIdsAfter = await visibleJobIds();
    const newMoveJobIds = moveJobIdsAfter.filter((id) => !moveJobIdsBefore.includes(id));
    expect(newMoveJobIds).toHaveLength(1);
    const moveJob = page.locator(
      `#job-panel .job-panel__row[data-job-id="${newMoveJobIds[0]}"]`,
    );
    await expect(moveJob.locator(".job-panel__title")).toContainText(/Moving|move/);
    await expect(moveJob).toHaveAttribute("data-job-state", "Completed", {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await closeJobPanel();

    const chosenA = file("chosen-a");
    const chosenB = file("chosen-b");
    const unselected = file("unselected");
    for (const chosen of [chosenA, chosenB]) {
      await nativeClickSelector(page, `#${await exactRowId(page, "left", chosen.name)}`, {
        ctrlKey: true,
      });
    }
    await expect(page.locator('[data-testid="pane-left-rows"] .row--selected')).toHaveCount(2, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await dragInApp(page, await sourceSelector(unselected.name), destinationSelector);
    await expectBytes(chosenA.name, chosenA.contents);
    await expectBytes(chosenB.name, chosenB.contents);
    await expect(page.getByTestId("pane-right")).toHaveAttribute("data-drag-target", "false");
    await expect(page.getByTestId("pane-right-drop-feedback")).toHaveCount(0);
    expect(await listingNames("right")).not.toContain(unselected.name);
    await expect(access(join(fixture.destinationDir, unselected.name))).rejects.toThrow();

    const snapshot = async () => ({
      source: (await readdir(fixture!.sourceDir)).sort(),
      destination: (await readdir(fixture!.destinationDir)).sort(),
      leftListing: (await rowNames(page, '[data-testid="pane-left-rows"] .row')).sort(),
      rightListing: (await rowNames(page, '[data-testid="pane-right-rows"] .row')).sort(),
    });
    // Clear task 3.2's selected set using the same Ctrl-click production input.
    for (const chosen of [file("chosen-a"), file("chosen-b")]) {
      await nativeClickSelector(page, `#${await exactRowId(page, "left", chosen.name)}`, {
        ctrlKey: true,
      });
    }
    await expect(page.locator('[data-testid="pane-left-rows"] .row--selected')).toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });

    const samePane = file("same-pane");
    const beforeSamePane = await snapshot();
    await dragInApp(
      page,
      await sourceSelector(samePane.name),
      '[data-testid="pane-left"]',
    );
    await expect(page.getByTestId("pane-left")).toHaveAttribute("data-drag-target", "false");
    expect(await snapshot()).toEqual(beforeSamePane);

    const dragEnd = file("drag-end");
    const beforeEnd = await snapshot();
    await beginInAppDrag(
      page,
      await sourceSelector(dragEnd.name),
      '[data-testid="pane-right"]',
    );
    await expect(page.getByTestId("pane-right-drop-feedback")).toHaveText("Copy");
    await updateInAppDrag(page, { shiftKey: true });
    await expect(page.getByTestId("pane-right-drop-feedback")).toHaveText("Move");
    await endInAppDrag(page);
    await expect(page.getByTestId("pane-right")).toHaveAttribute("data-drag-target", "false");
    expect(await snapshot()).toEqual(beforeEnd);

    // Make the right pane active through its visible tab, capture that tab by
    // entering the target, then create a different active tab before drop.
    const currentRightTab = page.locator(
      '.pane[data-side="right"] button[data-tab-id][aria-current="page"]',
    );
    const capturedTab = await currentRightTab.getAttribute("data-tab-id");
    await nativeClickSelector(
      page,
      '.pane[data-side="right"] button[data-tab-id][aria-current="page"]',
    );
    await expect(page.locator('.pane[data-side="right"][data-active="true"]')).toBeVisible();
    const stale = file("stale-tab");
    const beforeStale = await snapshot();
    await openJobPanel();
    const staleJobIdsBefore = await visibleJobIds();
    await closeJobPanel();
    await beginInAppDrag(
      page,
      await sourceSelector(stale.name),
      '[data-testid="pane-right"]',
    );
    await expect(page.getByTestId("pane-right-drop-feedback")).toHaveText("Copy");
    await page.keyboard.press("Control+T");
    await expect(page.locator('.pane[data-side="right"] button[data-tab-id]')).toHaveCount(2, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    const changedTab = await page
      .locator('.pane[data-side="right"] button[data-tab-id][aria-current="page"]')
      .getAttribute("data-tab-id");
    expect(changedTab).not.toBe(capturedTab);
    await dropInAppDrag(page);
    await expect(page.getByTestId("pane-right")).toHaveAttribute("data-drag-target", "false");

    // A row click crosses the same gateway after the drop handler. Observing
    // its cursor result proves any wrongly redirected transfer has already
    // passed through command submission before we inspect the queue and disk.
    const staleBarrierRow = page.locator(
      `#${await exactRowId(page, "left", stale.name)}`,
    );
    await nativeClickSelector(page, `#${await exactRowId(page, "left", stale.name)}`);
    await expect(page.locator('.pane[data-side="left"][data-active="true"]')).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect(staleBarrierRow).toHaveClass(/row--cursor/, { timeout: ASSERT_TIMEOUT_MS });
    await openJobPanel();
    const staleJobIdsAfter = await visibleJobIds();
    expect(staleJobIdsAfter).toEqual(staleJobIdsBefore);
    await closeJobPanel();
    expect(await snapshot()).toEqual(beforeStale);
    console.log("IN_APP_DRAG_DROP_ALL_SCENARIOS_OK");
  });
});
