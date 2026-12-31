import { basename, resolve } from "node:path";

import { PluginClient, TauriPage } from "@srsholmes/tauri-playwright";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { createLivePaneChromeFixture, type LivePaneChromeFixture } from "./helpers/fixture.ts";
import { expect, test } from "./fixtures.ts";
import { QUICKTHORN_PLAYWRIGHT_SOCKET } from "./helpers/socket.ts";

const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ASSERT_TIMEOUT_MS = 20_000;
const WINDOW_TIMEOUT_MS = 60_000;

let desktop: RunningDesktop | undefined;
let fixture: LivePaneChromeFixture | undefined;
let restartedClient: PluginClient | undefined;

test.beforeAll(async () => {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");

  fixture = await createLivePaneChromeFixture();
  desktop = await startDesktopWithFixture(fixture);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  restartedClient?.disconnect();
  restartedClient = undefined;
  if (desktop) await stopDesktop(desktop.process);
  desktop = undefined;
});

test.describe("persistent hotlist in the real WebKit product", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("adds a folder, restores it after a native restart, and navigates through it", async ({
    tauriPage,
  }) => {
    test.setTimeout(180_000);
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

    const initialSide = await page.getAttribute('.pane[data-active="true"]', "data-side");
    expect(initialSide).toMatch(/^(left|right)$/);
    const side = initialSide as "left" | "right";
    let pane = page.getByTestId(`pane-${side}`);
    let currentCrumb = pane
      .getByTestId(`pane-${side}-breadcrumbs`)
      .locator('button[aria-current="location"]');

    await expect(currentCrumb).toHaveAttribute("data-target", fixture.root, {
      timeout: ASSERT_TIMEOUT_MS,
    });

    await page.keyboard.press("Control+d");
    let hotlist = page.getByTestId("favorites-picker");
    await expect(hotlist).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    const addCurrent = hotlist.locator(".favorites-picker__actions > button.shell-overlay__btn:not([aria-expanded])");
    await expect(addCurrent).toHaveText("Add current folder");
    await expect(addCurrent).toBeEnabled({ timeout: ASSERT_TIMEOUT_MS });
    await addCurrent.click();

    const expectedName = basename(fixture.root);
    let savedEntry = hotlist.locator('[role="option"]');
    await expect(savedEntry).toHaveCount(1, { timeout: ASSERT_TIMEOUT_MS });
    await expect(savedEntry.locator(".favorites-picker__line-name")).toHaveText(expectedName);
    await expect(savedEntry.locator(".favorites-picker__line-path")).toHaveText(fixture.root);
    await page.keyboard.press("Escape");
    await expect(hotlist).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });

    // Leave the saved folder before shutdown. This makes both the persisted
    // hotlist entry and the later hotlist.go navigation observable; session
    // restore alone cannot make the test green.
    await pane
      .getByTestId(`pane-${side}-rows`)
      .locator('.row[aria-label="nested-place"]')
      .dblclick();
    await expect(currentCrumb).toHaveAttribute("data-target", fixture.nestedDir, {
      timeout: ASSERT_TIMEOUT_MS,
    });

    const keptFixture = desktop.fixture;
    await stopDesktop(desktop.process);
    desktop = undefined;
    desktop = await startDesktopWithFixture(keptFixture);

    // A native restart ends the old plugin socket. Reconnect the WebKit
    // driver to the new process; reusing `tauriPage` would keep the dead
    // socket even though the new server is ready.
    restartedClient = new PluginClient(QUICKTHORN_PLAYWRIGHT_SOCKET);
    await restartedClient.connect();
    const restartedTauriPage = new TauriPage(restartedClient);
    page = await restartedTauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );
    expect((await page.content()).includes(PLACEHOLDER_MARKER)).toBe(false);
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    const restoredSide = await page.getAttribute('.pane[data-active="true"]', "data-side");
    expect(restoredSide).toBe(side);
    pane = page.getByTestId(`pane-${side}`);
    currentCrumb = pane
      .getByTestId(`pane-${side}-breadcrumbs`)
      .locator('button[aria-current="location"]');

    // Some platforms restore the last session path here; this WebKit host
    // starts from the launch root after SIGTERM. In either case, put the pane
    // somewhere different before opening the hotlist so selecting the saved
    // root has a visible navigation effect.
    if ((await currentCrumb.getAttribute("data-target")) !== fixture.nestedDir) {
      await expect(currentCrumb).toHaveAttribute("data-target", fixture.root, {
        timeout: ASSERT_TIMEOUT_MS,
      });
      await pane
        .getByTestId(`pane-${side}-rows`)
        .locator('.row[aria-label="nested-place"]')
        .dblclick();
    }
    await expect(currentCrumb).toHaveAttribute("data-target", fixture.nestedDir, {
      timeout: ASSERT_TIMEOUT_MS,
    });

    await page.keyboard.press("Control+d");
    hotlist = page.getByTestId("favorites-picker");
    await expect(hotlist).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    savedEntry = hotlist.locator('[role="option"]');
    await expect(savedEntry).toHaveCount(1, { timeout: ASSERT_TIMEOUT_MS });
    await expect(savedEntry.locator(".favorites-picker__line-name")).toHaveText(expectedName);
    await expect(savedEntry.locator(".favorites-picker__line-path")).toHaveText(fixture.root);

    await savedEntry.click();
    await expect(hotlist).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect(currentCrumb).toHaveAttribute("data-target", fixture.root, {
      timeout: ASSERT_TIMEOUT_MS,
    });
  });
});
