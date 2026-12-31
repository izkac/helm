import { resolve } from "node:path";

import type { Page } from "@playwright/test";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { createLivePaneChromeFixture } from "./helpers/fixture.ts";
import {
  canonicalRegistry,
  readCoreRegistry,
  readHelpRegistry,
  readHelpRowContexts,
  replaceSearch,
  type RegistryRow,
} from "./helpers/help.ts";
import { expect, test } from "./fixtures.ts";

const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ASSERT_TIMEOUT_MS = 20_000;
const WINDOW_TIMEOUT_MS = 60_000;
const REBOUND_COMMAND = "panel.switch";
const REBOUND_CHORD = "F5";

let desktop: RunningDesktop | undefined;
let registry: RegistryRow[] = [];

async function openHelpWithF1(page: Page): Promise<void> {
  await page.keyboard.press("F1");
  await expect(page.getByTestId("help-dialog")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  await expect(page.getByTestId("help-search")).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
}

async function closeHelp(page: Page): Promise<void> {
  await page.getByTestId("help-close").click();
  await expect(page.getByTestId("help-dialog")).toHaveCount(0, {
    timeout: ASSERT_TIMEOUT_MS,
  });
}

async function expectRegistryParity(page: Page, expected: readonly RegistryRow[]) {
  const actual = await readHelpRegistry(page);
  expect(actual.length, "Help did not render the complete registry").toBeGreaterThan(0);
  expect(canonicalRegistry(actual)).toEqual(canonicalRegistry(expected));
  expect(actual.every((row) => row.category.length > 0)).toBe(true);
}

test.beforeAll(async () => {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
  const fixture = await createLivePaneChromeFixture();
  desktop = await startDesktopWithFixture(fixture);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
  desktop = undefined;
});

test.describe("live-keymap Help in the exact packaged WebKit product", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("F1 shows the complete searchable live registry", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop fixture did not start");

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );
    expect((await page.content()).includes(PLACEHOLDER_MARKER)).toBe(false);
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    await page.keyboard.press("Control+P");
    const palette = page.locator('dialog[aria-label="Command palette"]');
    await expect(palette).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect
      .poll(async () => palette.locator(".shell-overlay__row").count(), {
        timeout: ASSERT_TIMEOUT_MS,
      })
      .toBeGreaterThan(0);
    // The palette leaves out commands that need arguments; Help shows them all.
    registry = await readCoreRegistry(page);
    expect(new Set(registry.map((row) => row.id)).size).toBe(registry.length);
    await page.locator(
      'dialog[aria-label="Command palette"] .palette-overlay__buttons > .shell-overlay__btn:first-child',
    ).click();

    await page.getByTestId("pane-left-rows").focus();
    await openHelpWithF1(page);
    await expect
      .poll(async () => page.locator('.help-overlay__command[data-testid^="help-command-"]').count(), {
        timeout: ASSERT_TIMEOUT_MS,
      })
      .toBe(registry.length);
    await expectRegistryParity(page, registry);

    // Unassigned commands read as ordinary text, never as a key nobody can
    // press — and the Without shortcuts filter keeps them reachable.
    await page.getByTestId("help-unassigned").check();
    await expect(page.getByTestId("help-unassigned-hint")).toBeVisible();
    const noShortcut = page.getByTestId("help-no-shortcut");
    await expect(noShortcut.first()).toHaveText("No shortcut");
    expect(await page.evaluate(
      `document.querySelectorAll('[data-testid="help-no-shortcut"]').length`,
    )).toBeGreaterThan(0);
    expect(await page.evaluate(
      `document.querySelectorAll('.help-overlay__binding-cap').length`,
    )).toBe(0);
    await page.getByTestId("help-unassigned").uncheck();

    await replaceSearch(page, "F5");
    await expect(page.getByTestId("help-command-file-copy")).toBeVisible();
    await expect(page.getByTestId("help-result-count")).toHaveText(/^[1-9][0-9]* commands?$/);

    await replaceSearch(page, "Ctrl+PgUp");
    await expect(page.getByTestId("help-command-nav-parent")).toBeVisible();
    expect(await page.allTextContents(
      '[data-testid="help-command-nav-parent"] [data-testid="help-binding-cap"]',
    )).toEqual(["Backspace", "Ctrl+PgUp"]);

    await replaceSearch(page, "Selection");
    const categoryValues = await readHelpRowContexts(page);
    expect(categoryValues.length).toBeGreaterThan(0);
    expect(categoryValues).toContain("Selection");
    expect(categoryValues.every((category) => category.length > 0)).toBe(true);

    // The fixed navigation never reorders around the selection, and the
    // category narrows without forgetting the query.
    await replaceSearch(page, "");
    await page.getByTestId("help-category-panes").click();
    await expect(page.getByTestId("help-results-title")).toHaveText("Panes");
    const navOrder = JSON.parse(
      (await page.evaluate(
        `JSON.stringify(Array.from(document.querySelectorAll('.help-overlay__category-label')).map((el) => el.textContent.trim()))`,
      )) as string,
    ) as string[];
    expect(navOrder).toEqual([
      "All commands",
      "Files",
      "Navigation",
      "Panes",
      "Selection",
      "Tabs & history",
      "Locations",
      "Interface",
    ]);
    await page.getByTestId("help-category-all").click();
    await closeHelp(page);
  });

  test("Config rebind and every routed entry point reopen the same Help", async ({
    tauriPage,
  }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop fixture did not start");
    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );

    await page.keyboard.press("Control+P");
    await page.keyboard.type("Open Settings");
    const settingsRow = page.locator(".shell-overlay__row", { hasText: "Open Settings" });
    await expect(settingsRow).toHaveClass(/shell-overlay__row--active/);
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("settings-overlay")).toBeVisible();
    await page.getByTestId("settings-section-tab-keymap").click();
    await expect(page.getByTestId("settings-section-keymap")).toBeVisible();
    await page.getByTestId("keymap-filter").fill(REBOUND_COMMAND);
    await expect(page.getByTestId(`keymap-command-${REBOUND_COMMAND}`)).toBeVisible();
    await page.getByTestId(`keymap-command-${REBOUND_COMMAND}`).click();
    await page.getByTestId("keymap-rebind").click();
    await expect(page.getByTestId("keymap-armed")).toBeVisible();
    await page.keyboard.press("F5");
    await expect(page.getByTestId("keymap-displaced")).toContainText(`Bound ${REBOUND_CHORD}`);
    await page.locator(
      'dialog[data-testid="settings-overlay"] > .shell-overlay__actions > .shell-overlay__btn',
    ).click();
    await expect(page.getByTestId("settings-overlay")).toHaveCount(0);

    await page.getByTestId("toolbar-menu").click();
    await page.getByTestId("toolbar-menu-ui-help-open").click();
    await expect(page.getByTestId("help-dialog")).toBeVisible();
    await replaceSearch(page, REBOUND_CHORD);
    await expect(page.getByTestId("help-command-panel-switch")).toBeVisible();
    await expect(page.getByTestId("help-command-file-copy")).toHaveCount(0);

    await replaceSearch(page, "Keyboard Help");
    await expect(page.getByTestId("help-command-ui-help-open")).toBeVisible();

    await page.keyboard.press("Tab");
    // The Tauri bridge emits an untrusted Tab event, so WebKit does not run
    // native focus traversal. Put focus on the same existing visible control
    // a real Tab reaches; F5 below is the user action under test.
    await page.getByTestId("help-close").focus();
    const activeElementBeforeSuppressedChord = await page.evaluate(
      `document.activeElement?.getAttribute('data-testid') ?? null`,
    );
    expect(activeElementBeforeSuppressedChord).toBe("help-close");
    const activeSideBeforeSuppressedChord = await page.getAttribute(
      '.pane[data-active="true"]',
      "data-side",
    );
    await page.keyboard.press("F5");
    await expect(page.locator(`.pane[data-active="true"][data-side="${activeSideBeforeSuppressedChord}"]`))
      .toBeVisible();
    await expect(page.getByTestId("help-dialog")).toBeVisible();
    await closeHelp(page);

    await page.keyboard.press("Control+P");
    const palette = page.locator('dialog[aria-label="Command palette"]');
    await expect(palette).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect(palette.locator(".shell-overlay__filter")).toBeFocused({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await page.keyboard.type("Keyboard Help");
    await expect(palette.locator(".shell-overlay__row--active")).toContainText(
      "Keyboard Help",
      { timeout: ASSERT_TIMEOUT_MS },
    );
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("help-dialog")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect(page.getByTestId("help-search")).toBeFocused();
    await closeHelp(page);
  });

  test("Escape and Close restore the exact originating pane list", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop fixture did not start");
    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );

    const leftRows = page.getByTestId("pane-left-rows");
    await leftRows.focus();
    await openHelpWithF1(page);
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("help-dialog")).toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect(leftRows).toBeFocused();

    const rightRows = page.getByTestId("pane-right-rows");
    await page.locator('[data-testid="pane-right-rows"] .row').first().click();
    await expect(page.locator('.pane[data-side="right"][data-active="true"]')).toBeVisible();
    await rightRows.focus();
    await openHelpWithF1(page);
    await page.getByTestId("help-close").click();
    await expect(page.getByTestId("help-dialog")).toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect(rightRows).toBeFocused();
  });
});
