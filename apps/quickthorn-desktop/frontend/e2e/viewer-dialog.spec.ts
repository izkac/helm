/**
 * Redesigned F3 viewer dialog acceptance (viewer-dialog-redesign, task 3.1).
 *
 * Spec: `openspec/changes/viewer-dialog-redesign/specs/desktop-viewer/spec.md`
 * — "Maximize fills the window and persists", "Restore returns to the large
 * default", "Search and go-to-line are discoverable", plus the large-default
 * open size the same requirement text describes. Drives the packaged
 * WebKitGTK webview through real controls (the maximize button, the header's
 * `Alt+Enter` shortcut, and the toolbar's search button) and reads real
 * layout/DOM state — no stub can pass these assertions since every check
 * reads `getBoundingClientRect` against the real window and the real
 * `viewer.maximized_f3` settings round trip through core.
 *
 * ## Harness limits this spec works within (do not "fix" them back)
 *
 * **Every "close" below clicks `viewer-close`, not Esc** — same account as
 * `viewer-open-close.spec.ts`'s header comment: native `<dialog>` Esc →
 * cancel → close is a browser default action, and `viewer-close`'s
 * `onClick` reaches the identical `closeShellDialog` path.
 *
 * **Esc inside the search bar cannot be used to prove "closes the bar,
 * not the dialog" either — measured, not assumed.** Unlike
 * `viewer-open-close.spec.ts`'s plain-Esc-on-the-scroller case, an Escape
 * fired while the search `<input>` is focused reaches the native
 * `<dialog>` cancel-and-close *as well as* the input's own `onKeyDown`
 * (confirmed with `dialog.open` reading `false` right after either
 * `page.keyboard.press("Escape")` or the locator's own `.press("Escape")`,
 * even though the input's handler calls `preventDefault()` first — this
 * WebKitGTK build does not gate the dialog's native Escape default on a
 * descendant's `keydown.preventDefault()`). So step 5 below exercises the
 * search bar's dedicated **Close button** (`aria-label="Close search"`, a
 * plain app `onClick`) instead of Esc to prove the same `closeBar` →
 * `onBarClosed` → scroller-focus path without also tripping the dialog's
 * own cancel.
 *
 * **Alt+Enter and the maximize button are both plain `onClick`/`onKeyDown`
 * JS handlers** on app-owned elements (not native dialog defaults), so both
 * are reliably drivable through this shim.
 *
 * **Native `<dialog>` has user-agent max-size rules.** The viewer CSS clears
 * both caps before applying its own default and maximized dimensions, so the
 * edge-to-edge checks below compare directly with the real viewport.
 */
import { join } from "node:path";
import { writeFile } from "node:fs/promises";

import type { Page } from "@playwright/test";

