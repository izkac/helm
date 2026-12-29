/**
 * Evidence screenshots for the desktop-theming "Contrast verified" scenario
 * (v2-d-implement-identity task 6.1): the RUNNING shell in Night Quickthorn Mk II
 * and in the day-watch light theme, each selected through the real
 * Appearance picker (the same settings round trip a user's pick makes — not
 * an attribute poked from outside).
 *
 * Output: openspec/changes/v2-d-implement-identity/screenshots/*.png
 */
import { startDesktop, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { expect, test } from "./fixtures.ts";

const ATTACH_TIMEOUT_MS = 45_000;
const OUT_DIR = new URL(
  "../../../../openspec/changes/v2-d-implement-identity/screenshots/",
  import.meta.url,
).pathname;

let desktop: RunningDesktop | undefined;

test.beforeAll(async () => {
  desktop = await startDesktop(ATTACH_TIMEOUT_MS);
});

test.afterAll(async () => {
  if (desktop) {
    await stopDesktop(desktop.process);
    desktop = undefined;
  }
});

test.describe("identity evidence screenshots", () => {
  test.use({ mode: "tauri" });

  test("shell screenshots in night-quickthorn and light, picked through the settings UI", async ({
    tauriPage,
  }) => {
    test.setTimeout(120_000);
    if (!desktop) {
      throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    }
    const page = await tauriPage.waitForWindow(
      (w) => w.label === "main" || w.visible,
      { timeout: 30_000 },
    );
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    async function pickTheme(themeId: string) {
      await page.keyboard.press("Control+P");
      const palette = page.locator('dialog[aria-label="Command palette"]');
      await expect(palette).toBeVisible({ timeout: 15_000 });
      await page.keyboard.type("Open Settings");
      const settingsRow = palette.locator(".shell-overlay__row", { hasText: "Open Settings" });
      await expect(settingsRow).toBeVisible({ timeout: 15_000 });
      await expect(settingsRow).toHaveClass(/shell-overlay__row--active/);
      await page.keyboard.press("Enter");
      await expect(page.locator('[data-testid="settings-overlay"]')).toBeVisible({
        timeout: 15_000,
      });
      const row = page.locator(`[data-testid="appearance-theme-${themeId}"]`);
      await expect(row).toBeVisible({ timeout: 15_000 });
      await row.click();
      await expect(async () => {
        expect(await page.getAttribute("html", "data-theme")).toBe(themeId);
      }).toPass({ timeout: 15_000 });
      // Close the overlay so the screenshot shows the shell, not the dialog.
      await page.keyboard.press("Escape");
      await expect(page.locator('[data-testid="settings-overlay"]')).toBeHidden({
        timeout: 10_000,
      });
    }

    await pickTheme("night-quickthorn");
    await page.screenshot({ path: `${OUT_DIR}shell-night-quickthorn-mk2.png` });

    await pickTheme("light");
    await page.screenshot({ path: `${OUT_DIR}shell-day-watch-light.png` });
  });
});
