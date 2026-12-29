/**
 * Ctrl+Q quick-view: toggle on → cursor move updates preview → toggle off
 * restores the inactive-pane listing.
 *
 * Spec: openspec/changes/phase-7-iii-deferred-chrome `desktop-viewer`
 * ("Quick-view follows cursor movement", "Toggle off restores the panel").
 *
 * Drives the packaged WebKitGTK webview the same way as `viewer-open-close.spec.ts`
 * / `smoke.spec.ts`: `startDesktop` / `stopDesktop`, then listener-driven
 * assertions only (no sleep-only waits). Every keystroke below is a workspace
 * chord (`Control+Q` → `view.quick_toggle`, `ArrowDown` → `cursor.down`) —
 * those work under `@srsholmes/tauri-playwright`'s synthetic KeyboardEvents.
 *
 * Quick-view is **not** a modal dialog: workspace chords stay live, and it
 * renders in the inactive pane (pane content swap). Assertions target
 * `data-testid="quick-view"` / `quick-view-path`, never a `<dialog>`.
 */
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

test.describe("desktop quick-view toggle / cursor sync / restore", () => {
  test.use({ mode: "tauri" });

  test("Ctrl+Q enables preview, cursor move updates path, toggle off restores panel", async ({
    tauriPage,
  }) => {
    test.setTimeout(120_000);

    if (!desktop) {
      throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    }

    const fixture = desktop.fixture;
    const page = await tauriPage.waitForWindow(
      (w) => w.label === "main" || w.visible,
      { timeout: 60_000 },
    );

    const html = await page.content();
    expect(
      html.includes(PLACEHOLDER_MARKER),
      `webview still shows the missing-frontend placeholder (${PLACEHOLDER_MARKER}); ` +
        `run: cd apps/quickthorn-desktop/frontend && npm ci && npm run build`,
    ).toBe(false);

    await page.waitForSelector('[data-testid="pane-left"]', 30_000);
    await expect(
      page.getByTestId("pane-left-rows").locator(".row").first(),
      "left pane has no rows — quick-view would have no file to preview",
    ).toBeVisible({ timeout: 30_000 });

    await test.step("1: put the cursor on a fixture text file", async () => {
      const activeBefore = await page.getAttribute('.pane[data-active="true"]', "data-side");
      expect(activeBefore, "expected an active pane before first Down").toMatch(
        /^(left|right)$/,
      );
      const cursorRow = page.locator(
        `[data-testid="pane-${activeBefore}-rows"] .row--cursor`,
      );
      await page.keyboard.press("ArrowDown");
      await expect(
        cursorRow,
        "no row carries the cursor after Down — view.quick_toggle would have no target",
      ).toBeVisible({ timeout: 15_000 });

      const cursorName = ((await cursorRow.getAttribute("aria-label")) ?? "").trim();
      expect(cursorName, "could not read the cursor row's name").not.toBe("");
      expect(
        fixture.entryNames,
        `cursor is on "${cursorName}", which is not a smoke-fixture text file`,
      ).toContain(cursorName);
      expect(
        cursorName.endsWith(".txt"),
        `cursor is on "${cursorName}" — quick-view text scenario needs a .txt fixture`,
      ).toBe(true);
    });

    const activeSide = await page.getAttribute('.pane[data-active="true"]', "data-side");
    expect(activeSide, "expected exactly one active pane before toggle").toMatch(
      /^(left|right)$/,
    );
    const inactiveSide = activeSide === "left" ? "right" : "left";

    const firstCursorName = (
      (await page
        .locator(`[data-testid="pane-${activeSide}-rows"] .row--cursor`)
        .getAttribute("aria-label")) ?? ""
    ).trim();

    await test.step("2: Ctrl+Q enables quick-view in the inactive pane", async () => {
      await page.keyboard.press("Control+Q");
      // Playwright/WebKit can leave Control latched after Control+Q; a following
      // ArrowDown would then be Ctrl+Down (unbound) and the cursor would not move.
      await page.keyboard.up("Control");

      const quickView = page.locator('[data-testid="quick-view"]');
      await expect(
        quickView,
        "Ctrl+Q did not render quick-view in the inactive pane (view.quick_toggle / shell)",
      ).toBeVisible({ timeout: 15_000 });

      // Inactive pane listing is swapped out — rows gone while quick-view is up.
      await expect(
        page.getByTestId(`pane-${inactiveSide}-rows`),
        `inactive pane-${inactiveSide}-rows still visible after quick-view enable`,
      ).toHaveCount(0, { timeout: 10_000 });

      await expect(
        page.locator('[data-testid="quick-view-path"]'),
        `quick-view path never named the cursor file "${firstCursorName}"`,
      ).toContainText(firstCursorName, { timeout: 15_000 });

      // Fresh Query::QuickView must land content — pane-swap alone is not enough.
      await expect(
        page.locator('[data-testid="quick-view-line-0"]'),
        "quick-view enabled but never rendered a text window (Query::QuickView)",
      ).toBeVisible({ timeout: 15_000 });
    });

    const pathAfterEnable = (
      (await page.locator('[data-testid="quick-view-path"]').textContent()) ?? ""
    ).trim();
    expect(pathAfterEnable, "quick-view-path empty after enable").not.toBe("");
    expect(pathAfterEnable).toContain(firstCursorName);

    await test.step("3: cursor move updates the quick-view preview path", async () => {
      // Chords stay live — quick-view is not in the suppress set. Prefer
      // palette → Cursor Down over ArrowDown after Control+Q (modifier latch).
      const rowCount = await page
        .locator(`[data-testid="pane-${activeSide}-rows"] .row`)
        .count();
      expect(
        rowCount,
        `active pane only has ${rowCount} row(s) — cannot prove a Down move`,
      ).toBeGreaterThan(1);

      await page.keyboard.up("Control");
      await page.keyboard.press("Control+P");
      const palette = page.locator('dialog[aria-label="Command palette"]');
      await expect(palette).toBeVisible({ timeout: 15_000 });
      // Exact-ish filter: avoid "Cursor to First" / other Cursor* commands.
      await palette.locator("input").first().fill("Cursor Down");
      const downRow = palette.locator(".shell-overlay__row", {
        hasText: "Cursor Down",
      });
      await expect(downRow).toBeVisible({ timeout: 10_000 });
      await downRow.click();
      await page.keyboard.up("Control");

      const cursorNameLoc = page.locator(
        `[data-testid="pane-${activeSide}-rows"] .row--cursor`,
      );
      // expect.poll, not `.not.toHaveText`: tauri-playwright 0.4.1 matchers
      // poll only toward the positive condition, so the negated form
      // evaluates once — before the palette pick's round trip lands — and
      // fails a sync that actually works.
      await expect
        .poll(
          async () => ((await cursorNameLoc.getAttribute("aria-label")) ?? "").trim(),
          {
            message: "cursor.down did not move off the pre-toggle row (sync / listing refresh)",
            timeout: 15_000,
          },
        )
        .not.toBe(firstCursorName);

      const secondCursorName = ((await cursorNameLoc.getAttribute("aria-label")) ?? "").trim();
      expect(secondCursorName, "cursor name empty after cursor.down").not.toBe("");
      expect(
        fixture.entryNames,
        `cursor moved to "${secondCursorName}", which is not a smoke-fixture file`,
      ).toContain(secondCursorName);

      await expect(
        page.locator('[data-testid="quick-view-path"]'),
        `quick-view path did not follow cursor to "${secondCursorName}"`,
      ).toContainText(secondCursorName, { timeout: 15_000 });

      const pathAfterMove = (
        (await page.locator('[data-testid="quick-view-path"]').textContent()) ?? ""
      ).trim();
      expect(
        pathAfterMove,
        "quick-view path unchanged after cursor move (stale / no Query::QuickView)",
      ).not.toBe(pathAfterEnable);
    });

    await test.step("4: Ctrl+Q again restores the inactive-pane listing", async () => {
      await page.keyboard.press("Control+Q");

      await expect(
        page.locator('[data-testid="quick-view"]'),
        "quick-view still visible after toggle off",
      ).toHaveCount(0, { timeout: 10_000 });

      await expect(
        page.getByTestId(`pane-${inactiveSide}-rows`),
        `pane-${inactiveSide}-rows did not return after quick-view toggle off`,
      ).toBeVisible({ timeout: 15_000 });
      await expect(
        page.getByTestId(`pane-${inactiveSide}-rows`).locator(".row").first(),
        `pane-${inactiveSide} listing empty after restore`,
      ).toBeVisible({ timeout: 15_000 });
    });
  });
});
