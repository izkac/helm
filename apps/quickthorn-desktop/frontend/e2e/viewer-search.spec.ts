/**
 * Viewer search/navigation product proof through the packaged Tauri/WebKit UI.
 * Every action drives rendered controls or trusted shell keyboard handlers;
 * assertions read rendered core results and the isolated production store.
 */
import { join, resolve } from "node:path";
import { readFile, rm, writeFile } from "node:fs/promises";

import {
  startDesktopWithFixture,
  stopDesktop,
  type RunningDesktop,
} from "./helpers/app.ts";
import { createSmokeFixture, type SmokeFixture } from "./helpers/fixture.ts";
import { expect, test } from "./fixtures.ts";

const ASSERT_TIMEOUT_MS = 20_000;
const F3_NEEDLE = "F3_PRODUCT_MATCH";
const QV_NEEDLE = "QV_PRODUCT_MATCH";
const F3_NAME = "c-f3-search.txt";
const QV_SOURCE_NAME = "a-qv-source.txt";
const QV_TARGET_NAME = "b-qv-retarget.txt";

const f3Lines = Array.from({ length: 120 }, (_, index) => {
  if (index === 2 || index === 7 || index === 95)
    return `${F3_NEEDLE} line ${index + 1}`;
  if (index === 79) return `GOTO_PRODUCT_TARGET line ${index + 1}`;
  return `plain viewer line ${index + 1}`;
});
const f3MatchLineIndexes = f3Lines.flatMap((line, index) =>
  line.includes(F3_NEEDLE) ? [index] : [],
);
const gotoLine =
  f3Lines.findIndex((line) => line.includes("GOTO_PRODUCT_TARGET")) + 1;
const qvSourceLines = Array.from({ length: 120 }, (_, index) => {
  if (index === 2 || index === 7 || index === 95)
    return `${QV_NEEDLE} line ${index + 1}`;
  if (index === 79) return `QV_GOTO_PRODUCT_TARGET line ${index + 1}`;
  return `plain quick-view line ${index + 1}`;
});
const qvMatchLineIndexes = qvSourceLines.flatMap((line, index) =>
  line.includes(QV_NEEDLE) ? [index] : [],
);
const qvGotoLine =
  qvSourceLines.findIndex((line) => line.includes("QV_GOTO_PRODUCT_TARGET")) +
  1;
const qvTargetLines = ["fresh retarget body", "no old search token lives here"];

let desktop: RunningDesktop | undefined;
let fixture: SmokeFixture | undefined;

function hasStoredWrapValues(
  body: string,
  wrapF3: boolean,
  wrapQuickView: boolean,
): boolean {
  const lines = body.split(/\r?\n/);
  return (
    lines.includes(`wrap_f3 = ${String(wrapF3)}`) &&
    lines.includes(`wrap_quick_view = ${String(wrapQuickView)}`)
  );
}

test.beforeAll(async () => {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary)
    throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact e2e binary");

  fixture = await createSmokeFixture();
  await writeFile(
    join(fixture.root, F3_NAME),
    `${f3Lines.join("\n")}\n`,
    "utf8",
  );
  await writeFile(
    join(fixture.root, QV_SOURCE_NAME),
    `${qvSourceLines.join("\n")}\n`,
    "utf8",
  );
  await writeFile(
    join(fixture.root, QV_TARGET_NAME),
    `${qvTargetLines.join("\n")}\n`,
    "utf8",
  );
  fixture.entryNames.push(F3_NAME, QV_SOURCE_NAME, QV_TARGET_NAME);
  await writeFile(
    fixture.settingsFile,
    [
      "version = 1",
      "[ui]",
      'theme = "dark"',
      "first_run_seen = true",
      "[viewer]",
      'default_mode = "auto"',
      "wrap_f3 = false",
      "wrap_quick_view = true",
      "",
    ].join("\n"),
    "utf8",
  );

  desktop = await startDesktopWithFixture(fixture);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  try {
    if (desktop) await stopDesktop(desktop.process);
  } finally {
    if (fixture) await rm(fixture.isolation, { recursive: true, force: true });
    desktop = undefined;
    fixture = undefined;
  }
});

