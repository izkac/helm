import { rowNames } from "./helpers/rowNames.ts";
/**
 * Real-WebKit acceptance for the command-registry file context menu.
 *
 * This drives only DOM events and visible controls in the packaged Tauri app.
 * It deliberately does not call the bridge or core from Playwright.
 */
import { mkdir, readdir } from "node:fs/promises";
import { join, resolve } from "node:path";
import type { TauriPage } from "@srsholmes/tauri-playwright";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { createLivePaneChromeFixture, type LivePaneChromeFixture } from "./helpers/fixture.ts";
import { expect, test } from "./fixtures.ts";

const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ASSERT_TIMEOUT_MS = 20_000;
const WINDOW_TIMEOUT_MS = 60_000;
const REBIND_CHORD = "Ctrl+Alt+F9";
const REBIND_CHORD_PRESS = "Control+Alt+F9";

let desktop: RunningDesktop | undefined;
let fixture: LivePaneChromeFixture | undefined;

async function dispatchContextMenuAt(
  page: TauriPage,
  rowsSelector: string,
  rowName: string,
  coordinates: "row-center" | "viewport-bottom-right",
) {
  await page.evaluate(`(() => {
    const container = document.querySelector(${JSON.stringify(rowsSelector)});
    if (!container) throw new Error("originating listbox is missing");
    const row = Array.from(container.querySelectorAll('.row')).find((candidate) =>
      candidate.getAttribute("aria-label") === ${JSON.stringify(rowName)}
    );
    if (!row) throw new Error(${JSON.stringify(`fixture row is missing: ${rowName}`)});
    const bounds = row.getBoundingClientRect();
    const edge = ${JSON.stringify(coordinates)} === "viewport-bottom-right";
    row.dispatchEvent(new MouseEvent('contextmenu', {
      bubbles: true,
      cancelable: true,
      clientX: edge ? window.innerWidth - 1 : bounds.left + bounds.width / 2,
      clientY: edge ? window.innerHeight - 1 : bounds.top + bounds.height / 2,
      button: 2,
      buttons: 2,
      view: window,
    }));
  })()`);
}

test.beforeAll(async () => {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
  fixture = await createLivePaneChromeFixture();
  desktop = await startDesktopWithFixture(fixture);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
  desktop = undefined;
});

