import { access, readFile, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { dragInApp, exactRowId, navigatePaneToChild } from "./helpers/drag.ts";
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

test.describe("workspace-global undo in packaged WebKit", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("proves placement, empty/busy/ready states, input parity, and stale preservation", async ({
    tauriPage,
  }) => {
    test.setTimeout(180_000);
    if (!fixture) throw new Error("undo fixture did not start");

    const page = await tauriPage.waitForWindow((window) => window.label === "main" || window.visible, {
      timeout: 30_000,
    });
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);
    await navigatePaneToChild(page, "right", fixture.destinationName, fixture.destinationDir);

    const undo = page.getByTestId("global-undo");
    const activityRow = page.getByTestId("global-activity-row");
    await expect(activityRow).toBeVisible();
    const placement = await page.evaluate<{
      rowParent: string | null;
      insidePane: boolean;
      trailingRight: number;
      rowRight: number;
    }>(`(() => {
      const row = document.querySelector('[data-testid="global-activity-row"]');
      const undo = document.querySelector('[data-testid="global-undo"]');
      // Redo sits after Undo and is the last control in the row.
      const redo = document.querySelector('[data-testid="global-redo"]');
      if (!(row instanceof HTMLElement) || !(undo instanceof HTMLElement) || !(redo instanceof HTMLElement)) {
        throw new Error('global activity controls missing');
      }
      const rowRect = row.getBoundingClientRect();
      const redoRect = redo.getBoundingClientRect();
      return {
        rowParent: row.parentElement?.className ?? null,
        insidePane: row.closest('.pane') != null || undo.closest('.pane') != null,
        trailingRight: Math.round(redoRect.right),
        rowRight: Math.round(rowRect.right),
      };
    })()`);
    expect(placement.rowParent).toBe("app");
    expect(placement.insidePane).toBe(false);
    // The trailing control keeps the same 12px inset as the status copy.
    expect(placement.rowRight - placement.trailingRight).toBe(12);

    await expect(undo).toHaveAttribute("aria-disabled", "true");
    await expect(undo).toHaveAttribute("aria-label", /nothing to undo/i);

    const sourceFile = (role: string) => {
      const found = fixture!.sourceFiles.find(({ name }) => name.startsWith(`${role}-`));
      if (!found) throw new Error(`fixture file missing role ${role}`);
      return found;
    };
    const destinationSelector = '[data-testid="pane-right"]';
    const copyIntoDestination = async (role: string) => {
      const file = sourceFile(role);
      const sourceSelector = `#${await exactRowId(page, "left", file.name)}`;
      await dragInApp(page, sourceSelector, destinationSelector);
      await expect(async () => {
        expect(await readFile(join(fixture!.destinationDir, file.name))).toEqual(file.contents);
      }).toPass({ timeout: ASSERT_TIMEOUT_MS });
      await expect(undo).toHaveAttribute("aria-disabled", "false", {
        timeout: ASSERT_TIMEOUT_MS,
      });
      await expect(undo).toHaveAttribute("aria-label", "Undo Copy (Ctrl+Z)");
      return file;
    };
    const expectDestinationRemoved = async (name: string) => {
      await expect(async () => {
        await expect(access(join(fixture!.destinationDir, name))).rejects.toThrow();
      }).toPass({ timeout: ASSERT_TIMEOUT_MS });
    };
    const undoJobStates = () =>
      page.evaluate<string[]>(`(() => Array.from(
        document.querySelectorAll('#job-panel .job-panel__row')
      ).filter((row) => /Undo|undo/i.test(row.querySelector('.job-panel__title')?.textContent ?? ''))
        .map((row) => row.getAttribute('data-job-state') ?? 'missing'))()`);
    const openHistory = async () => {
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

    // Pointer activation removes the copied output and records an ordinary reverse job.
    // After native XTEST drags, Playwright's locator.click is a no-op on the
    // band — same as the Queue toggle, so reuse the native click helper.
    const pointerCopy = await copyIntoDestination("copy");
    await nativeClickSelector(page, '[data-testid="global-undo"]');
    await expectDestinationRemoved(pointerCopy.name);
    await openHistory();
    await expect(async () => expect(await undoJobStates()).toContain("Completed")).toPass({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await closeQueue(page);

    // The shipped Ctrl+Z binding reaches the same command and has the same domain result.
    const keyboardCopy = await copyIntoDestination("move");
    await page.keyboard.press("Control+Z");
    await expectDestinationRemoved(keyboardCopy.name);

    // A changed output is never guessed away. The reverse job may fail, but bytes stay exact.
    const staleCopy = await copyIntoDestination("chosen-a");
    await openHistory();
    const undoJobsBeforeStaleRefusal = (await undoJobStates()).length;
    expect(undoJobsBeforeStaleRefusal).toBe(2);
    await closeQueue(page);
    const changedBytes = Buffer.from(`externally changed ${staleCopy.name}`, "utf8");
    const staleDestination = join(fixture.destinationDir, staleCopy.name);
    await writeFile(staleDestination, changedBytes);
    await page.keyboard.press("Control+Z");
    await expect(page.locator(".statusbar__error")).toContainText(/filesystem state changed/i, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    expect(await readFile(staleDestination)).toEqual(changedBytes);
    await openHistory();
    expect((await undoJobStates()).length).toBe(undoJobsBeforeStaleRefusal);
    await closeQueue(page);

    // A parked copy keeps the queue active, so global undo reports Busy and cannot activate.
    const busyCopy = sourceFile("chosen-b");
    const occupiedBytes = Buffer.from(`occupied ${busyCopy.name}`, "utf8");
    await writeFile(join(fixture.destinationDir, busyCopy.name), occupiedBytes);
    const busySource = `#${await exactRowId(page, "left", busyCopy.name)}`;
    await dragInApp(page, busySource, destinationSelector);
    await expect(page.getByRole("dialog", { name: "Conflict decision" })).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect(undo).toHaveAttribute("aria-disabled", "true");
    await expect(undo).toHaveAttribute("aria-label", /active|busy|finish|wait/i);
    await undo.click();
    await expect(page.getByRole("dialog", { name: "Conflict decision" })).toBeVisible();
    expect(await readFile(join(fixture.destinationDir, busyCopy.name))).toEqual(occupiedBytes);

    console.log("GLOBAL_UNDO_ALL_SCENARIOS_OK");
  });
});