import { startDesktop, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { expect, test } from "./fixtures.ts";

const ASSERT_TIMEOUT_MS = 20_000;
const WINDOW_TIMEOUT_MS = 60_000;
const TARGET_NAME = "viewer-dialog-target.txt";
const NEEDLE = "VIEWER_DIALOG_NEEDLE";
const GOTO_MARKER = "VIEWER_DIALOG_GOTO_TARGET";

const targetLines = Array.from({ length: 40 }, (_, index) => {
  if (index === 12) return `${NEEDLE} at line ${index + 1}`;
  if (index === 30) return `${GOTO_MARKER} at line ${index + 1}`;
  return `viewer dialog line ${index + 1}`;
});
// Ctrl+G / go-to-line is one-based.
const gotoLineNumber = targetLines.findIndex((line) => line.includes(GOTO_MARKER)) + 1;

let desktop: RunningDesktop | undefined;

test.beforeAll(async () => {
  desktop = await startDesktop(45_000);
  await writeFile(
    join(desktop.fixture.root, TARGET_NAME),
    `${targetLines.join("\n")}\n`,
    "utf8",
  );
  desktop.fixture.entryNames.push(TARGET_NAME);
});

test.afterAll(async () => {
  if (desktop) {
    await stopDesktop(desktop.process);
    desktop = undefined;
  }
});

interface OverlayMetrics {
  present: boolean;
  left: number;
  top: number;
  right: number;
  bottom: number;
  width: number;
  height: number;
  innerWidth: number;
  innerHeight: number;
  widthRatio: number;
  heightRatio: number;
  maximizedClass: boolean;
}

async function overlayMetrics(page: Page): Promise<OverlayMetrics> {
  return JSON.parse(
    await page.evaluate(`(() => {
      const el = document.querySelector('[data-testid="viewer-overlay"]');
      if (!el) {
        return JSON.stringify({
          present: false, left: 0, top: 0, right: 0, bottom: 0, width: 0,
          height: 0, innerWidth: window.innerWidth, innerHeight: window.innerHeight,
          widthRatio: 0, heightRatio: 0, maximizedClass: false,
        });
      }
      const rect = el.getBoundingClientRect();
      return JSON.stringify({
        present: true,
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
        width: rect.width,
        height: rect.height,
        innerWidth: window.innerWidth,
        innerHeight: window.innerHeight,
        widthRatio: rect.width / window.innerWidth,
        heightRatio: rect.height / window.innerHeight,
        maximizedClass: el.classList.contains("viewer-overlay--maximized"),
      });
    })()`),
  ) as OverlayMetrics;
}

async function overlayClassAttr(page: Page): Promise<string> {
  return (
    JSON.parse(
      await page.evaluate(
        `JSON.stringify(document.querySelector('[data-testid="viewer-overlay"]')?.getAttribute("class") ?? "")`,
      ),
    ) as string
  );
}

test.describe("desktop viewer dialog: large default, maximize/restore, search discoverability", () => {
  test.use({ mode: "tauri" });

  test("F3 opens large, maximize fills and persists, restore returns and persists, search is discoverable, status bar shows real meta", async ({
    tauriPage,
  }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");

    const page = await tauriPage.waitForWindow((w) => w.label === "main" || w.visible, {
      timeout: WINDOW_TIMEOUT_MS,
    });
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);
    await expect(
      page.getByTestId("pane-left-rows").locator(".row").first(),
      "left pane has no rows — F3 would have no file to view",
    ).toBeVisible({ timeout: 30_000 });

    async function openTargetWithF3(): Promise<void> {
      await page
        .locator(`[data-testid="pane-left-rows"] .row[aria-label=${JSON.stringify(TARGET_NAME)}]`)
        .click();
      await page.keyboard.press("F3");
      await expect(page.getByTestId("viewer-overlay")).toBeVisible({
        timeout: ASSERT_TIMEOUT_MS,
      });
      await expect(page.getByTestId("viewer-line-0")).toBeVisible({
        timeout: ASSERT_TIMEOUT_MS,
      });
    }

    async function closeViewer(): Promise<void> {
      await page.getByTestId("viewer-close").click();
      await expect(page.getByTestId("viewer-overlay")).toHaveCount(0, {
        timeout: ASSERT_TIMEOUT_MS,
      });
    }

    await test.step("1: F3 on a text fixture opens the dialog at >= 90% of the window in both dimensions", async () => {
      await openTargetWithF3();
      const metrics = await overlayMetrics(page);
      expect(metrics.present, "viewer-overlay never rendered").toBe(true);
      expect(
        metrics.widthRatio,
        `dialog width ratio ${metrics.widthRatio} (${metrics.width}px of ${metrics.innerWidth}px)`,
      ).toBeGreaterThanOrEqual(0.9);
      expect(
        metrics.heightRatio,
        `dialog height ratio ${metrics.heightRatio} (${metrics.height}px of ${metrics.innerHeight}px)`,
      ).toBeGreaterThanOrEqual(0.9);
      expect(metrics.maximizedClass, "large default must not carry the maximized class").toBe(
        false,
      );
    });

    await test.step("2: clicking viewer-maximize-toggle fills the window edge to edge", async () => {
      await page.getByTestId("viewer-maximize-toggle").click();
      await expect(page.getByTestId("viewer-overlay")).toHaveClass(
        /viewer-overlay--maximized/,
        { timeout: ASSERT_TIMEOUT_MS },
      );
      const metrics = await overlayMetrics(page);
      expect(Math.abs(metrics.left), `left ${metrics.left}`).toBeLessThanOrEqual(1);
      expect(Math.abs(metrics.top), `top ${metrics.top}`).toBeLessThanOrEqual(1);
      expect(
        Math.abs(metrics.width - metrics.innerWidth),
        `maximized width ${metrics.width} vs viewport ${metrics.innerWidth}`,
      ).toBeLessThanOrEqual(1);
      expect(
        Math.abs(metrics.height - metrics.innerHeight),
        `maximized height ${metrics.height} vs viewport ${metrics.innerHeight}`,
      ).toBeLessThanOrEqual(1);
    });

    await test.step("3: close and reopen with F3 → opens ALREADY maximized (persisted through core settings)", async () => {
      await closeViewer();
      await openTargetWithF3();
      // Assert the persisted state before any toggle in this step.
      await expect(page.getByTestId("viewer-overlay")).toHaveClass(
        /viewer-overlay--maximized/,
        { timeout: ASSERT_TIMEOUT_MS },
      );
      const metrics = await overlayMetrics(page);
      expect(metrics.maximizedClass, "reopened dialog lost the maximized class").toBe(true);
      expect(
        Math.abs(metrics.width - metrics.innerWidth),
        `reopened maximized width ${metrics.width} vs viewport ${metrics.innerWidth}`,
      ).toBeLessThanOrEqual(1);
      expect(
        Math.abs(metrics.height - metrics.innerHeight),
        `reopened maximized height ${metrics.height} vs viewport ${metrics.innerHeight}`,
      ).toBeLessThanOrEqual(1);
    });

    await test.step("4: Alt+Enter restores to the large default; close and reopen → opens restored (persisted again)", async () => {
      await page.keyboard.press("Alt+Enter");
      await page.keyboard.up("Alt");
      await expect
        .poll(async () => overlayClassAttr(page), {
          message: "Alt+Enter did not clear the maximized class",
          timeout: ASSERT_TIMEOUT_MS,
        })
        .not.toMatch(/viewer-overlay--maximized/);

      const restoredMetrics = await overlayMetrics(page);
      expect(restoredMetrics.maximizedClass).toBe(false);
      expect(
        restoredMetrics.widthRatio,
        `restored width ratio ${restoredMetrics.widthRatio}`,
      ).toBeGreaterThanOrEqual(0.9);
      expect(restoredMetrics.widthRatio, "restored dialog must not still be full width").toBeLessThan(
        1,
      );
      expect(
        restoredMetrics.heightRatio,
        `restored height ratio ${restoredMetrics.heightRatio}`,
      ).toBeGreaterThanOrEqual(0.9);
      expect(
        restoredMetrics.heightRatio,
        "restored dialog must not still be full height",
      ).toBeLessThan(1);

      await closeViewer();
      await openTargetWithF3();
      await expect
        .poll(async () => overlayClassAttr(page), {
          message: "reopened dialog did not stay restored",
          timeout: ASSERT_TIMEOUT_MS,
        })
        .not.toMatch(/viewer-overlay--maximized/);
      const reopenedMetrics = await overlayMetrics(page);
      expect(reopenedMetrics.maximizedClass).toBe(false);
      expect(reopenedMetrics.widthRatio).toBeGreaterThanOrEqual(0.9);
      expect(reopenedMetrics.widthRatio).toBeLessThan(1);
    });

    await test.step("5: viewer-search-open opens the same search bar as Ctrl+F, finds a fixture-specific hit, and closing it returns focus to the scroller", async () => {
      await page.getByTestId("viewer-search-open").click();
      const searchInput = page.getByTestId("viewer-search-input");
      await expect(searchInput, "search button did not open the search bar").toBeFocused({
        timeout: ASSERT_TIMEOUT_MS,
      });

      await searchInput.fill(NEEDLE);
      await searchInput.press("Enter");
      const needleLineIndex = targetLines.findIndex((line) => line.includes(NEEDLE));
      const match = page
        .getByTestId(`viewer-line-${needleLineIndex}`)
        .locator("mark.file-preview__match--active");
      await expect(match, "search did not land on the fixture-specific needle").toHaveText(
        NEEDLE,
        { timeout: ASSERT_TIMEOUT_MS },
      );

      // Same `closeBar` → `onBarClosed` path Esc would reach (see this
      // spec's header for why Esc itself cannot be used here), driven
      // through the search bar's own Close button instead — a real
      // app-owned `onClick`, reliably drivable through this shim.
      await page
        .locator('[data-testid="viewer-preview"] button[aria-label="Close search"]')
        .click();
      await expect(searchInput, "Close did not close the search bar").toHaveCount(0, {
        timeout: ASSERT_TIMEOUT_MS,
      });
      await expect(
        page.getByTestId("viewer-overlay"),
        "closing the search bar must not close the whole dialog",
      ).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      await expect(
        page.getByTestId("viewer-scroller"),
        "closing the search bar did not return focus to the scroller",
      ).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
    });

    await test.step("6: viewer-goto-open opens the same go-to-line bar as Ctrl+G, lands on fixture-specific content, and closes via its own Close button", async () => {
      await page.getByTestId("viewer-goto-open").click();
      const gotoInput = page.getByTestId("viewer-goto-input");
      await expect(gotoInput, "goto button did not open the go-to-line bar").toBeFocused({
        timeout: ASSERT_TIMEOUT_MS,
      });

      await gotoInput.fill(String(gotoLineNumber));
      await gotoInput.press("Enter");
      await expect(
        page.getByTestId(`viewer-line-${gotoLineNumber - 1}`),
        "go-to-line did not land on the fixture-specific target line",
      ).toContainText(GOTO_MARKER, { timeout: ASSERT_TIMEOUT_MS });

      // Same `closeBar` → `onBarClosed` path the search step's Close
      // button reaches — the go-to-line bar's own dedicated Close button
      // (a real app-owned `onClick`, reliably drivable through this shim;
      // see this spec's header for why Esc cannot be used here either).
      await page
        .locator('[data-testid="viewer-preview"] button[aria-label="Close go to line"]')
        .click();
      await expect(gotoInput, "Close did not close the go-to-line bar").toHaveCount(0, {
        timeout: ASSERT_TIMEOUT_MS,
      });
      await expect(
        page.getByTestId("viewer-overlay"),
        "closing the go-to-line bar must not close the whole dialog",
      ).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      await expect(
        page.getByTestId("viewer-scroller"),
        "closing the go-to-line bar did not return focus to the scroller",
      ).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
    });

    await test.step("7: the status bar shows the file's full path, resolved mode, and fixture-specific stats", async () => {
      const metaText = (await page.getByTestId("viewer-meta").textContent()) ?? "";
      expect(metaText, "viewer-meta missing the fixture's full path").toContain(
        join(desktop!.fixture.root, TARGET_NAME),
      );
      await expect(page.getByTestId("viewer-mode")).toHaveText(/text/i, {
        timeout: ASSERT_TIMEOUT_MS,
      });
      expect(
        /utf/i.test(metaText) || /\d+(\.\d+)?\s*(B|KB|MB)/.test(metaText),
        `viewer-meta had no encoding or size marker: ${JSON.stringify(metaText)}`,
      ).toBe(true);

      await closeViewer();
    });
  });
});
