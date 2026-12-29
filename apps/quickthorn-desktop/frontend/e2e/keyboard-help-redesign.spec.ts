/**
 * Closed product loop for the Keyboard Help redesign
 * (workspace-keyboard-help-redesign tasks 5.1–5.2).
 *
 * Drives the real toolbar and the real F1 dialog in the packaged WebKit
 * binary: browse, expand a row's details, hand exactly one command over to
 * Keymap, rebind it, read the stored binding back through `quickthorn-cli` (the
 * same composed keymap the shell resolves against — not the label that
 * reported it), return with filters intact, and put the fixture binding
 * back. Also proves the thing a shortcut reference must never do: opening
 * the details for Delete or Copy does not run them.
 */
import { execFile } from "node:child_process";
import { readdir } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { promisify } from "node:util";

import type { Page } from "@playwright/test";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { createSmokeFixture, type SmokeFixture } from "./helpers/fixture.ts";
import { expect, test } from "./fixtures.ts";

const execFileAsync = promisify(execFile);

const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ATTACH_TIMEOUT_MS = 45_000;
const ASSERT_TIMEOUT_MS = 20_000;
const WINDOW_TIMEOUT_MS = 60_000;

/** The exact command the handoff carries, and the chord it starts at. */
const TARGET_COMMAND = "panel.swap";
const FIXTURE_CHORD = "Ctrl+U";
/** Free in both shipped presets, so the rebind cannot displace a default. */
const NEW_CHORD = "Ctrl+Shift+F9";

let desktop: RunningDesktop | undefined;
let fixture: SmokeFixture | undefined;

test.beforeAll(async () => {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
  fixture = await createSmokeFixture();
  desktop = await startDesktopWithFixture(fixture, ATTACH_TIMEOUT_MS);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
  desktop = undefined;
});

/** Live chords for one command, straight out of the composed keymap the
 *  shell itself resolves against — the stores this window actually writes. */
async function storedChordsFor(commandId: string): Promise<string[]> {
  if (!desktop || !fixture) throw new Error("desktop fixture is not running");
  const cli = join(dirname(desktop.binary), "quickthorn-cli");
  const { stdout } = await execFileAsync(cli, [
    "keymap",
    "list",
    "--settings-store",
    join(fixture.isolation, "settings.toml"),
    "--keymap-store",
    join(fixture.isolation, "keymap.toml"),
    "--query",
    commandId,
  ]);
  const line = stdout
    .split("\n")
    .find((row) => row.includes(commandId));
  if (!line) throw new Error(`quickthorn-cli did not list ${commandId}:\n${stdout}`);
  return line
    .slice(line.indexOf(commandId) + commandId.length)
    .split(/[,\s]+/)
    .map((chord) => chord.trim())
    .filter((chord) => chord.length > 0 && chord !== "-");
}

async function paneSnapshot(page: Page): Promise<{ cursor: string | null; rows: number }> {
  return page.evaluate(`(() => {
    const rows = document.querySelectorAll('[data-testid="pane-left-rows"] .row');
    const cursor = document.querySelector('[data-testid="pane-left-rows"] .row--cursor');
    return { cursor: cursor ? cursor.getAttribute("aria-label") : null, rows: rows.length };
  })()`) as Promise<{ cursor: string | null; rows: number }>;
}

