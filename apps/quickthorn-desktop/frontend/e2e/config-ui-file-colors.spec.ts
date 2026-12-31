/**
 * Closed product loop for Settings -> File colours (Linux / WebKitGTK).
 *
 * Drives the real Tauri webview to search "highlight", open File colours,
 * add two rules, reorder with the keyboard/move controls, observe the live
 * preview update before saving, save explicitly, and confirm persistence via
 * `quickthorn-cli colors list --file-colors-store <store> --json`.
 *
 * Spec: openspec/changes/file-color-rules
 */
import { execFile } from "node:child_process";
import { dirname, join, resolve } from "node:path";
import { promisify } from "node:util";

import { TauriPage } from "@srsholmes/tauri-playwright";

import {
  startDesktopWithFixture,
  stopDesktop,
  type RunningDesktop,
} from "./helpers/app.ts";
import { createSmokeFixture, type SmokeFixture } from "./helpers/fixture.ts";
import { expect, test } from "./fixtures.ts";

const execFileAsync = promisify(execFile);

const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ATTACH_TIMEOUT_MS = 45_000;
const ASSERT_TIMEOUT_MS = 20_000;
const WINDOW_TIMEOUT_MS = 60_000;

let desktop: RunningDesktop | undefined;
let fixture: SmokeFixture | undefined;

test.beforeAll(async () => {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact e2e binary");

  fixture = await createSmokeFixture();
  desktop = await startDesktopWithFixture(fixture, ATTACH_TIMEOUT_MS);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  if (desktop) {
    await stopDesktop(desktop.process);
    desktop = undefined;
  }
});

test.describe("File colours settings product loop", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("search highlight, add, reorder, live preview, save, and read back with quickthorn-cli", async ({
    tauriPage,
  }) => {
    test.setTimeout(180_000);
    if (!desktop || !fixture) throw new Error("quickthorn-desktop fixture did not start");
    if (!(tauriPage instanceof TauriPage)) {
      throw new Error("this proof must run against the real Tauri/WebKit driver");
    }

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );
    expect((await page.content()).includes(PLACEHOLDER_MARKER)).toBe(false);
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    await test.step("open Settings and search 'highlight' to reach File colours", async () => {
      await page.keyboard.press("Control+P");
      const palette = page.locator('dialog[aria-label="Command palette"]');
      await expect(palette).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      await page.keyboard.type("Open Settings");
      const settingsRow = palette.locator(".shell-overlay__row", { hasText: "Open Settings" });
      await expect(settingsRow).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      await page.keyboard.press("Enter");
      await expect(page.getByTestId("settings-overlay")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });

      await page.getByTestId("settings-search-input").fill("highlight");
      const result = page.getByTestId("settings-search-result-file-colors");
      await expect(result).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      await result.click();
      await expect(page.getByTestId("settings-section-file-colors")).toBeVisible({
        timeout: ASSERT_TIMEOUT_MS,
      });
    });

    await test.step("add two rules, reorder, observe preview, and save", async () => {
      await page.getByTestId("file-colors-add").click();
      await page.locator('#file-colors-editor-form input[name="name"]').fill("Text files");
      await page.locator('#file-colors-editor-form label.fc-slot-choice:has(input[value="orange"])').click();
      await page.locator('#file-colors-editor-form input[name="extensions"]').fill("txt");
      await expect(page.getByTestId("file-colors-apply")).toBeEnabled({ timeout: ASSERT_TIMEOUT_MS });
      await page.getByTestId("file-colors-apply").click();

      await page.getByTestId("file-colors-add").click();
      await page.locator('#file-colors-editor-form input[name="name"]').fill("Priority notes");
      await page.locator('#file-colors-editor-form label.fc-slot-choice:has(input[value="purple"])').click();
      await page.locator('#file-colors-editor-form input[name="names"]').fill("*.txt");
      await expect(page.getByTestId("file-colors-apply")).toBeEnabled({ timeout: ASSERT_TIMEOUT_MS });
      await page.getByTestId("file-colors-apply").click();

      await page.getByTestId("file-colors-action-up").click();
      const firstRuleName = page.locator('[data-testid="file-colors-rule-list"] .fc-rule__name').first();
      await expect(firstRuleName).toHaveText("Priority notes", { timeout: ASSERT_TIMEOUT_MS });

      await expect(page.getByTestId("file-colors-preview")).toContainText("Priority notes", {
        timeout: ASSERT_TIMEOUT_MS,
      });

      await page.getByTestId("file-colors-save").click();
      await expect(page.getByTestId("file-colors-status")).toContainText("Rules saved", {
        timeout: ASSERT_TIMEOUT_MS,
      });
    });

    await test.step("read back the persisted store with quickthorn-cli colors list", async () => {
      const cli = join(dirname(desktop!.binary), "quickthorn-cli");
      const storePath = join(dirname(fixture!.settingsFile), "file-colors.toml");
      const { stdout } = await execFileAsync(cli, [
        "colors",
        "list",
        "--file-colors-store",
        storePath,
        "--json",
      ]);
      const parsed = JSON.parse(stdout);
      expect(parsed.rules.map((r: { name: string; color: string }) => [r.name, r.color])).toEqual([
        ["Priority notes", "purple"],
        ["Text files", "orange"],
      ]);
    });
  });
});