test.describe("command context menu in the real WebKit product", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("Right-click on an unmarked row leaves marks alone", async ({ tauriPage }) => {
    if (!desktop || !fixture) throw new Error("quickthorn-desktop fixture did not start");
    if (!("waitForWindow" in tauriPage)) throw new Error("desktop test requires the Tauri fixture");
    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);
    const side = await page.getAttribute('.pane[data-active="true"]', "data-side");
    expect(side).toMatch(/^(left|right)$/);
    const rowsSelector = `[data-testid="pane-${side}-rows"]`;
    await expect(page.locator(`${rowsSelector} .row:not(.row--parent)`)).toHaveCount(fixture.entryNames.length, {
      timeout: ASSERT_TIMEOUT_MS,
    });

    const [first, second, target] = fixture.filesByAscendingSize;
    if (!first || !second || !target) throw new Error("fixture needs three distinct files");
    const marked = [first, second].sort();
    for (const name of marked) {
      await page.locator(`${rowsSelector} .row[aria-label=${JSON.stringify(name)}] .row__check`).click();
    }
    const renderedMarks = async () => (await rowNames(page, `${rowsSelector} .row--selected`)).sort();
    await expect.poll(renderedMarks, { timeout: ASSERT_TIMEOUT_MS }).toEqual(marked);

    await dispatchContextMenuAt(page, rowsSelector, target, "row-center");
    const menu = page.getByTestId("context-menu");
    await expect(menu).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect.poll(renderedMarks, { timeout: ASSERT_TIMEOUT_MS }).toEqual(marked);
    await page.getByTestId("context-menu-view-open").click();
    await expect(menu).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect(page.getByTestId("viewer-path")).toHaveText(join(fixture.root, target), {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await page.getByTestId("viewer-close").click();
    await expect(page.getByTestId("viewer-overlay")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect.poll(renderedMarks, { timeout: ASSERT_TIMEOUT_MS }).toEqual(marked);

    const destination = join(fixture.isolation, "marked-copy");
    await mkdir(destination);
    await page.keyboard.press("F5");
    const copy = page.locator("dialog.transfer-request");
    await expect(copy).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await copy.locator('[role="combobox"]').fill(destination);
    const submit = copy.locator(".shell-overlay__btn--primary");
    await expect(submit).toBeEnabled({ timeout: ASSERT_TIMEOUT_MS });
    await submit.click();
    await expect.poll(async () => (await readdir(destination)).sort(), {
      timeout: ASSERT_TIMEOUT_MS,
    }).toEqual(marked);
    await expect(copy).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
  });

  test("targets the pointed row and follows live bindings, geometry, and keyboard focus", async ({
    tauriPage,
  }) => {
    test.setTimeout(240_000);
    if (!desktop || !fixture) throw new Error("quickthorn-desktop fixture did not start");
    if (!("waitForWindow" in tauriPage)) throw new Error("desktop test requires the Tauri fixture");

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );
    expect((await page.content()).includes(PLACEHOLDER_MARKER)).toBe(false);
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    const activeSide = await page.getAttribute('.pane[data-active="true"]', "data-side");
    expect(activeSide).toMatch(/^(left|right)$/);
    const side = activeSide as "left" | "right";
    const rowsTestId = `pane-${side}-rows`;
    const rowsSelector = `[data-testid="${rowsTestId}"]`;
    const rows = page.locator(`${rowsSelector} .row:not(.row--parent)`);
    await expect(rows).toHaveCount(fixture.entryNames.length, { timeout: ASSERT_TIMEOUT_MS });

    const fixtureFiles = [...fixture.filesByAscendingSize];
    expect(fixtureFiles.length, "fixture needs two distinct files").toBeGreaterThanOrEqual(2);
    const [cursorName, targetName] = fixtureFiles as [string, string, ...string[]];
    await page.evaluate(`(() => {
      const container = document.querySelector(${JSON.stringify(rowsSelector)});
      const row = Array.from(container?.querySelectorAll('.row') ?? []).find((candidate) =>
        candidate.getAttribute("aria-label") === ${JSON.stringify(cursorName)}
      );
      if (!row) throw new Error(${JSON.stringify(`fixture row is missing: ${cursorName}`)});
      row.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, view: window }));
    })()`);
    await expect(page.locator(`${rowsSelector} .row--cursor`)).toHaveAttribute("aria-label", cursorName, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    expect(await rowNames(page, `${rowsSelector} .row`)).toContain(targetName);

    await dispatchContextMenuAt(page, rowsSelector, targetName!, "row-center");
    const menu = page.getByTestId("context-menu");
    await expect(menu).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect(menu).toHaveAttribute("role", "menu");
    const menuItems = menu.locator('[role="menuitem"]');
    const separators = menu.locator('[role="separator"]');
    expect(await menuItems.count()).toBeGreaterThan(1);
    expect(await separators.count()).toBeGreaterThan(0);

    const viewItem = page.getByTestId("context-menu-view-open");
    await expect(viewItem).toHaveAttribute("role", "menuitem");
    await expect(viewItem.locator(".context-menu__label")).toHaveText(/View/);
    const initialViewBinding = (
      (await viewItem.locator(".context-menu__shortcut").textContent()) ?? ""
    ).trim();
    expect(initialViewBinding, "View must expose its current live-registry binding").not.toBe("");
    expect(initialViewBinding).not.toContain(REBIND_CHORD);

    await viewItem.click();
    await expect(menu).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect(page.getByTestId("viewer-overlay")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect(page.getByTestId("viewer-path")).toContainText(targetName!);
    // The clicked file is Markdown, which the viewer draws as a page.
    await expect(page.getByTestId("viewer-markdown")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await page.getByTestId("viewer-close").click();
    await expect(page.getByTestId("viewer-overlay")).toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });

    await dispatchContextMenuAt(page, rowsSelector, targetName!, "row-center");
    await page.getByTestId("context-menu-file-rename").click();
    // Context-menu Rename opens the inline editor on the clicked row — the
    // name-prompt dialog this spec used to drive was replaced by
    // `pane-inline-rename`.
    const renameEditor = page.getByTestId("pane-left-inline-rename");
    await expect(renameEditor).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    const renamedName = `renamed-${targetName}`;
    await renameEditor.fill(renamedName);
    await page.keyboard.press("Enter");
    await expect(renameEditor).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect(async () => {
      const names = await rowNames(page, `${rowsSelector} .row`);
      expect(names).toContain(renamedName);
      expect(names).not.toContain(targetName);
    }).toPass({ timeout: ASSERT_TIMEOUT_MS });

    await dispatchContextMenuAt(page, rowsSelector, renamedName, "viewport-bottom-right");
    await expect(menu).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    const geometry = await page.evaluate<{
      left: number;
      top: number;
      right: number;
      bottom: number;
      viewportWidth: number;
      viewportHeight: number;
    }>(`(() => {
      const popup = document.querySelector('[data-testid="context-menu"]');
      if (!popup) throw new Error("context menu is missing");
      const bounds = popup.getBoundingClientRect();
      return {
        left: bounds.left,
        top: bounds.top,
        right: bounds.right,
        bottom: bounds.bottom,
        viewportWidth: window.innerWidth,
        viewportHeight: window.innerHeight,
      };
    })()`);
    expect(geometry.left).toBeGreaterThanOrEqual(8);
    expect(geometry.top).toBeGreaterThanOrEqual(8);
    expect(geometry.right, JSON.stringify(geometry)).toBeLessThanOrEqual(
      geometry.viewportWidth - 8,
    );
    expect(geometry.bottom, JSON.stringify(geometry)).toBeLessThanOrEqual(
      geometry.viewportHeight - 8,
    );
    await page.evaluate(`document.querySelector(${JSON.stringify(rowsSelector)})?.dispatchEvent(
      new PointerEvent('pointerdown', { bubbles: true, cancelable: true })
    )`);
    await expect(menu).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });

    await page.keyboard.press("Control+P");
    const palette = page.locator('dialog[aria-label="Command palette"]');
    await expect(palette).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await page.keyboard.type("Open Settings");
    const settingsRow = palette.locator(".shell-overlay__row--active");
    await expect(settingsRow).toContainText("Open Settings", { timeout: ASSERT_TIMEOUT_MS });
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("settings-overlay")).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await page.getByTestId("settings-section-tab-keymap").click();
    await page.getByTestId("keymap-filter").fill("view.open");
    const commandRow = page.getByTestId("keymap-command-view.open");
    await expect(commandRow).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    // Enter rebinds the highlighted row, so wait until the filter put it there.
    await expect(commandRow).toHaveClass(/shell-overlay__row--active/, { timeout: ASSERT_TIMEOUT_MS });
    const bindings = page.getByTestId("keymap-bindings-view.open");
    await expect(bindings).toContainText(initialViewBinding);
    await page.getByTestId("keymap-command-list").focus();
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("keymap-armed")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await page.keyboard.press(REBIND_CHORD_PRESS);
    await expect(bindings).toContainText(REBIND_CHORD, { timeout: ASSERT_TIMEOUT_MS });
    await page.click(
      'dialog[data-testid="settings-overlay"] > .shell-overlay__actions > .shell-overlay__btn',
    );
    await expect(page.getByTestId("settings-overlay")).toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });

    await dispatchContextMenuAt(page, rowsSelector, renamedName, "row-center");
    await expect(
      page.getByTestId("context-menu-view-open").locator(".context-menu__shortcut"),
    ).toContainText(REBIND_CHORD, { timeout: ASSERT_TIMEOUT_MS });
    await page.evaluate(`document.querySelector(${JSON.stringify(rowsSelector)})?.dispatchEvent(
      new PointerEvent('pointerdown', { bubbles: true, cancelable: true })
    )`);
    await expect(menu).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });

    const origin = page.getByTestId(rowsTestId);
    await origin.focus();
    await expect(origin).toBeFocused();
    await page.keyboard.press("Shift+F10");
    await expect(menu).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    const focusedItemTestId = () =>
      page.evaluate(`document.activeElement?.getAttribute('data-testid') ?? null`);
    await expect
      .poll(focusedItemTestId, { timeout: ASSERT_TIMEOUT_MS })
      .toMatch(/^context-menu-/);
    const activePaneBeforeTab = await page.getAttribute('.pane[data-active="true"]', "data-side");
    const focusedBeforeTab = await focusedItemTestId();
    await page.keyboard.press("Tab");
    await expect(menu).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    expect(await page.getAttribute('.pane[data-active="true"]', "data-side")).toBe(
      activePaneBeforeTab,
    );
    expect(await focusedItemTestId()).toBe(focusedBeforeTab);

    const itemTestIds = await page.evaluate<Array<string | null>>(`Array.from(
      document.querySelectorAll('[data-testid="context-menu"] [role="menuitem"]')
    ).map((item) => item.getAttribute('data-testid'))`);
    expect(itemTestIds.length).toBeGreaterThan(1);
    expect(itemTestIds.every((id) => id != null)).toBe(true);

    await page.keyboard.press("End");
    expect(await focusedItemTestId()).toBe(itemTestIds.at(-1));
    await page.keyboard.press("ArrowDown");
    expect(await focusedItemTestId()).toBe(itemTestIds[0]);
    await page.keyboard.press("ArrowUp");
    expect(await focusedItemTestId()).toBe(itemTestIds.at(-1));
    await page.keyboard.press("Home");
    expect(await focusedItemTestId()).toBe(itemTestIds[0]);
    await page.keyboard.press("Escape");
    await expect(menu).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect(origin).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
    expect(
      await page.evaluate(
        `document.activeElement === document.querySelector(${JSON.stringify(rowsSelector)})`,
      ),
    ).toBe(true);
  });
});
