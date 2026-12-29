/**
 * F3 viewer open → mode switch → dismiss restores pane focus.
 *
 * Spec: openspec/changes/phase-7-iii-deferred-chrome `desktop-viewer`
 * ("Text file opens on F3", "Switch to hex", "Close restores focus").
 *
 * Drives the packaged WebKitGTK webview the same way as `smoke.spec.ts` /
 * `config-ui-keyboard.spec.ts`: `startDesktop` / `stopDesktop`, then
 * listener-driven assertions only (no sleep-only waits). Every keystroke
 * below is a workspace chord caught by the shell's window `keydown`
 * listener (`F3` → `view.open`, `ArrowDown` → `cursor.down`) — those
 * work under `@srsholmes/tauri-playwright`'s synthetic KeyboardEvents.
 *
 * ## Harness limits this spec works within (do not "fix" them back)
 *
 * **Esc cannot dismiss the viewer.** Native `<dialog>` Esc → cancel →
 * close is a browser default action; untrusted synthetic key events never
 * trigger it (same account as `config-ui-delete.spec.ts` /
 * `config-ui-rebind.spec.ts`). Dismissal clicks `viewer-close`, whose
 * `onClick` calls `closeShellDialog` — the same path Esc reaches, which
 * fires `onClose` → `dismissViewer` (`view.close` + `focusPaneRows`).
 *
 * **Mode switch is a button click**, not a chord: while the viewer is
 * open, workspace chords are suppressed (`viewerOpen` in
 * `shouldSuppressChords`), and re-F3 closes rather than changing mode.
 * The in-dialog `viewer-mode-hex` control dispatches `view.set_mode`.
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

test.describe("desktop viewer open / mode / close", () => {
  test.use({ mode: "tauri" });

  test("F3 opens text viewer, hex mode switch, close restores pane focus", async ({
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
      "left pane has no rows — F3 would have no file to view",
    ).toBeVisible({ timeout: 30_000 });

    await test.step("1: put the cursor on a fixture text file", async () => {
      // Fresh tab: no cursor until a chord moves it (same as
      // config-ui-delete.spec.ts). One Down lands on a listing row.
      const cursorRow = page.locator(
        '[data-testid="pane-left-rows"] .row--cursor',
      );
      await page.keyboard.press("ArrowDown");
      await expect(
        cursorRow,
        "no row carries the cursor after Down — view.open would have no target",
      ).toBeVisible({ timeout: 15_000 });

      const cursorName = ((await cursorRow.getAttribute("aria-label")) ?? "").trim();
      expect(cursorName, "could not read the cursor row's name").not.toBe("");
      expect(
        fixture.entryNames,
        `cursor is on "${cursorName}", which is not a smoke-fixture text file`,
      ).toContain(cursorName);
      expect(
        cursorName.endsWith(".txt"),
        `cursor is on "${cursorName}" — viewer text scenario needs a .txt fixture`,
      ).toBe(true);
    });

    const cursorName = (
      (await page
        .locator('[data-testid="pane-left-rows"] .row--cursor')
        .getAttribute("aria-label")) ?? ""
    ).trim();

    await test.step("2: F3 opens the viewer on that text file", async () => {
      await page.keyboard.press("F3");

      const overlay = page.locator('[data-testid="viewer-overlay"]');
      await expect(
        overlay,
        "F3 did not open the viewer overlay (view.open / shell routing)",
      ).toBeVisible({ timeout: 15_000 });

      await expect(
        page.locator('[data-testid="viewer-path"]'),
        `viewer path never named the cursor file "${cursorName}"`,
      ).toContainText(cursorName, { timeout: 15_000 });

      // Fresh Query::View must land text lines — dialog-open alone is not
      // enough. The shared FilePreview renders viewer-line-<n> rows inside
      // the virtualized viewer-scroller (first-class-file-preview).
      await expect(
        page.locator('[data-testid="viewer-line-0"]'),
        "viewer opened but never rendered a text window (Query::View / attach)",
      ).toBeVisible({ timeout: 15_000 });
      await expect(
        page.locator('[data-testid="viewer-mode"]'),
        "viewer mode meta stayed empty after text open",
      ).toHaveText(/text/i, { timeout: 15_000 });
    });

    await test.step("3: in-dialog hex mode control re-queries as hex", async () => {
      await page.click('[data-testid="viewer-mode-hex"]');

      await expect(
        page.locator('[data-testid="viewer-hex-0"]'),
        "hex mode control did not render hex rows (view.set_mode / re-attach)",
      ).toBeVisible({ timeout: 15_000 });
      await expect(
        page.locator('[data-testid="viewer-mode"]'),
        "viewer-mode meta did not switch to hex after the mode control",
      ).toHaveText(/hex/i, { timeout: 15_000 });
      await expect(
        page.locator('[data-testid="viewer-line-0"]'),
        "text rows still visible after switching to hex",
      ).toHaveCount(0, { timeout: 10_000 });
    });

    await test.step("4: Close dismisses and restores focus to the active pane rows", async () => {
      // Esc is a native dialog cancel and cannot be synthesised (see header);
      // Close is the same dismissViewer path (view.close + focusPaneRows).
      await page.click('[data-testid="viewer-close"]');

      await expect(
        page.locator('[data-testid="viewer-overlay"]'),
        "viewer overlay did not close after Close",
      ).toHaveCount(0, { timeout: 10_000 });

      const activeSide = await page.getAttribute('.pane[data-active="true"]', "data-side");
      expect(activeSide, "expected exactly one active pane after viewer close").toMatch(
        /^(left|right)$/,
      );
      const paneRows = page.getByTestId(`pane-${activeSide}-rows`);
      await expect(
        paneRows,
        `focus did not return to pane-${activeSide}-rows after viewer dismiss ` +
          `(dismissViewer → focusPaneRows)`,
      ).toBeFocused({ timeout: 10_000 });

      const activeTestId = await page.evaluate(
        `document.activeElement && document.activeElement.getAttribute("data-testid")`,
      );
      expect(
        activeTestId,
        `document.activeElement testid is "${activeTestId}", expected pane-${activeSide}-rows`,
      ).toBe(`pane-${activeSide}-rows`);
    });
  });
});
