import { rowNames } from "./helpers/rowNames.ts";
import { readFile } from "node:fs/promises";
import { join, resolve } from "node:path";

import type { Page } from "@playwright/test";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  createV2bAcceptanceFixture,
  type V2bAcceptanceFixture,
} from "./helpers/fixture.ts";
import {
  canonicalRegistry,
  readHelpRegistry,
  readPaletteRegistry,
} from "./helpers/help.ts";
import { expect, test } from "./fixtures.ts";
import { confirmTransferRequest } from "./helpers/operations.ts";

const ASSERT_TIMEOUT_MS = 30_000;
const WINDOW_TIMEOUT_MS = 60_000;

async function row(page: Page, side: "left" | "right", name: string) {
  const namesSelector = `[data-testid="pane-${side}-rows"] .row`;
  await expect.poll(() => rowNames(page, namesSelector), { timeout: ASSERT_TIMEOUT_MS })
    .toContain(name);
  const index = (await rowNames(page, namesSelector)).indexOf(name);
  if (index < 0) throw new Error(`visible fixture row is missing: ${name}`);
  return page.locator(
    `[data-testid="pane-${side}-rows"] .row:nth-child(${index + 1})`,
  );
}

async function openContextMenu(page: Page, side: "left" | "right", name: string) {
  const target = await row(page, side, name);
  await expect(target).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  const bounds = await target.boundingBox();
  if (bounds == null) throw new Error(`visible fixture row has no bounds: ${name}`);
  await page.mouse.click(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2, {
    button: "right",
  });
  await expect(page.getByTestId("context-menu")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
}

async function expectBytes(path: string, expected: Buffer) {
  await expect
    .poll(async () => {
      try {
        return await readFile(path);
      } catch {
        return null;
      }
    }, { timeout: ASSERT_TIMEOUT_MS })
    .toEqual(expected);
}

async function moveCursorTo(page: Page, side: "left" | "right", name: string) {
  const cursor = page.locator(`[data-testid="pane-${side}-rows"] .row--cursor`);
  const seen: string[] = [];
  for (let index = 0; index < 12; index += 1) {
    const current = (await cursor.count()) > 0 ? ((await cursor.getAttribute("aria-label")) ?? "").trim() : "";
    seen.push(current);
    if (current === name) return;
    await page.keyboard.press("ArrowDown");
  }
  throw new Error(`keyboard cursor never reached ${side} fixture row ${name}; saw ${JSON.stringify(seen)}`);
}

test.describe("V2-b complete discoverability workflows in packaged WebKit", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  let desktop: RunningDesktop | undefined;
  let fixture: V2bAcceptanceFixture | undefined;

  test.beforeEach(async () => {
    const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
    if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
    fixture = await createV2bAcceptanceFixture();
    desktop = await startDesktopWithFixture(fixture);
    expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
  });

  test.afterEach(async () => {
    if (desktop) await stopDesktop(desktop.process);
    desktop = undefined;
    fixture = undefined;
  });

  test("pointer controls complete navigate, filter, select, copy, rename, view, and find", async ({
    tauriPage,
  }) => {
    test.setTimeout(240_000);
    if (!fixture) throw new Error("V2-b fixture did not start");
    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    await page.getByTestId("pane-right").locator(".tabstrip__label").click();
    await expect(page.locator('.pane[data-side="right"][data-active="true"]')).toBeVisible();
    await (await row(page, "right", fixture.destinationName)).dblclick();
    await expect(page.getByTestId("pane-right-breadcrumbs")).toContainText(
      fixture.destinationName,
      { timeout: ASSERT_TIMEOUT_MS },
    );
    await page.getByTestId("pane-left").locator(".tabstrip__label").click();
    await expect(page.locator('.pane[data-side="left"][data-active="true"]')).toBeVisible();
    await (await row(page, "left", fixture.sourceName)).dblclick();
    await expect(page.getByTestId("pane-left-breadcrumbs")).toContainText(
      fixture.sourceName,
      { timeout: ASSERT_TIMEOUT_MS },
    );

    await page.getByTestId("pane-left-filter-toggle").click();
    await page.getByTestId("pane-left-quick-filter").fill(fixture.filterNeedle);
    const filteredNames = page.getByTestId("pane-left-rows").locator(".row");
    await expect(filteredNames).toHaveCount(1);
    await expect(filteredNames.first()).toHaveAttribute("aria-label", fixture.payloadName);

    await openContextMenu(page, "left", fixture.payloadName);
    await page.getByTestId("context-menu-select-toggle-size").click();
    await expect(await row(page, "left", fixture.payloadName)).toHaveClass(/row--selected/);

    await page.getByTestId("fnbar-file-copy").click();
    await confirmTransferRequest(page);
    const copiedPath = join(fixture.destinationDir, fixture.payloadName);
    await expectBytes(copiedPath, fixture.payloadBytes);
    await expect(await row(page, "right", fixture.payloadName)).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });

    await openContextMenu(page, "right", fixture.payloadName);
    await page.getByTestId("context-menu-file-rename").click();
    // Context-menu Rename edits the row's filename inline (the name prompt
    // dialog was replaced by `pane-inline-rename`).
    const renameEditor = page.getByTestId("pane-right-inline-rename");
    await expect(renameEditor).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await renameEditor.fill(fixture.renamedName);
    await page.keyboard.press("Enter");
    const renamedPath = join(fixture.destinationDir, fixture.renamedName);
    await expectBytes(renamedPath, fixture.payloadBytes);
    await expect
      .poll(async () => {
        try {
          await readFile(copiedPath);
          return false;
        } catch {
          return true;
        }
      }, { timeout: ASSERT_TIMEOUT_MS })
      .toBe(true);
    await expectBytes(join(fixture.sourceDir, fixture.payloadName), fixture.payloadBytes);

    await (await row(page, "right", fixture.renamedName)).click();
    await page.getByTestId("fnbar-view-open").click();
    await expect(page.getByTestId("viewer-path")).toContainText(fixture.renamedName);
    await expect(page.getByTestId("viewer-scroller")).toContainText(fixture.payloadText);
    await page.getByTestId("viewer-close").click();

    await page.getByTestId("toolbar-find-start").click();
    await expect(page.getByTestId("find-overlay")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await page.getByTestId("find-name-input").fill(fixture.renamedName);
    await page.getByTestId("find-start").click();
    await expect(page.getByTestId("find-results")).toContainText(fixture.renamedName, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect(page.getByTestId("find-footer")).not.toContainText("Failed");
    await page.getByTestId("find-cancel").click();
  });

  test("keyboard routes complete the same chain and every command remains discoverable", async ({
    tauriPage,
  }) => {
    test.setTimeout(240_000);
    if (!fixture) throw new Error("V2-b fixture did not start");
    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    await expect(page.locator('.pane[data-side="left"][data-active="true"]')).toBeVisible();
    await page.keyboard.press("ArrowDown");
    await expect(page.locator('[data-testid="pane-left-rows"] .row--cursor'))
      .toHaveAttribute("aria-label", fixture.sourceName);
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("pane-left-breadcrumbs")).toContainText(
      fixture.sourceName,
      { timeout: ASSERT_TIMEOUT_MS },
    );

    await page.keyboard.press("Tab");
    await expect(page.locator('.pane[data-side="right"][data-active="true"]')).toBeVisible();
    await page.keyboard.press("End");
    await expect(page.locator('[data-testid="pane-right-rows"] .row--cursor'))
      .toHaveAttribute("aria-label", fixture.destinationName);
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("pane-right-breadcrumbs")).toContainText(
      fixture.destinationName,
      { timeout: ASSERT_TIMEOUT_MS },
    );
    await page.keyboard.press("Tab");
    await expect(page.locator('.pane[data-side="left"][data-active="true"]')).toBeVisible();

    await page.keyboard.press("Control+F");
    await expect(page.getByTestId("pane-left-quick-filter")).toBeFocused();
    await page.keyboard.type(fixture.filterNeedle);
    await expect(page.getByTestId("pane-left-rows").locator(".row").first()).toHaveAttribute("aria-label",
      fixture.payloadName,
    );
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("pane-left-quick-filter")).toHaveValue("");
    await expect(page.getByTestId("pane-left-rows")).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
    await expect(page.getByTestId("pane-left-rows").locator(".row")).toHaveCount(2);
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("ArrowUp");
    await expect(page.locator('[data-testid="pane-left-rows"] .row--cursor'))
      .toHaveAttribute("aria-label", fixture.payloadName);
    await page.keyboard.press("Insert");
    await expect(await row(page, "left", fixture.payloadName)).toHaveClass(/row--selected/);
    await page.keyboard.press("F5");
    await confirmTransferRequest(page);
    await expectBytes(join(fixture.destinationDir, fixture.payloadName), fixture.payloadBytes);

    await page.keyboard.press("Tab");
    await moveCursorTo(page, "right", fixture.payloadName);
    await page.keyboard.press("Shift+F6");
    const renamePrompt = page.getByTestId("pane-right-inline-rename");
    await expect(renamePrompt).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
    await page.keyboard.press("Control+A");
    await page.keyboard.type(fixture.renamedName);
    await page.keyboard.press("Enter");
    await expectBytes(join(fixture.destinationDir, fixture.renamedName), fixture.payloadBytes);
    await expectBytes(join(fixture.sourceDir, fixture.payloadName), fixture.payloadBytes);
    await expect(renamePrompt).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect
      .poll(() => rowNames(page, '[data-testid="pane-right-rows"] .row'), {
        timeout: ASSERT_TIMEOUT_MS,
      })
      .toContain(fixture.renamedName);
    await page.keyboard.press("Home");
    await expect(page.locator('[data-testid="pane-right-rows"] .row--cursor'))
      .toHaveAttribute("aria-label", fixture.renamedName);

    await page.keyboard.press("F3");
    await expect(page.getByTestId("viewer-path")).toContainText(fixture.renamedName);
    await expect(page.getByTestId("viewer-scroller")).toContainText(fixture.payloadText);
    // The Tauri bridge emits untrusted Tab events, so WebKit does not perform
    // native dialog focus traversal. Focus the visible Close control as the
    // harness seam; F3 remains the only user action under test.
    await page.getByTestId("viewer-close").focus();
    await page.keyboard.press("F3");
    await expect(page.getByTestId("viewer-overlay")).toHaveCount(0);

    await page.keyboard.press("Alt+F7");
    await expect(page.getByTestId("find-name-input")).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
    // Untrusted synthetic keystrokes neither insert text nor trigger implicit
    // form submission, so the earlier type+Enter only "worked" against the
    // match-all session the chord used to auto-start (a spec violation, now
    // fixed: the chord opens the panel; the FORM dispatches find.start).
    // Same harness seam as find-form-jump: fill, then the Start control.
    await page.getByTestId("find-name-input").fill(fixture.renamedName);
    await page.getByTestId("find-start").click();
    await expect(page.getByTestId("find-results")).toContainText(fixture.renamedName, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect(page.getByTestId("find-footer")).not.toContainText("Failed");
    // Same untrusted-Tab harness seam as Viewer: focus an existing visible
    // dialog control, then test the real re-Alt+F7 close route.
    await page.getByTestId("find-close").focus();
    await page.keyboard.press("Alt+F7");
    await expect(page.getByTestId("find-overlay")).toHaveCount(0);

    await page.keyboard.press("Control+P");
    const palette = page.locator('dialog[aria-label="Command palette"]');
    await expect(palette.locator(".shell-overlay__row").first()).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    const paletteRegistry = await readPaletteRegistry(page);
    await page.keyboard.press("Escape");
    await expect(palette).toHaveCount(0);

    await page.keyboard.press("F1");
    await expect(page.getByTestId("help-dialog")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect
      .poll(
        () => page.locator('.help-overlay__command[data-testid^="help-command-"]').count(),
        { timeout: ASSERT_TIMEOUT_MS },
      )
      .toBe(paletteRegistry.length);
    const helpRegistry = await readHelpRegistry(page);
    expect(canonicalRegistry(helpRegistry)).toEqual(canonicalRegistry(paletteRegistry));
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("help-dialog")).toHaveCount(0);

    for (const testId of [
      "fnbar-file-copy",
      "fnbar-view-open",
      // Find and the Settings/Help/Themes menu live in the toolbar now.
      "toolbar-find-start",
      "toolbar-menu",
      "pane-left-filter-toggle",
      "pane-right-filter-toggle",
    ]) {
      await expect(page.getByTestId(testId)).toBeVisible();
    }
    expect(paletteRegistry.length).toBeGreaterThan(0);
  });
});