async function openHelp(page: Page): Promise<void> {
  await page.getByTestId("pane-left-rows").focus();
  await page.keyboard.press("F1");
  await expect(page.getByTestId("help-dialog")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  await expect(page.getByTestId("help-search")).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
}

test.describe("Keyboard Help reference and its Keymap handoff", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("details are read-only and never run the command they describe", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop || !fixture) throw new Error("quickthorn-desktop fixture did not start");

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );
    expect((await page.content()).includes(PLACEHOLDER_MARKER)).toBe(false);
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);
    await expect(page.getByTestId("pane-left-rows").locator(".row").first()).toBeVisible({
      timeout: 30_000,
    });

    const before = await paneSnapshot(page);
    const filesBefore = (await readdir(fixture.root)).sort();

    await openHelp(page);
    await page.getByTestId("help-search").fill("delete");
    await expect(page.getByTestId("help-command-file-trash")).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await page.getByTestId("help-details-file-trash").click();
    await expect(page.getByTestId("help-details-panel-file.trash")).toBeVisible();
    await expect(page.getByTestId("help-details-panel-file.trash")).toContainText("file.trash");

    await page.getByTestId("help-search").fill("copy");
    await expect(page.getByTestId("help-command-file-copy")).toBeVisible();
    await page.getByTestId("help-details-file-copy").click();
    await expect(page.getByTestId("help-details-panel-file.copy")).toBeVisible();

    await page.getByTestId("help-close").click();
    await expect(page.getByTestId("help-dialog")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect(page.getByTestId("pane-left-rows")).toBeFocused();

    expect((await readdir(fixture.root)).sort()).toEqual(filesBefore);
    expect(await paneSnapshot(page)).toEqual(before);
  });

  test("Customize this shortcut rebinds the exact command and returns with filters intact", async ({
    tauriPage,
  }) => {
    test.setTimeout(240_000);
    if (!desktop || !fixture) throw new Error("quickthorn-desktop fixture did not start");
    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );

    expect(await storedChordsFor(TARGET_COMMAND)).toContain(FIXTURE_CHORD);
    const paneBefore = await paneSnapshot(page);

    await openHelp(page);
    await page.getByTestId("help-search").fill("swap");
    await page.getByTestId("help-category-panes").click();
    await expect(page.getByTestId("help-command-panel-swap")).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await page.getByTestId("help-details-panel-swap").click();
    await expect(page.getByTestId("help-details-panel-panel.swap")).toContainText(TARGET_COMMAND);

    await page.getByTestId("help-customize-panel.swap").click();
    // One modal at a time: Help is gone before Settings appears.
    await expect(page.getByTestId("help-dialog")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect(page.getByTestId("settings-overlay")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect(page.getByTestId("settings-section-keymap")).toBeVisible();
    await expect(page.getByTestId("settings-back-to-help")).toBeVisible();
    await expect(page.getByTestId("keymap-command-panel.swap")).toHaveClass(
      /shell-overlay__row--active/,
    );

    await page.getByTestId("keymap-rebind").click();
    await expect(page.getByTestId("keymap-armed")).toBeVisible();
    await page.keyboard.press("Control+Shift+F9");
    await expect(page.getByTestId("keymap-displaced")).toContainText(`Bound ${NEW_CHORD}`);

    // The stored, composed keymap — not the notice that announced it.
    await expect
      .poll(async () => storedChordsFor(TARGET_COMMAND), { timeout: ASSERT_TIMEOUT_MS })
      .toContain(NEW_CHORD);

    await page.getByTestId("settings-back-to-help").click();
    await expect(page.getByTestId("settings-overlay")).toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect(page.getByTestId("help-dialog")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    // Query, category and the expanded row all survived the visit, and the
    // reopened reference queried the registry again rather than reusing it.
    await expect(page.getByTestId("help-search")).toHaveValue("swap");
    await expect(page.getByTestId("help-results-title")).toHaveText("Search results");
    await expect
      .poll(
        async () =>
          page.evaluate(
            `document.querySelector('[data-testid="help-command-panel-swap"] .help-overlay__binding-cap')?.textContent?.trim() ?? ''`,
          ),
        { timeout: ASSERT_TIMEOUT_MS },
      )
      .toBe(NEW_CHORD);

    expect(await paneSnapshot(page)).toEqual(paneBefore);

    // Reset the fixture binding through the same editor that changed it.
    await page.getByTestId("help-details-panel-swap").click();
    await page.getByTestId("help-customize-panel.swap").click();
    await expect(page.getByTestId("settings-section-keymap")).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await page.getByTestId(`keymap-reset-${NEW_CHORD}`).click();
    await expect
      .poll(async () => storedChordsFor(TARGET_COMMAND), { timeout: ASSERT_TIMEOUT_MS })
      .toContain(FIXTURE_CHORD);

    // Done ends the contextual visit and hands the workspace back.
    await page.getByTestId("settings-done").click();
    await expect(page.getByTestId("settings-overlay")).toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect(page.getByTestId("help-dialog")).toHaveCount(0);
  });

  test("capture takes a destructive command's chord instead of running it", async ({
    tauriPage,
  }) => {
    test.setTimeout(240_000);
    if (!desktop || !fixture) throw new Error("quickthorn-desktop fixture did not start");
    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );

    const filesBefore = (await readdir(fixture.root)).sort();
    const paneBefore = await paneSnapshot(page);
    expect(await storedChordsFor("file.copy")).toContain("F5");

    await openHelp(page);
    await page.getByTestId("help-search").fill("trash");
    await expect(page.getByTestId("help-command-file-trash")).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await page.getByTestId("help-details-file-trash").click();
    await page.getByTestId("help-customize-file.trash").click();
    await expect(page.getByTestId("settings-section-keymap")).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect(page.getByTestId("keymap-command-file.trash")).toHaveClass(
      /shell-overlay__row--active/,
    );

    // Armed capture takes F5 as a CHORD for the destructive command; it must
    // not run Copy (the command F5 is bound to) on the way past.
    await page.getByTestId("keymap-rebind").click();
    await expect(page.getByTestId("keymap-armed")).toBeVisible();
    await page.keyboard.press("F5");
    await expect(page.getByTestId("keymap-displaced")).toContainText("Bound F5");
    // Existing displacement reporting still names what F5 no longer reaches.
    await expect(page.getByTestId("keymap-displaced")).toContainText("file.copy");
    await expect
      .poll(async () => storedChordsFor("file.trash"), { timeout: ASSERT_TIMEOUT_MS })
      .toContain("F5");

    expect((await readdir(fixture.root)).sort()).toEqual(filesBefore);
    expect(await page.evaluate(
      `document.querySelectorAll('[data-testid="confirm-delete-prompt"], [data-testid="name-prompt"]').length`,
    )).toBe(0);

    // Existing reset restores the displaced default.
    await page.getByTestId("keymap-reset-F5").click();
    await expect
      .poll(async () => storedChordsFor("file.copy"), { timeout: ASSERT_TIMEOUT_MS })
      .toContain("F5");
    expect(await storedChordsFor("file.trash")).not.toContain("F5");

    await page.getByTestId("settings-done").click();
    await expect(page.getByTestId("settings-overlay")).toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    expect((await readdir(fixture.root)).sort()).toEqual(filesBefore);
    expect(await paneSnapshot(page)).toEqual(paneBefore);
  });

  test("the reference is usable and readable without a mouse", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop fixture did not start");
    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );

    await openHelp(page);
    const semantics = JSON.parse(
      (await page.evaluate(`JSON.stringify((() => {
        const dialog = document.querySelector('[data-testid="help-dialog"]');
        const count = document.querySelector('[data-testid="help-result-count"]');
        const current = document.querySelector('.help-overlay__category--current');
        const search = document.querySelector('[data-testid="help-search"]');
        const label = document.querySelector('label[for="help-search"]');
        return {
          labelledBy: dialog.getAttribute('aria-labelledby'),
          titleText: document.getElementById(dialog.getAttribute('aria-labelledby')).textContent.trim(),
          countRole: count.getAttribute('role'),
          countLive: count.getAttribute('aria-live'),
          currentLabel: current.textContent.trim(),
          currentFlag: current.getAttribute('aria-current'),
          searchLabel: label ? label.textContent.trim() : null,
          searchLabelled: label.getAttribute('for') === search.getAttribute('id'),
          closeLabel: document.querySelector('[data-testid="help-close"]').getAttribute('aria-label'),
        };
      })())`)) as string,
    ) as Record<string, unknown>;
    expect(semantics.titleText).toBe("Keyboard Help");
    expect(semantics.countRole).toBe("status");
    expect(semantics.countLive).toBe("polite");
    expect(semantics.currentFlag).toBe("true");
    expect(semantics.searchLabelled).toBe(true);
    expect(semantics.searchLabel).toBe("Search commands or shortcuts");
    expect(semantics.closeLabel).toBe("Close Keyboard Help");

    // Every disclosure is a real, enabled, focusable <button>, so Enter and
    // Space activate it through the platform's own default action. The
    // Tauri bridge dispatches UNTRUSTED key events, which WebKit does not
    // run defaults for, so the keystroke itself cannot be driven from here
    // — what is checkable is that nothing in this markup opts out of it.
    await page.getByTestId("help-search").fill("swap");
    await expect(page.getByTestId("help-command-panel-swap")).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await page.getByTestId("help-details-panel-swap").focus();
    const disclosure = JSON.parse(
      (await page.evaluate(`JSON.stringify((() => {
        const button = document.querySelector('[data-testid="help-details-panel-swap"]');
        return {
          focused: document.activeElement === button,
          tag: button.tagName,
          type: button.getAttribute('type'),
          disabled: button.disabled,
          tabIndex: button.tabIndex,
          expanded: button.getAttribute('aria-expanded'),
          controls: button.getAttribute('aria-controls'),
        };
      })())`)) as string,
    ) as Record<string, unknown>;
    expect(disclosure).toMatchObject({
      focused: true,
      tag: "BUTTON",
      type: "button",
      disabled: false,
      tabIndex: 0,
      expanded: "false",
      controls: "help-panel-panel.swap",
    });

    await page.keyboard.press("Escape");
    await expect(page.getByTestId("help-dialog")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect(page.getByTestId("pane-left-rows")).toBeFocused();
  });

  test("an independent Help opening resets its filters, and plain Settings has no return link", async ({
    tauriPage,
  }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop fixture did not start");
    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );

    await openHelp(page);
    await expect(page.getByTestId("help-search")).toHaveValue("");
    await expect(page.getByTestId("help-results-title")).toHaveText("All commands");
    await expect(page.getByTestId("help-category-all")).toHaveAttribute("aria-current", "true");
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("help-dialog")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });

    await page.getByTestId("toolbar-menu").click();
    await page.getByTestId("toolbar-menu-ui-settings-open").click();
    await expect(page.getByTestId("settings-overlay")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect(page.getByTestId("settings-back-to-help")).toHaveCount(0);
    await page.getByTestId("settings-done").click();
    await expect(page.getByTestId("settings-overlay")).toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });
  });

  test("menu-originated Help restores the Settings trigger", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop fixture did not start");
    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );

    await page.getByTestId("toolbar-menu").click();
    await page.getByTestId("toolbar-menu-ui-help-open").click();
    await expect(page.getByTestId("help-dialog")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await page.getByTestId("help-done").click();
    await expect(page.getByTestId("help-dialog")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect
      .poll(
        async () => page.evaluate(`document.activeElement?.getAttribute('data-testid') ?? null`),
        { timeout: ASSERT_TIMEOUT_MS },
      )
      .toBe("toolbar-menu");
  });
});
