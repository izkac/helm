/**
 * Closed product loop for the settings redesign: search reaches a control
 * without changing it; stored Dark stays selected and disclosed; theme /
 * density / icon-size picks are read from settings.toml and `quickthorn-cli
 * settings --store`, survive a real desktop restart, and a refused write
 * leaves the prior stored value selected with the typed reason visible.
 *
 * Assertions hit the store and the DOM. The real settings file is never
 * replaced with a UI-only fake.
 *
 * Spec: openspec/changes/workspace-settings-redesign
 */
import { execFile } from "node:child_process";
import { chmod, readFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { promisify } from "node:util";

import { PluginClient, TauriPage } from "@srsholmes/tauri-playwright";
import type { Page } from "@playwright/test";

import {
  startDesktopWithFixture,
  stopDesktop,
  type RunningDesktop,
} from "./helpers/app.ts";
import { createSmokeFixture, type SmokeFixture } from "./helpers/fixture.ts";
import { QUICKTHORN_PLAYWRIGHT_SOCKET } from "./helpers/socket.ts";
import { expect, test } from "./fixtures.ts";

const execFileAsync = promisify(execFile);

const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ATTACH_TIMEOUT_MS = 45_000;
const ASSERT_TIMEOUT_MS = 20_000;
const WINDOW_TIMEOUT_MS = 60_000;
const FOOTER_SUCCESS = "Changes apply immediately; use this sample to compare readability.";

let desktop: RunningDesktop | undefined;
let fixture: SmokeFixture | undefined;
let restartedClient: PluginClient | undefined;

test.beforeAll(async () => {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact e2e binary");

  fixture = await createSmokeFixture();
  desktop = await startDesktopWithFixture(fixture, ATTACH_TIMEOUT_MS);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  restartedClient?.disconnect();
  restartedClient = undefined;
  try {
    if (desktop) await stopDesktop(desktop.process);
  } finally {
    if (fixture) await chmod(fixture.isolation, 0o700).catch(() => undefined);
    desktop = undefined;
  }
});

async function openSettings(page: Page): Promise<void> {
  await page.keyboard.press("Control+P");
  const palette = page.locator('dialog[aria-label="Command palette"]');
  await expect(palette).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  await page.keyboard.type("Open Settings");
  const settingsRow = palette.locator(".shell-overlay__row", { hasText: "Open Settings" });
  await expect(settingsRow).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  await expect(settingsRow).toHaveClass(/shell-overlay__row--active/);
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("settings-overlay")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  await expect(page.getByTestId("appearance-theme-list")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
}

function closeSettings(page: Page) {
  return page.click(
    'dialog[data-testid="settings-overlay"] > .shell-overlay__actions > .shell-overlay__btn',
  );
}

function hasStoredAppearance(
  body: string,
  theme: string,
  density: string,
  iconSize: string,
): boolean {
  const lines = body.split(/\r?\n/);
  return (
    lines.includes(`theme = "${theme}"`) &&
    lines.includes(`density = "${density}"`) &&
    lines.includes(`icon_size = "${iconSize}"`)
  );
}

async function quickthornCliSettings(store: string): Promise<string> {
  if (!desktop) throw new Error("desktop binary is not known");
  const cli = join(dirname(desktop.binary), "quickthorn-cli");
  const { stdout } = await execFileAsync(cli, ["settings", "--store", store]);
  return stdout;
}

test.describe("Appearance redesign product loop", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("search, Dark disclosure, store persistence across restart, and refusal recovery", async ({
    tauriPage,
  }) => {
    test.setTimeout(240_000);
    if (!desktop || !fixture) throw new Error("quickthorn-desktop fixture did not start");
    if (!(tauriPage instanceof TauriPage)) {
      throw new Error("this proof must run against the real Tauri/WebKit driver");
    }

    let page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );
    expect((await page.content()).includes(PLACEHOLDER_MARKER)).toBe(false);
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);
    const leftRows = page.getByTestId("pane-left-rows").locator(".row");
    await expect(leftRows.first(), "left pane has no listing rows").toBeVisible({
      timeout: 30_000,
    });

    const cursorBefore = await page.evaluate(`(() => {
      const cursor = document.querySelector('.pane[data-side="left"] .row.row--cursor');
      return cursor ? cursor.getAttribute("aria-label") : null;
    })()`) as string | null;
    const leftNamesBefore = await page.evaluate(`(() =>
      [...document.querySelectorAll('[data-testid="pane-left-rows"] .row')]
        .map((row) => row.getAttribute("aria-label"))
    )()`) as string[];
    expect(leftNamesBefore.length, "left pane listing is empty").toBeGreaterThan(0);
    const iconSizeBefore = await page.getAttribute("html", "data-icon-size");

    await test.step("stored Dark is disclosed and selected without converting it", async () => {
      await openSettings(page);
      const more = page.getByTestId("appearance-more-themes");
      await expect(more).toHaveAttribute("aria-expanded", "true");
      const darkTile = page.getByTestId("appearance-theme-dark");
      await expect(darkTile).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      await expect(darkTile).toHaveAttribute("aria-checked", "true");
      await expect(darkTile).toHaveClass(/shell-overlay__row--active/);
      expect(await page.getAttribute("html", "data-theme")).toBe("dark");
      expect(await readFile(fixture!.settingsFile, "utf8")).toContain('theme = "dark"');
    });

    await test.step("search for icon size focuses the control without changing its value", async () => {
      await page.evaluate(
        `(function(){ document.querySelector('[data-testid="settings-search-input"]').focus(); })()`,
      );
      await expect(page.getByTestId("settings-search-input")).toBeFocused({ timeout: 5_000 });
      await page.keyboard.type("icon size");
      const result = page.getByTestId("settings-search-result-appearance.icon-size");
      await expect(result).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      await expect(result).toHaveClass(/shell-overlay__row--active/);
      await page.keyboard.press("Enter");

      await expect(page.getByTestId("settings-section-appearance")).toBeVisible({
        timeout: ASSERT_TIMEOUT_MS,
      });
      const iconGroup = page.locator('[data-setting-id="appearance.icon-size"]');
      await expect(iconGroup).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      await expect(iconGroup).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
      expect(await page.getAttribute("html", "data-icon-size")).toBe(iconSizeBefore);
      await expect(page.getByTestId("appearance-icon-size-medium")).toHaveAttribute(
        "aria-checked",
        "true",
      );
      const leftNamesAfter = await page.evaluate(`(() =>
        [...document.querySelectorAll('[data-testid="pane-left-rows"] .row')]
          .map((row) => row.getAttribute("aria-label"))
      )()`) as string[];
      expect(leftNamesAfter).toEqual(leftNamesBefore);
      const cursorAfter = await page.evaluate(`(() => {
        const cursor = document.querySelector('.pane[data-side="left"] .row.row--cursor');
        return cursor ? cursor.getAttribute("aria-label") : null;
      })()`) as string | null;
      expect(cursorAfter).toBe(cursorBefore);
    });

    await test.step("theme, density and icon-size persist to the store and quickthorn-cli", async () => {
      await page.getByTestId("appearance-theme-light").click();
      await expect(async () => {
        expect(await page.getAttribute("html", "data-theme")).toBe("light");
      }).toPass({ timeout: ASSERT_TIMEOUT_MS });

      await page.getByTestId("appearance-density-compact").click();
      await expect(async () => {
        expect(await page.getAttribute("html", "data-density")).toBe("compact");
      }).toPass({ timeout: ASSERT_TIMEOUT_MS });

      await page.getByTestId("appearance-icon-size-large").click();
      await expect(async () => {
        expect(await page.getAttribute("html", "data-icon-size")).toBe("large");
      }).toPass({ timeout: ASSERT_TIMEOUT_MS });

      await expect
        .poll(
          async () =>
            hasStoredAppearance(await readFile(fixture!.settingsFile, "utf8"), "light", "compact", "large"),
          { timeout: ASSERT_TIMEOUT_MS },
        )
        .toBe(true);

      const cliOut = await quickthornCliSettings(fixture!.settingsFile);
      expect(cliOut, "quickthorn-cli settings --store must echo the committed theme").toMatch(
        /ui\.theme=light/,
      );
      expect(cliOut).toMatch(/ui\.density=compact/);
      expect(cliOut).toMatch(/ui\.icon_size=large/);
    });

    await test.step("committed values survive a real desktop restart", async () => {
      await closeSettings(page);
      await expect(page.getByTestId("settings-overlay")).toHaveCount(0, {
        timeout: ASSERT_TIMEOUT_MS,
      });

      const kept = desktop!.fixture;
      await stopDesktop(desktop!.process);
      desktop = undefined;
      desktop = await startDesktopWithFixture(kept, ATTACH_TIMEOUT_MS);

      restartedClient = new PluginClient(QUICKTHORN_PLAYWRIGHT_SOCKET);
      await restartedClient.connect();
      const restartedPage = new TauriPage(restartedClient);
      page = await restartedPage.waitForWindow(
        (window) => window.label === "main" || window.visible,
        { timeout: WINDOW_TIMEOUT_MS },
      );
      expect((await page.content()).includes(PLACEHOLDER_MARKER)).toBe(false);
      await page.waitForSelector('[data-testid="pane-left"]', 30_000);

      expect(await page.getAttribute("html", "data-theme")).toBe("light");
      expect(await page.getAttribute("html", "data-density")).toBe("compact");
      expect(await page.getAttribute("html", "data-icon-size")).toBe("large");

      await openSettings(page);
      await expect(page.getByTestId("appearance-theme-light")).toHaveAttribute("aria-checked", "true");
      await expect(page.getByTestId("appearance-density-compact")).toHaveAttribute(
        "aria-checked",
        "true",
      );
      await expect(page.getByTestId("appearance-icon-size-large")).toHaveAttribute(
        "aria-checked",
        "true",
      );
    });

    await test.step("a refused write keeps the stored pick and shows the typed reason", async () => {
      await chmod(fixture!.isolation, 0o500);
      const expectedReason =
        `settings store I/O error: \`${fixture!.settingsFile}.tmp\`: ` +
        "Permission denied (os error 13) — check the settings file path and permissions";

      await page.getByTestId("appearance-theme-night-quickthorn").click();

      const footer = page.getByTestId("settings-footer-status");
      await expect(footer).toHaveText(expectedReason, { timeout: ASSERT_TIMEOUT_MS });
      expect(await footer.textContent()).not.toBe(FOOTER_SUCCESS);
      await expect(page.locator(".shell-overlay__error")).toHaveText(expectedReason, {
        timeout: ASSERT_TIMEOUT_MS,
      });

      await expect(page.getByTestId("appearance-theme-light")).toHaveAttribute("aria-checked", "true");
      await expect(page.getByTestId("appearance-theme-night-quickthorn")).toHaveAttribute(
        "aria-checked",
        "false",
      );
      expect(await page.getAttribute("html", "data-theme")).toBe("light");
      expect(
        hasStoredAppearance(await readFile(fixture!.settingsFile, "utf8"), "light", "compact", "large"),
        "the refused write changed a stored appearance field",
      ).toBe(true);
    });
  });
});
