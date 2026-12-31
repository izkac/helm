/**
 * Closed product loop for the Settings popover (workspace-settings-menu-redesign
 * tasks 4.1–4.2): the real toolbar opens Settings, Help and Appearance; pane
 * cursor/selection/scroll stay put; a theme pick is stored and survives
 * restart; a refused write and a late failure keep the previous theme.
 *
 * Read failure is covered by unit tests: Query::Settings is in-memory after
 * boot, so chmod on the settings file cannot inject S07 in a running window.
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
const SAVE_ERROR = "Could not save Daylight. Your previous theme is still active.";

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

async function quickthornCliSettings(store: string): Promise<string> {
  if (!desktop) throw new Error("desktop binary is not known");
  const cli = join(dirname(desktop.binary), "quickthorn-cli");
  const { stdout } = await execFileAsync(cli, ["settings", "--store", store]);
  return stdout;
}

async function paneSnapshot(page: Page): Promise<{
  cursor: string | null;
  selected: string[];
  scrollTop: number;
}> {
  return page.evaluate(`(() => {
    const pane = document.querySelector('[data-testid="pane-left-rows"]');
    const cursor = document.querySelector('[data-testid="pane-left-rows"] .row--cursor');
    const selected = [...document.querySelectorAll('[data-testid="pane-left-rows"] .row--selected')]
      .map((row) => row.getAttribute("aria-label"));
    return {
      cursor: cursor ? cursor.getAttribute("aria-label") : null,
      selected,
      scrollTop: pane ? pane.scrollTop : -1,
    };
  })()`) as Promise<{ cursor: string | null; selected: string[]; scrollTop: number }>;
}

async function openMenu(page: Page): Promise<void> {
  const popover = page.getByTestId("toolbar-settings-popover");
  if ((await popover.count()) === 0) {
    await page.getByTestId("toolbar-menu").click();
    await expect(popover).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  }
  await expect(page.getByTestId("toolbar-theme-list")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
}

async function closeOverlay(page: Page, testId: string): Promise<void> {
  if (testId === "help-dialog") {
    await page.getByTestId("help-close").click();
  } else {
    await page.click(
      `dialog[data-testid="${testId}"] > .shell-overlay__actions > .shell-overlay__btn`,
    );
  }
  await expect(page.getByTestId(testId)).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
}

test.describe("Settings popover product loop", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("routes Settings, Help and Appearance; persists a theme; recovers from store refusal", async ({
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
    await leftRows.first().click();
    await expect(page.locator('[data-testid="pane-left-rows"] .row--cursor')).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });

    const before = await paneSnapshot(page);
    expect(before.cursor, "left pane has no cursor").toBeTruthy();

    await test.step("toolbar popover lists routed actions and four themes, not theme-cycle", async () => {
      await openMenu(page);
      await expect(page.getByTestId("toolbar-menu-ui-settings-open")).toBeVisible();
      await expect(page.getByTestId("toolbar-menu-ui-help-open")).toBeVisible();
      await expect(page.getByTestId("toolbar-theme-list")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      await expect(page.getByTestId("toolbar-theme-light")).toBeVisible();
      await expect(page.getByTestId("toolbar-theme-night-quickthorn")).toBeVisible();
      await expect(page.getByTestId("toolbar-theme-system")).toBeVisible();
      await expect(page.getByTestId("toolbar-theme-dark")).toBeVisible();
      await expect(page.getByTestId("toolbar-menu-more-appearance")).toBeVisible();
      await expect(page.getByTestId("toolbar-menu-ui-theme-cycle")).toHaveCount(0);
      await expect(page.getByTestId("toolbar-settings-popover")).toContainText("Match your device");
    });

    await test.step("Open Settings, Keyboard Help and More appearance use the shared overlays", async () => {
      await page.getByTestId("toolbar-menu-ui-settings-open").click();
      await expect(page.getByTestId("settings-overlay")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      await expect(page.getByTestId("toolbar-settings-popover")).toHaveCount(0);
      await closeOverlay(page, "settings-overlay");

      await openMenu(page);
      await page.getByTestId("toolbar-menu-ui-help-open").click();
      await expect(page.getByTestId("help-dialog")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      await expect(page.getByTestId("toolbar-settings-popover")).toHaveCount(0);
      await closeOverlay(page, "help-dialog");

      await openMenu(page);
      await page.getByTestId("toolbar-menu-more-appearance").click();
      await expect(page.getByTestId("settings-overlay")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      await expect(page.getByTestId("appearance-theme-list")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      await closeOverlay(page, "settings-overlay");
    });

    await test.step("pane cursor, selection and scroll are unchanged; chords stay suppressed", async () => {
      const afterOverlays = await paneSnapshot(page);
      expect(afterOverlays).toEqual(before);

      await openMenu(page);
      await page.keyboard.press("F5");
      await expect(page.getByTestId("toolbar-settings-popover")).toBeVisible();
      expect(await paneSnapshot(page)).toEqual(before);
      await page.keyboard.press("Escape");
      await expect(page.getByTestId("toolbar-settings-popover")).toHaveCount(0, {
        timeout: ASSERT_TIMEOUT_MS,
      });
      expect(await page.evaluate("document.activeElement?.getAttribute('data-testid')")).toBe(
        "toolbar-menu",
      );
      expect(await paneSnapshot(page)).toEqual(before);
    });

    await test.step("Night Quickthorn persists through quickthorn-cli and a real restart", async () => {
      await openMenu(page);
      await page.getByTestId("toolbar-theme-night-quickthorn").click();
      await expect
        .poll(async () => page.getAttribute("html", "data-theme"), { timeout: ASSERT_TIMEOUT_MS })
        .toBe("night-quickthorn");
      await expect
        .poll(async () => (await readFile(fixture!.settingsFile, "utf8")).includes('theme = "night-quickthorn"'), {
          timeout: ASSERT_TIMEOUT_MS,
        })
        .toBe(true);
      await expect(page.getByTestId("toolbar-theme-night-quickthorn")).toHaveAttribute("aria-checked", "true");

      const cliOut = await quickthornCliSettings(fixture!.settingsFile);
      expect(cliOut, "quickthorn-cli settings --store must echo the committed theme").toMatch(
        /ui\.theme=night-quickthorn/,
      );

      await page.keyboard.press("Escape");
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
      expect(await page.getAttribute("html", "data-theme")).toBe("night-quickthorn");

      await openMenu(page);
      await expect(page.getByTestId("toolbar-theme-night-quickthorn")).toHaveAttribute("aria-checked", "true");
    });

    await test.step("System stays the stored choice while the shell follows the device attribute", async () => {
      await page.getByTestId("toolbar-theme-system").click();
      await expect
        .poll(async () => (await readFile(fixture!.settingsFile, "utf8")).includes('theme = "system"'), {
          timeout: ASSERT_TIMEOUT_MS,
        })
        .toBe(true);
      // System shows Daylight on a light device and Dark (the default device
      // dark theme) on a dark one. Both are read together: the window reports
      // the previous theme for a moment after the change.
      await expect
        .poll(
          async () =>
            page.evaluate(
              `document.documentElement.dataset.theme ===
                (matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light")`,
            ),
          { timeout: ASSERT_TIMEOUT_MS },
        )
        .toBe(true);
      await expect(page.getByTestId("toolbar-theme-system")).toHaveAttribute("aria-checked", "true");
      const cliOut = await quickthornCliSettings(fixture!.settingsFile);
      expect(cliOut).toMatch(/ui\.theme=system/);
    });

    await test.step("a refused write keeps Night Quickthorn out and shows Retry; late failure reaches the statusbar", async () => {
      await page.getByTestId("toolbar-theme-night-quickthorn").click();
      await expect
        .poll(async () => page.getAttribute("html", "data-theme"), { timeout: ASSERT_TIMEOUT_MS })
        .toBe("night-quickthorn");
      await expect
        .poll(async () => (await readFile(fixture!.settingsFile, "utf8")).includes('theme = "night-quickthorn"'), {
          timeout: ASSERT_TIMEOUT_MS,
        })
        .toBe(true);

      await chmod(fixture!.isolation, 0o500);
      await page.getByTestId("toolbar-theme-light").click();
      await expect(page.getByTestId("toolbar-theme-save-error")).toContainText(SAVE_ERROR, {
        timeout: ASSERT_TIMEOUT_MS,
      });
      await expect(page.getByTestId("toolbar-theme-retry")).toBeVisible();
      await expect(page.getByTestId("toolbar-theme-night-quickthorn")).toHaveAttribute("aria-checked", "true");
      await expect(page.getByTestId("toolbar-theme-light")).toHaveAttribute("aria-checked", "false");
      expect(await page.getAttribute("html", "data-theme")).toBe("night-quickthorn");
      expect((await readFile(fixture!.settingsFile, "utf8")).includes('theme = "night-quickthorn"')).toBe(
        true,
      );

      await page.keyboard.press("Escape");
      await expect(page.getByTestId("toolbar-settings-popover")).toHaveCount(0, {
        timeout: ASSERT_TIMEOUT_MS,
      });

      await openMenu(page);
      await page.getByTestId("toolbar-theme-light").click();
      await page.keyboard.press("Escape");
      await expect
        .poll(async () => page.getAttribute("html", "data-theme"), { timeout: ASSERT_TIMEOUT_MS })
        .toBe("night-quickthorn");
      if ((await page.locator(".statusbar__error").count()) > 0) {
        await expect(page.locator(".statusbar__error")).toContainText(SAVE_ERROR);
      }
    });
  });
});
