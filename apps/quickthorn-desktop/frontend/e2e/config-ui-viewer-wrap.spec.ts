/**
 * Real-webview proof for the two persisted viewer Wrap controls.
 *
 * The Tauri Playwright bridge dispatches untrusted keyboard events, so Space
 * cannot perform a native checkbox's browser default action. We still open
 * Settings and navigate to Tools through the production keyboard handlers,
 * then address each native checkbox by its accessible label and click it.
 * That exercises the rendered `onChange` path: removing either handler makes
 * the matching disk/readback assertion fail.
 */
import { chmod, mkdtemp, readFile, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import type { Page } from "@playwright/test";

import {
  startDesktopWithFixture,
  stopDesktop,
  type RunningDesktop,
} from "./helpers/app.ts";
import { createSmokeFixture, type SmokeFixture } from "./helpers/fixture.ts";
import { expect, test } from "./fixtures.ts";

const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ATTACH_TIMEOUT_MS = 45_000;
const ASSERT_TIMEOUT_MS = 20_000;

let desktop: RunningDesktop | undefined;
let fixture: SmokeFixture | undefined;
let settingsDirectory: string | undefined;

test.beforeAll(async () => {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact e2e binary");

  fixture = await createSmokeFixture();
  settingsDirectory = await mkdtemp(join(tmpdir(), "quickthorn-pw-viewer-wrap-"));
  const settingsFile = join(settingsDirectory, "settings.toml");
  await writeFile(
    settingsFile,
    [
      "version = 1",
      "[ui]",
      'theme = "dark"',
      "first_run_seen = true",
      "[viewer]",
      'default_mode = "auto"',
      "wrap_f3 = false",
      "wrap_quick_view = true",
      "",
    ].join("\n"),
    "utf8",
  );
  fixture = { ...fixture, settingsFile };
  desktop = await startDesktopWithFixture(fixture, ATTACH_TIMEOUT_MS);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  try {
    if (desktop) await stopDesktop(desktop.process);
  } finally {
    // The refusal step removes directory write permission. Always restore it,
    // including after a failed assertion, so the fixture remains inspectable.
    if (settingsDirectory) await chmod(settingsDirectory, 0o700);
    desktop = undefined;
  }
});

async function openToolsWithKeyboard(page: Page) {
  await page.keyboard.press("Control+P");
  const palette = page.locator('dialog[aria-label="Command palette"]');
  await expect(palette).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  await page.keyboard.type("Open Settings");
  const settingsRow = palette.locator(".shell-overlay__row", { hasText: "Open Settings" });
  await expect(settingsRow).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  await expect(settingsRow).toHaveClass(/shell-overlay__row--active/);
  await page.keyboard.press("Enter");

  const overlay = page.getByTestId("settings-overlay");
  await expect(overlay).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  // Appearance, File colours, Keymap, Tools.
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await expect(page.getByTestId("settings-section-tools")).toBeVisible({
    timeout: ASSERT_TIMEOUT_MS,
  });
}

function hasStoredWrapValues(body: string, wrapF3: boolean, wrapQuickView: boolean): boolean {
  const lines = body.split(/\r?\n/);
  return (
    lines.includes(`wrap_f3 = ${String(wrapF3)}`) &&
    lines.includes(`wrap_quick_view = ${String(wrapQuickView)}`)
  );
}

test.describe("Config UI viewer Wrap persistence", () => {
  test.use({ mode: "tauri" });

  test("both labeled controls persist distinct values, remount from readback, and roll back a real refusal", async ({
    tauriPage,
  }) => {
    test.setTimeout(180_000);
    if (!desktop || !fixture || !settingsDirectory) {
      throw new Error("viewer Wrap desktop fixture did not start");
    }

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: 60_000 },
    );
    expect((await page.content()).includes(PLACEHOLDER_MARKER)).toBe(false);
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    await test.step("open the production Config UI and reach Tools by keyboard", async () => {
      await openToolsWithKeyboard(page);
    });

    const f3Wrap = page.getByLabel("F3 Wrap");
    const quickViewWrap = page.getByLabel("Quick View Wrap");
    await expect(f3Wrap).toHaveAttribute("type", "checkbox");
    await expect(quickViewWrap).toHaveAttribute("type", "checkbox");
    await expect(f3Wrap).not.toBeChecked();
    await expect(quickViewWrap).toBeChecked();

    await test.step("operate both rendered change handlers and persist distinct typed values", async () => {
      await f3Wrap.click();
      await expect(f3Wrap).toBeChecked({ timeout: ASSERT_TIMEOUT_MS });
      await quickViewWrap.click();
      await expect(quickViewWrap).not.toBeChecked({ timeout: ASSERT_TIMEOUT_MS });

      await expect
        .poll(
          async () =>
            hasStoredWrapValues(await readFile(fixture!.settingsFile, "utf8"), true, false),
          { timeout: ASSERT_TIMEOUT_MS },
        )
        .toBe(true);
    });

    await test.step("close and reopen Tools so Query::Settings supplies stored readback", async () => {
      await page.click(
        'dialog[data-testid="settings-overlay"] > .shell-overlay__actions > .shell-overlay__btn',
      );
      await expect(page.getByTestId("settings-overlay")).toHaveCount(0, {
        timeout: ASSERT_TIMEOUT_MS,
      });
      await openToolsWithKeyboard(page);
      await expect(page.getByLabel("F3 Wrap")).toBeChecked({ timeout: ASSERT_TIMEOUT_MS });
      await expect(page.getByLabel("Quick View Wrap")).not.toBeChecked({
        timeout: ASSERT_TIMEOUT_MS,
      });
    });

    await test.step("a real store refusal rolls the rendered checkbox back and shows the exact core reason", async () => {
      await chmod(settingsDirectory!, 0o500);
      const expectedReason =
        `settings store I/O error: \`${fixture!.settingsFile}.tmp\`: ` +
        "Permission denied (os error 13) — check the settings file path and permissions";

      const renderedQuickViewWrap = page.getByLabel("Quick View Wrap");
      await renderedQuickViewWrap.click();
      await expect(page.getByTestId("tools-error")).toHaveText(expectedReason, {
        timeout: ASSERT_TIMEOUT_MS,
      });
      await expect(renderedQuickViewWrap).not.toBeChecked({ timeout: ASSERT_TIMEOUT_MS });
      expect(
        hasStoredWrapValues(await readFile(fixture!.settingsFile, "utf8"), true, false),
        "the refused write changed one of the stored Wrap values",
      ).toBe(true);
    });
  });
});
