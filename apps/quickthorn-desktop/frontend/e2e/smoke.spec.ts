/**
 * Thin Playwright smoke: real webview, dual panes with rows, one Tab chord.
 *
 * Spec: openspec/specs/desktop-playwright
 */
import { expectedMinRows } from "./helpers/fixture.ts";
import { startDesktop, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { expect, test } from "./fixtures.ts";

const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ATTACH_TIMEOUT_MS = 45_000;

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

test.describe("desktop Playwright smoke", () => {
  test.use({ mode: "tauri" });

  test("dual panes list fixture rows and Tab flips active pane", async ({ tauriPage }) => {
    test.setTimeout(90_000);

    if (!desktop) {
      throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    }

    const minRows = expectedMinRows(desktop.fixture);

    // Socket can appear before the webview window is registered with the plugin.
    const page = await tauriPage.waitForWindow(
      (w) => w.label === "main" || w.visible,
      { timeout: 30_000 },
    );

    // Fail closed on the cargo-built placeholder page (task 3.3) *before*
    // waiting for pane hooks — the placeholder has no pane-left, so a
    // waitForSelector timeout would hide this clear message.
    const html = await page.content();
    expect(
      html.includes(PLACEHOLDER_MARKER),
      `webview still shows the missing-frontend placeholder (${PLACEHOLDER_MARKER}); ` +
        `run: cd apps/quickthorn-desktop/frontend && npm ci && npm run build`,
    ).toBe(false);

    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    const leftPane = page.getByTestId("pane-left");
    const rightPane = page.getByTestId("pane-right");
    await expect(leftPane, "left pane hook missing").toBeVisible({ timeout: 30_000 });
    await expect(rightPane, "right pane hook missing").toBeVisible({ timeout: 30_000 });

    const leftRows = page.getByTestId("pane-left-rows").locator(".row");
    const rightRows = page.getByTestId("pane-right-rows").locator(".row");

    await expect(
      leftRows.first(),
      "left pane has no rows — empty listing or failed ListWindow",
    ).toBeVisible({ timeout: 30_000 });
    await expect(
      rightRows.first(),
      "right pane has no rows — empty listing or failed ListWindow",
    ).toBeVisible({ timeout: 30_000 });

    const leftCount = await leftRows.count();
    const rightCount = await rightRows.count();
    expect(
      leftCount,
      `left pane row count ${leftCount} < fixture entries ${minRows}`,
    ).toBeGreaterThanOrEqual(minRows);
    expect(
      rightCount,
      `right pane row count ${rightCount} < fixture entries ${minRows}`,
    ).toBeGreaterThanOrEqual(minRows);

    // One chord: Tab → panel.switch. Capture active side before/after.
    const activeBefore = await page.getAttribute('.pane[data-active="true"]', "data-side");
    expect(activeBefore, "expected exactly one active pane before Tab").toMatch(
      /^(left|right)$/,
    );

    await page.keyboard.press("Tab");

    const flippedSide = activeBefore === "left" ? "right" : "left";
    await expect(
      page.locator(`.pane[data-side="${flippedSide}"][data-active="true"]`),
      `Tab should flip active pane away from ${activeBefore}`,
    ).toBeVisible({ timeout: 10_000 });

    const activeAfter = await page.getAttribute('.pane[data-active="true"]', "data-side");
    expect(activeAfter).not.toBe(activeBefore);
  });
});
