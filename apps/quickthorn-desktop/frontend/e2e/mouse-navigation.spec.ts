/**
 * Mouse + navigation parity with Total Commander, against the real webview:
 * click places the cursor (switching panes first when the click lands in the
 * inactive pane), double-click enters a directory and lands on its first row,
 * Backspace returns to the parent with the cursor on the directory just
 * exited, and PageDown moves by a real page.
 *
 * Specs: openspec/specs/file-panel ("The mouse places the cursor"),
 * openspec/specs/workspace-session ("Navigation command set" landings).
 */
import { mkdir, writeFile } from "node:fs/promises";
import { join } from "node:path";

import { startDesktop, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { expect, test } from "./fixtures.ts";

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

test.describe("mouse navigation in the file panel", () => {
  test.use({ mode: "tauri" });

  test("click places the cursor, double-click enters, Backspace lands on the exited directory", async ({
    tauriPage,
  }) => {
    test.setTimeout(90_000);
    if (!desktop) {
      throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    }

    const page = await tauriPage.waitForWindow((w) => w.label === "main" || w.visible, {
      timeout: 30_000,
    });
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    // A directory to enter — created live, so the pane's own watch path is
    // what surfaces it as a row.
    const subdir = join(desktop.fixture.root, "subdir");
    await mkdir(subdir);
    await writeFile(join(subdir, "inner-a.txt"), "a\n", "utf8");
    await writeFile(join(subdir, "inner-b.txt"), "b\n", "utf8");

    const activeSide = await page.getAttribute('.pane[data-active="true"]', "data-side");
    expect(activeSide, "exactly one active pane at start").toMatch(/^(left|right)$/);
    const side = activeSide as string;
    const rows = page.getByTestId(`pane-${side}-rows`).locator(".row");

    // Dirs sort first, then files by name: subdir, alpha.txt, beta.txt,
    // gamma-dir-marker.txt.
    const row = (name: string) => page.getByTestId("pane-left-rows").locator(`.row[aria-label=${JSON.stringify(name)}]`).first();
    await expect(row("subdir"), "watched subdir row never landed").toBeVisible({
      timeout: 15_000,
    });

    // Single click places the cursor on the clicked row.
    await row("beta.txt").click();
    await expect(row("beta.txt"), "click must place the cursor").toHaveClass(/row--cursor/, {
      timeout: 10_000,
    });

    // PageDown from the first row must move by a page, not one row: with
    // four rows on screen it lands on the LAST row, which a one-row step
    // would not reach.
    await row("subdir").click();
    await expect(row("subdir")).toHaveClass(/row--cursor/, { timeout: 10_000 });
    await page.keyboard.press("PageDown");
    await expect(
      row("gamma-dir-marker.txt"),
      "PageDown must move by the viewport page, not one row",
    ).toHaveClass(/row--cursor/, { timeout: 10_000 });

    // Double-click enters the directory; the cursor lands on its first row,
    // which is the parent row.
    await row("subdir").dblclick();
    await expect(
      page.locator(`.pane[data-side="${side}"] [data-testid="pane-${side}-breadcrumbs"]`),
      "double-click must navigate into the directory",
    ).toContainText("subdir", { timeout: 10_000 });
    await expect(
      row(".."),
      "entering a directory must land the cursor on its first row",
    ).toHaveClass(/row--cursor/, { timeout: 10_000 });

    // Backspace returns to the parent; the cursor lands on the directory
    // just exited.
    await page.keyboard.press("Backspace");
    await expect(
      row("subdir"),
      "returning to the parent must land the cursor on the exited directory",
    ).toHaveClass(/row--cursor/, { timeout: 10_000 });
  });

  test("hover then ArrowUp keeps one core cursor and no hover paint on it", async ({
    tauriPage,
  }) => {
    test.setTimeout(90_000);
    if (!desktop) {
      throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    }

    const page = await tauriPage.waitForWindow((w) => w.label === "main" || w.visible, {
      timeout: 30_000,
    });
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    const activeSide = await page.getAttribute('.pane[data-active="true"]', "data-side");
    expect(activeSide, "exactly one active pane before hover navigation").toMatch(/^(left|right)$/);
    const side = activeSide as string;
    const rows = page.getByTestId(`pane-${side}-rows`).locator(".row");
    const row = (name: string) => page.getByTestId(`pane-${side}-rows`).locator(`.row[aria-label=${JSON.stringify(name)}]`).first();
    const [arrowTargetName, clickedName, hoveredName] = [...desktop.fixture.entryNames].sort();
    if (!arrowTargetName || !clickedName || !hoveredName) {
      throw new Error("mouse-navigation fixture needs three distinct rows");
    }

    await row(clickedName).click();
    await expect(row(clickedName), "click must place the cursor before hover").toHaveClass(
      /row--cursor/,
      { timeout: 10_000 },
    );

    // The Tauri bridge forwards the pointer path but cannot set WebKit's
    // :hover pseudo-class. Guard the loaded production CSS directly, then
    // prove keyboard navigation still moves only the core cursor. The hover
    // paint must leave the cursor row and marked rows alone.
    const hoveredRow = row(hoveredName);
    await hoveredRow.hover();
    await page.keyboard.press("ArrowUp");
    await expect(
      row(arrowTargetName),
      "ArrowUp must move the core cursor while the pointer stays over another row",
    ).toHaveClass(/row--cursor/, { timeout: 10_000 });
    await expect(
      page.getByTestId(`pane-${side}-rows`).locator(".row--cursor"),
      "only the core cursor may be marked",
    ).toHaveCount(1);

    const rowHoverSelectors = await hoveredRow.evaluate(() => {
      const selectors: string[] = [];
      const visit = (rules: CSSRuleList) => {
        for (const rule of Array.from(rules)) {
          if (rule instanceof CSSStyleRule) {
            selectors.push(
              ...rule.selectorText
                // `:not(:hover, …)` styles the rows the pointer is not on.
                .replace(/:not\([^()]*:hover[^()]*\)/g, "")
                .split(",")
                .map((selector) => selector.trim())
                .filter(
                  (selector) =>
                    selector.includes(":hover") && /(^|[^\w-])\.row(?![\w-])/.test(selector),
                ),
            );
          }
          const nested = (rule as CSSRule & { cssRules?: CSSRuleList }).cssRules;
          if (nested) visit(nested);
        }
      };
      for (const sheet of Array.from(document.styleSheets)) visit(sheet.cssRules);
      return selectors;
    });
    expect(
      rowHoverSelectors.filter(
        (selector) =>
          !selector.includes(":not(.row--selected)") || !selector.includes(":not(.row--cursor)"),
      ),
      "the loaded production CSS must not paint hover over the cursor row or a marked row",
    ).toEqual([]);
  });

  test("clicking a row in the inactive pane switches panes first", async ({ tauriPage }) => {
    test.setTimeout(90_000);
    if (!desktop) {
      throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    }

    const page = await tauriPage.waitForWindow((w) => w.label === "main" || w.visible, {
      timeout: 30_000,
    });
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    const activeSide = await page.getAttribute('.pane[data-active="true"]', "data-side");
    expect(activeSide).toMatch(/^(left|right)$/);
    const inactive = activeSide === "left" ? "right" : "left";

    const inactiveRow = page
      .getByTestId(`pane-${inactive}-rows`)
      .locator(`.row[aria-label=${JSON.stringify("alpha.txt")}]`)
      .first();
    await expect(inactiveRow).toBeVisible({ timeout: 15_000 });
    await inactiveRow.click();

    await expect(
      page.locator(`.pane[data-side="${inactive}"][data-active="true"]`),
      "clicking the inactive pane must make it active",
    ).toBeVisible({ timeout: 10_000 });
    await expect(
      inactiveRow,
      "the clicked row must hold the cursor after the switch",
    ).toHaveClass(/row--cursor/, { timeout: 10_000 });
  });
});
