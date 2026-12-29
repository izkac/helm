import { readFile } from "node:fs/promises";
import { resolve } from "node:path";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { createLivePaneChromeFixture, type LivePaneChromeFixture } from "./helpers/fixture.ts";
import { expect, test } from "./fixtures.ts";

const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ASSERT_TIMEOUT_MS = 20_000;
const WINDOW_TIMEOUT_MS = 60_000;

let desktop: RunningDesktop | undefined;
let fixture: LivePaneChromeFixture | undefined;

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

test.describe("function-key bar in the real WebKit product", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("renders live key-caps and dispatches commands through the shell", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop || !fixture) throw new Error("quickthorn-desktop fixture did not start");

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );
    expect((await page.content()).includes(PLACEHOLDER_MARKER)).toBe(false);
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    const bar = page.getByTestId("function-key-bar");
    await expect(bar).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });

    // Caps come from the live keymap (Query::Commands), not hardcoded strings.
    await expect(bar.locator('[data-testid="fnbar-view-open"] .fnbar__cap')).toHaveText("F3");
    await expect(bar.locator('[data-testid="fnbar-file-copy"] .fnbar__cap')).toHaveText("F5");
    // `file.trash` is bound to BOTH F8 and Delete in the default keymap; the
    // bar paints the function key (rosterKeyCap, UX-20) — "F8 Delete", as in TC.
    // This slot used to assert `fnbar-find-start`/Alt+F7 — Find left the
    // eight-action roster for the toolbar, asserted reachable below.
    await expect(bar.locator('[data-testid="fnbar-file-trash"] .fnbar__cap')).toHaveText("F8");
    await expect(bar.locator('[data-testid="fnbar-palette-open"] .fnbar__cap')).toHaveText("Ctrl+P");

    // Find is still one click away, now from the toolbar rather than the bar.
    await expect(page.getByTestId("toolbar-find-start")).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });

    // Clicking a file-command button fires the mapped core command. Put the
    // cursor on a real file first (view.open resolves against the cursor), then
    // F3 must open the viewer — the observed core effect, not a style change.
    // Match the full accessible filename; visible columns split its suffix.
    await page
      .locator(`[data-testid="pane-left-rows"] .row[aria-label=${JSON.stringify("amber-small.txt")}]`)
      .click();
    await bar.getByTestId("fnbar-view-open").click();
    await expect(page.locator('[data-testid="viewer-overlay"]')).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await page.keyboard.press("Escape");
    await expect(page.locator('[data-testid="viewer-overlay"]')).toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });

    // The relocated toolbar menu opens the same routed Settings overlay the
    // palette would. It hangs off the toolbar, not `bar`, so it is scoped to
    // the page.
    await page.getByTestId("toolbar-menu").click();
    await page.getByTestId("toolbar-menu-ui-settings-open").click();
    await expect(page.locator('[data-testid="settings-overlay"]')).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await page.click(
      'dialog[data-testid="settings-overlay"] > .shell-overlay__actions > .shell-overlay__btn',
    );
    await expect(page.locator('[data-testid="settings-overlay"]')).toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });
  });

  test("hiding the bar persists and restarts the desktop", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop || !fixture) throw new Error("the serial setup did not complete");

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);
    await expect(page.getByTestId("function-key-bar")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });

    // Hide it from the Settings › General toggle, the sanctioned home (D12).
    // Reached from the toolbar's Settings control, which outlives the bar.
    await page.getByTestId("toolbar-menu").click();
    await page.getByTestId("toolbar-menu-ui-settings-open").click();
    await expect(page.locator('[data-testid="settings-overlay"]')).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await page.getByTestId("settings-section-tab-general").click();
    await page.getByTestId("general-fn-bar-hidden").check();
    await page.click(
      'dialog[data-testid="settings-overlay"] > .shell-overlay__actions > .shell-overlay__btn',
    );

    // The bar disappears live once Settings closes, and the flag is persisted.
    await expect(page.getByTestId("function-key-bar")).toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect
      .poll(
        async () =>
          (await readFile(fixture!.settingsFile, "utf8")).split(/\r?\n/).includes(
            "fn_bar_hidden = true",
          ),
        { timeout: ASSERT_TIMEOUT_MS },
      )
      .toBe(true);

    // Restart with the same isolated store — at the END of this test, not
    // mid-test: this test's tauriPage client is bound to the old socket and
    // cannot reconnect (the shim has no reconnect), while the NEXT test's
    // fixture opens a fresh connection to the restarted app. Same shape as
    // mouse-pane-interactions' splitter-restart pair.
    const keptFixture = desktop.fixture;
    await stopDesktop(desktop.process);
    desktop = undefined;
    desktop = await startDesktopWithFixture(keptFixture);
  });

  test("the bar stays hidden from frame one after the restart", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("the serial restart did not complete");

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );
    expect((await page.content()).includes(PLACEHOLDER_MARKER)).toBe(false);
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);
    await expect(page.getByTestId("function-key-bar")).toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });
  });
});
