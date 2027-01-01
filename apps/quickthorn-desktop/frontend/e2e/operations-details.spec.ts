/**
 * Native desktop product loop for workspace-operations-redesign task 6.2:
 * Details tracks, Review-from-Details closes the native dialog then the
 * existing conflict card, and Close/Escape leave the copy running.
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
  CHILD_ENV,
  conflictCard,
  createOperationsFixture,
  detailsDialog,
  dismissConflict,
  fileExists,
  openSourceAndDest,
  parkCopyOnCollision,
  stagingArtefacts,
  waitForMainWindow,
  type OperationsFixture,
} from "./helpers/operations.ts";

/**
 * Inverse of the product's `formatBytes` for the exact power-of-two payloads
 * this fixture writes. Anything that is not a real byte count (the old "—"
 * placeholder, an empty cell) parses to NaN so a missing number fails loudly
 * instead of quietly matching.
 */
function parseFormattedBytes(text: string): number {
  const match = /^([\d.]+)\s*(B|KB|MB|GB|TB)$/.exec(text);
  if (!match) return Number.NaN;
  const scale: Record<string, number> = { B: 1, KB: 1024, MB: 1024 ** 2, GB: 1024 ** 3, TB: 1024 ** 4 };
  return Number(match[1]) * scale[match[2]!]!;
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
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
});

test.describe("operations details — tracks, Review, dismissal", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("shows independent tracks, Review returns to the conflict card, and Escape does not cancel", async ({
    tauriPage,
  }) => {
    test.setTimeout(240_000);
    if (!desktop || !fixture) throw new Error("operations fixture did not start");
    const page = await waitForMainWindow(tauriPage);
    await openSourceAndDest(page, fixture);

    await parkCopyOnCollision(page, fixture);
    await dismissConflict(page);
    expect(await readFile(join(fixture.destDir, fixture.firstCopied))).toEqual(fixture.firstCopiedBytes);
    expect(await readFile(join(fixture.destDir, fixture.collision))).toEqual(fixture.collidingBytes);

    // Pointer: Details slot opens the native dialog.
    await page.locator('.activity-row__control[data-action="details"]').click();
    await expect(detailsDialog(page)).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect(page.locator("#job-panel")).toHaveCount(0);

    const overall = detailsDialog(page).locator('[role="progressbar"][aria-label="Overall progress"]');
    const current = detailsDialog(page).locator('section[aria-label="Current file"], section[aria-label="Files processed"]');
    await expect(overall).toBeVisible();
    await expect(current).toBeVisible();

    await detailsDialog(page).locator(".transfer-details__disclosure").click();
    await expect(detailsDialog(page).locator(".transfer-details__table tbody tr").first()).toBeVisible();

    // FileOutcomeRow now carries the engine's own per-row bytes (task 9.3) and
    // the mockup requires them, so the settled row for the file that already
    // landed must report its real transferred/total — not "—". Both expected
    // numbers come from the fixture's own payload length, never from a constant.
    const outcomeCells = (await page.evaluate(`(() => [...document.querySelectorAll(".transfer-details__table tbody tr")].map((tr) => ({
      name: (tr.querySelector("td:nth-child(1)")?.textContent ?? "").trim(),
      transferred: (tr.querySelector("td:nth-child(3)")?.textContent ?? "").trim(),
    })))()`)) as Array<{ name: string; transferred: string }>;
    expect(outcomeCells.length, "Files tab must list the copy's outcomes").toBeGreaterThan(0);
    const copiedCell = outcomeCells.find((cell) => cell.name === fixture.firstCopied);
    expect(copiedCell, `copied row missing from ${JSON.stringify(outcomeCells)}`).toBeTruthy();
    expect(
      copiedCell!.transferred.split("/").map((part) => parseFormattedBytes(part.trim())),
      `copied row must report its real bytes; got ${JSON.stringify(copiedCell)}`,
    ).toEqual([fixture.firstCopiedBytes.length, fixture.firstCopiedBytes.length]);

    // Review from Details closes the modal, then the existing non-modal card.
    await detailsDialog(page).locator('[data-action="reopenConflict"]').click();
    await expect(detailsDialog(page)).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect(conflictCard(page)).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect(conflictCard(page)).toHaveAttribute("aria-modal", "false");
    const dialogCount = (await page.evaluate(
      `document.querySelectorAll("dialog[open]").length`,
    )) as number;
    expect(dialogCount, "Review must not open a second showModal").toBe(0);

    // Synthetic Tab cannot move focus in this harness (untrusted KeyboardEvent
    // never runs the browser's Tab-order default — same gap as
    // config-ui-keyboard / visual-shell-supplemental). Prove the existing
    // non-modal card is a real Tab stop: enabled decision buttons sit in it
    // and one of them can take focus.
    const reach = (await page.evaluate(`(() => {
      const card = document.querySelector(".conflict-card");
      const buttons = [...(card?.querySelectorAll("[data-decision]") ?? [])];
      const first = buttons[0];
      if (!(card instanceof HTMLElement) || !(first instanceof HTMLButtonElement) || first.disabled) {
        return { ok: false, count: buttons.length };
      }
      first.focus();
      const active = document.activeElement;
      return {
        ok: active === first && !!active.closest(".conflict-card"),
        decision: first.getAttribute("data-decision"),
        count: buttons.length,
        type: first.getAttribute("type"),
      };
    })()`)) as { ok: boolean; decision?: string | null; count?: number; type?: string | null };
    expect(reach.ok, `Review must leave a focusable conflict-card decision: ${JSON.stringify(reach)}`).toBe(true);
    expect(reach.count, "conflict card must expose Skip/Overwrite/Overwrite older/Rename/Fail").toBe(5);
    expect(reach.type).toBe("button");
    expect(reach.decision).toBeTruthy();

    await dismissConflict(page);
    expect(await readFile(join(fixture.destDir, fixture.collision))).toEqual(fixture.collidingBytes);
    await expect(page.getByTestId("global-activity-row")).not.toHaveAttribute("data-activity", "idle");

    // Keyboard open: the Details slot is a real button that takes focus.
    // Synthetic Enter does not run the native button default in this
    // harness (untrusted KeyboardEvent), so activation is the click handler
    // a trusted Enter would fire after keydown captured the job id.
    const detailsBtn = page.locator('.activity-row__control[data-action="details"]').first();
    await detailsBtn.focus();
    expect(
      await page.evaluate(`document.activeElement?.getAttribute("data-action")`),
    ).toBe("details");
    await detailsBtn.click();
    await expect(detailsDialog(page)).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await page.keyboard.press("Escape");
    await expect(detailsDialog(page)).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });

    // Held on the collision — the copy stays parked (not cancelled). First
    // file already landed; the occupied dest file is untouched; no staging.
    await expect(page.getByTestId("global-activity-row")).not.toHaveAttribute("data-activity", "idle");
    expect(await readFile(join(fixture.destDir, fixture.firstCopied))).toEqual(fixture.firstCopiedBytes);
    expect(await readFile(join(fixture.destDir, fixture.collision))).toEqual(fixture.collidingBytes);
    expect(await fileExists(join(fixture.sourceDir, fixture.firstCopied))).toBe(true);
    expect(await stagingArtefacts(fixture.destDir)).toEqual([]);
    expect(await stagingArtefacts(fixture.sourceDir)).toEqual([]);
  });

});