test.describe("viewer search and navigation in the packaged WebKit product", () => {
  test.use({ mode: "tauri" });

  test("F3 and Quick View search, navigate, retarget, save Wrap, and keep Ctrl+F on the pane", async ({
    tauriPage,
  }) => {
    test.setTimeout(180_000);
    if (!desktop || !fixture)
      throw new Error("viewer-search fixture did not start");

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: 60_000 },
    );
    expect((await page.content()).includes("quickthorn-frontend-not-built")).toBe(
      false,
    );
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    await test.step("F3 Ctrl+F lands, marks, navigates next/previous, and saves Wrap", async () => {
      await page
        .locator(`[data-testid="pane-left-rows"] .row[aria-label=${JSON.stringify(F3_NAME)}]`)
        .click();
      await page.keyboard.press("F3");
      await expect(page.getByTestId("viewer-overlay")).toBeVisible({
        timeout: ASSERT_TIMEOUT_MS,
      });
      await expect(page.getByTestId("viewer-line-0")).toBeVisible({
        timeout: ASSERT_TIMEOUT_MS,
      });
      // Viewer attach queues its initial scroller focus after the first
      // bounded window lands. Wait for that handoff before sending Ctrl+F,
      // otherwise the queued handoff can race and take focus back.
      await expect(page.getByTestId("viewer-scroller")).toBeFocused({
        timeout: ASSERT_TIMEOUT_MS,
      });

      await page.keyboard.press("Control+F");
      await page.keyboard.up("Control");
      const searchInput = page.getByTestId("viewer-search-input");
      await expect(searchInput).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
      await searchInput.fill(F3_NEEDLE);
      await searchInput.press("Enter");

      const firstMatch = page
        .getByTestId(`viewer-line-${f3MatchLineIndexes[0]}`)
        .locator("mark.file-preview__match--active");
      await expect(firstMatch).toHaveText(F3_NEEDLE, {
        timeout: ASSERT_TIMEOUT_MS,
      });
      await expect(
        page.locator('[data-testid="viewer-preview"] .file-preview__status'),
      ).toHaveText("Found.", { timeout: ASSERT_TIMEOUT_MS });

      await searchInput.press("Enter");
      await expect(
        page
          .getByTestId(`viewer-line-${f3MatchLineIndexes[1]}`)
          .locator("mark.file-preview__match--active"),
      ).toHaveText(F3_NEEDLE, { timeout: ASSERT_TIMEOUT_MS });
      await page
        .locator('[data-testid="viewer-preview"] button', {
          hasText: "Previous",
        })
        .click();
      await expect(firstMatch).toHaveText(F3_NEEDLE, {
        timeout: ASSERT_TIMEOUT_MS,
      });
    });

    await test.step("F3 Ctrl+G lands on the fixture-derived one-based line", async () => {
      await page.keyboard.press("Control+G");
      await page.keyboard.up("Control");
      const gotoInput = page.getByTestId("viewer-goto-input");
      await expect(gotoInput).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
      await gotoInput.fill(String(gotoLine));
      await gotoInput.press("Enter");
      await expect(
        page.getByTestId(`viewer-line-${gotoLine - 1}`),
      ).toContainText("GOTO_PRODUCT_TARGET", { timeout: ASSERT_TIMEOUT_MS });
      await expect
        .poll(
          async () =>
            JSON.parse(
              await page.evaluate(
                `JSON.stringify(document.querySelector('[data-testid="viewer-scroller"]')?.scrollTop ?? 0)`,
              ),
            ) as number,
          { timeout: ASSERT_TIMEOUT_MS },
        )
        .toBeGreaterThan(0);

      const f3Wrap = page.getByTestId("viewer-wrap-toggle");
      await expect(f3Wrap).toHaveAttribute("aria-pressed", "false");
      await f3Wrap.click();
      await expect(f3Wrap).toHaveAttribute("aria-pressed", "true", {
        timeout: ASSERT_TIMEOUT_MS,
      });
      await expect(page.getByTestId("viewer-scroller")).toHaveClass(
        /file-preview__scroller--wrap/,
        { timeout: ASSERT_TIMEOUT_MS },
      );

      await page.getByTestId("viewer-close").click();
      await expect(page.getByTestId("viewer-overlay")).toHaveCount(0, {
        timeout: ASSERT_TIMEOUT_MS,
      });
    });

    await test.step("Quick View keeps Ctrl+F on the pane before search opens", async () => {
      await page
        .locator(`[data-testid="pane-left-rows"] .row[aria-label=${JSON.stringify(QV_SOURCE_NAME)}]`)
        .click();
      await page.keyboard.press("Control+Q");
      await page.keyboard.up("Control");
      await expect(page.getByTestId("quick-view")).toBeVisible({
        timeout: ASSERT_TIMEOUT_MS,
      });
      await expect(page.getByTestId("quick-view-path")).toContainText(
        QV_SOURCE_NAME,
        {
          timeout: ASSERT_TIMEOUT_MS,
        },
      );
      await expect(
        page.getByTestId(`quick-view-line-${qvMatchLineIndexes[0]}`),
      ).toContainText(QV_NEEDLE, { timeout: ASSERT_TIMEOUT_MS });

      const activeSide = await page.getAttribute(
        '.pane[data-active="true"]',
        "data-side",
      );
      expect(activeSide).toMatch(/^(left|right)$/);
      const paneFilter = page.getByTestId(`pane-${activeSide}-quick-filter`);
      await page.keyboard.press("Control+F");
      await page.keyboard.up("Control");
      await expect(paneFilter).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
      await expect(page.getByTestId("quick-view-search-input")).toHaveCount(0);
      await paneFilter.press("Escape");
      await expect(page.getByTestId(`pane-${activeSide}-rows`)).toBeFocused({
        timeout: ASSERT_TIMEOUT_MS,
      });
    });

    await test.step("Ctrl+Shift+F searches Quick View and saves its distinct Wrap value", async () => {
      await page.keyboard.press("Control+Shift+F");
      await page.keyboard.up("Shift");
      await page.keyboard.up("Control");
      const searchInput = page.getByTestId("quick-view-search-input");
      await expect(searchInput).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
      await searchInput.fill(QV_NEEDLE);
      await searchInput.press("Enter");
      await expect(
        page
          .getByTestId(`quick-view-line-${qvMatchLineIndexes[0]}`)
          .locator("mark.file-preview__match--active"),
      ).toHaveText(QV_NEEDLE, { timeout: ASSERT_TIMEOUT_MS });

      const quickViewWrap = page.getByLabel("Wrap", { exact: true });
      await expect(quickViewWrap).toBeChecked();
      await expect(quickViewWrap).toBeEnabled();
      // Use the bridge's checkbox-specific path. Its synthetic key path does
      // not run the native checkbox default action, while uncheck calls the
      // unique rendered input's click/change handler.
      await quickViewWrap.uncheck();
      await expect(quickViewWrap).not.toBeChecked({
        timeout: ASSERT_TIMEOUT_MS,
      });
      await expect(page.getByTestId("quick-view-scroller")).not.toHaveClass(
        /file-preview__scroller--wrap/,
        { timeout: ASSERT_TIMEOUT_MS },
      );
      await expect
        .poll(
          async () =>
            hasStoredWrapValues(
              await readFile(fixture!.settingsFile, "utf8"),
              true,
              false,
            ),
          { timeout: ASSERT_TIMEOUT_MS },
        )
        .toBe(true);
    });

    await test.step("Quick View Ctrl+G lands through its target and Esc restores active-pane focus", async () => {
      await page.keyboard.press("Control+G");
      await page.keyboard.up("Control");
      const gotoInput = page.getByTestId("quick-view-goto-input");
      await expect(gotoInput).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
      await gotoInput.fill(String(qvGotoLine));
      await gotoInput.press("Enter");
      await expect(
        page.getByTestId(`quick-view-line-${qvGotoLine - 1}`),
      ).toContainText("QV_GOTO_PRODUCT_TARGET", {
        timeout: ASSERT_TIMEOUT_MS,
      });
      await expect
        .poll(
          async () =>
            JSON.parse(
              await page.evaluate(
                `JSON.stringify(document.querySelector('[data-testid="quick-view-scroller"]')?.scrollTop ?? 0)`,
              ),
            ) as number,
          { timeout: ASSERT_TIMEOUT_MS },
        )
        .toBeGreaterThan(0);

      await gotoInput.press("Escape");
      const activeSide = await page.getAttribute(
        '.pane[data-active="true"]',
        "data-side",
      );
      expect(activeSide).toMatch(/^(left|right)$/);
      await expect(page.getByTestId(`pane-${activeSide}-rows`)).toBeFocused({
        timeout: ASSERT_TIMEOUT_MS,
      });

      await page.keyboard.press("Control+Shift+F");
      await page.keyboard.up("Shift");
      await page.keyboard.up("Control");
      await expect(page.getByTestId("quick-view-search-input")).toHaveValue(
        QV_NEEDLE,
        { timeout: ASSERT_TIMEOUT_MS },
      );
    });

    await test.step("cursor retarget keeps the draft and clears old results without auto-search", async () => {
      const searchInput = page.getByTestId("quick-view-search-input");
      await page
        .locator(`[data-testid="pane-left-rows"] .row[aria-label=${JSON.stringify(QV_TARGET_NAME)}]`)
        .click();
      await expect(page.getByTestId("quick-view-path")).toContainText(
        QV_TARGET_NAME,
        {
          timeout: ASSERT_TIMEOUT_MS,
        },
      );
      await expect(page.getByTestId("quick-view-line-0")).toContainText(
        qvTargetLines[0]!,
        {
          timeout: ASSERT_TIMEOUT_MS,
        },
      );
      await expect(searchInput).toHaveValue(QV_NEEDLE);
      await expect(
        page.locator('[data-testid="quick-view-preview"] mark'),
      ).toHaveCount(0);
      await expect(
        page.locator(
          '[data-testid="quick-view-preview"] .file-preview__status',
        ),
      ).toHaveCount(0);
    });

    await test.step("Ctrl+F from the Quick View search input still focuses the active pane filter", async () => {
      const searchInput = page.getByTestId("quick-view-search-input");
      await searchInput.focus();
      await expect(searchInput).toBeFocused();
      const activeSide = await page.getAttribute(
        '.pane[data-active="true"]',
        "data-side",
      );
      expect(activeSide).toMatch(/^(left|right)$/);
      const paneFilter = page.getByTestId(`pane-${activeSide}-quick-filter`);

      // Use the same window keyboard path as a real chord. The input stays
      // the active event target; locator.press dispatches through a separate
      // tauri-playwright command that does not preserve that target.
      await page.keyboard.press("Control+F");
      await page.keyboard.up("Control");
      await expect(paneFilter).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
      await expect(searchInput).toHaveValue(QV_NEEDLE);
      await expect(searchInput).toBeVisible();
    });
  });
});
