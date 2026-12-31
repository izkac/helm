import { mkdir } from "node:fs/promises";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  createEmptyListingFixture,
  createSixFileListingFixture,
  createTenThousandFileListingFixture,
  type SmokeFixture,
} from "./helpers/fixture.ts";
import { nativeDragInput, nativeKeyInput } from "./helpers/nativeInput.ts";
import { nativeClickSelector } from "./helpers/operations.ts";
import { rowNames } from "./helpers/rowNames.ts";

const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ASSERT_TIMEOUT_MS = 20_000;
const SCREENSHOT_DIR = fileURLToPath(
  new URL("../../../../docs/reports/pane-audit-2026-09-09/verification/", import.meta.url),
);

function requireBinary(): string {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
  return selectedBinary;
}

async function attachMain(tauriPage: {
  waitForWindow: (
    predicate: (window: { label: string; visible: boolean }) => boolean,
    options: { timeout: number },
  ) => Promise<import("@playwright/test").Page>;
}) {
  const page = await tauriPage.waitForWindow(
    (window) => window.label === "main" || window.visible,
    { timeout: 30_000 },
  );
  expect(
    (await page.content()).includes(PLACEHOLDER_MARKER),
    `webview still shows the missing-frontend placeholder (${PLACEHOLDER_MARKER})`,
  ).toBe(false);
  await page.waitForSelector('[data-testid="pane-left"]', 30_000);
  return page;
}

async function activeSide(page: import("@playwright/test").Page): Promise<"left" | "right"> {
  const side = await page.getAttribute('.pane[data-active="true"]', "data-side");
  expect(side, "fresh workspace must report exactly one active pane").toMatch(/^(left|right)$/);
  return side as "left" | "right";
}

async function screenshot(page: import("@playwright/test").Page, name: string): Promise<void> {
  await mkdir(SCREENSHOT_DIR, { recursive: true });
  await page.screenshot({ path: `${SCREENSHOT_DIR}${name}`, fullPage: true });
}

async function nativeClickCheckbox(
  page: import("@playwright/test").Page,
  rowsSelector: string,
  name: string,
): Promise<void> {
  const encodedRows = JSON.stringify(rowsSelector);
  const encodedName = JSON.stringify(name);
  const geometry = JSON.parse(
    await page.evaluate(`JSON.stringify((() => {
      const rows = document.querySelector(${encodedRows});
      const row = Array.from(rows?.querySelectorAll(".row") ?? []).find((candidate) =>
        candidate.getAttribute("aria-label") === ${encodedName}
      );
      if (!(row instanceof HTMLElement)) throw new Error("missing row " + ${encodedName});
      const box = row.querySelector("input.row__check");
      if (box == null || typeof box.getBoundingClientRect !== "function") {
        throw new Error("missing checkbox for " + ${encodedName});
      }
      const rect = box.getBoundingClientRect();
      if (rect.width < 1 || rect.height < 1) throw new Error("checkbox has no box for " + ${encodedName});
      return {
        target: [rect.left + rect.width / 2, rect.top + rect.height / 2],
        scale: window.devicePixelRatio,
      };
    })())`),
  ) as { target: number[]; scale: number };
  await nativeDragInput({ phase: "click", ...geometry });
}

test.describe("pane selection contract native input", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test.describe("empty listing", () => {
    let desktop: RunningDesktop | undefined;
    let fixture: SmokeFixture | undefined;

    test.beforeAll(async () => {
      const selectedBinary = requireBinary();
      fixture = await createEmptyListingFixture();
      desktop = await startDesktopWithFixture(fixture);
      expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
    });

    test.afterAll(async () => {
      if (desktop) await stopDesktop(desktop.process);
      desktop = undefined;
    });

    test("footer is derived from the fixture, not mounted rows", async ({ tauriPage }) => {
      test.setTimeout(120_000);
      if (!desktop || !fixture) throw new Error("empty listing fixture did not start");
      const page = await attachMain(tauriPage);
      const side = await activeSide(page);
      await expect(page.locator(".empty-state__title")).toBeVisible({
        timeout: ASSERT_TIMEOUT_MS,
      });
      const expected = `${fixture.entryNames.length} items`;
      await expect(page.getByTestId(`pane-${side}-summary`)).toHaveText(expected, {
        timeout: ASSERT_TIMEOUT_MS,
      });
      await screenshot(page, "empty-listing-footer.png");
    });
  });

  test.describe("six-file listing", () => {
    let desktop: RunningDesktop | undefined;
    let fixture: SmokeFixture | undefined;

    test.beforeAll(async () => {
      const selectedBinary = requireBinary();
      fixture = await createSixFileListingFixture();
      desktop = await startDesktopWithFixture(fixture);
      expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
    });

    test.afterAll(async () => {
      if (desktop) await stopDesktop(desktop.process);
      desktop = undefined;
    });

    test("checkbox, right-click scope, Shift keys, arrow cursor, and no text selection", async ({
      tauriPage,
    }) => {
      test.setTimeout(180_000);
      if (!desktop || !fixture) throw new Error("six-file fixture did not start");
      const page = await attachMain(tauriPage);
      const side = await activeSide(page);
      const names = [...fixture.entryNames].sort((left, right) => left.localeCompare(right));
      expect(names.length, "six-file fixture").toBe(6);
      expect(new Set(names).size).toBe(names.length);
      const [first, second, third, , fifth] = names as [
        string,
        string,
        string,
        string,
        string,
        string,
      ];
      const rowsSelector = `[data-testid="pane-${side}-rows"]`;
      const checkboxSelector = (name: string) =>
        `${rowsSelector} .row[aria-label=${JSON.stringify(name)}] input.row__check`;
      for (const name of names) {
        await expect(
          page.locator(`${rowsSelector} .row[aria-label=${JSON.stringify(name)}]`),
        ).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
        await expect(page.locator(checkboxSelector(name))).toBeAttached({
          timeout: ASSERT_TIMEOUT_MS,
        });
      }

      await nativeClickCheckbox(page, rowsSelector, second);
      await expect(
        page.locator(`${rowsSelector} .row[aria-label=${JSON.stringify(second)}]`),
      ).toHaveClass(/row--selected/, { timeout: ASSERT_TIMEOUT_MS });
      await expect(page.locator(`${rowsSelector} .row--selected`)).toHaveCount(1, {
        timeout: ASSERT_TIMEOUT_MS,
      });
      await screenshot(page, "six-file-checkbox.png");

      await nativeClickCheckbox(page, rowsSelector, third);
      await nativeClickSelector(
        page,
        `${rowsSelector} .row[aria-label=${JSON.stringify(fifth)}] .row__name`,
        { button: 3 },
      );
      await expect(page.getByTestId("context-menu")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      await expect(page.getByTestId("context-menu-scope")).toHaveText(`${fifth} · 1`, {
        timeout: ASSERT_TIMEOUT_MS,
      });
      await screenshot(page, "six-file-unmarked-menu.png");
      await nativeKeyInput({ key: "Escape" });
      await expect(page.getByTestId("context-menu")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });

      // Opening the menu left the second and third row marked.
      await nativeClickCheckbox(page, rowsSelector, fifth);
      await nativeClickCheckbox(page, rowsSelector, second);
      await nativeClickSelector(
        page,
        `${rowsSelector} .row[aria-label=${JSON.stringify(third)}] .row__name`,
        { button: 3 },
      );
      await expect(page.getByTestId("context-menu-scope")).toHaveText(`${third} · 2`, {
        timeout: ASSERT_TIMEOUT_MS,
      });
      await nativeKeyInput({ key: "Escape" });

      await nativeClickSelector(page, `${rowsSelector} .row[aria-label=${JSON.stringify(first)}]`);
      await nativeClickSelector(page, `${rowsSelector} .row[aria-label=${JSON.stringify(names[2]!)}]`, {
        shiftKey: true,
      });
      await expect(page.locator(`${rowsSelector} .row--selected`)).toHaveCount(3, {
        timeout: ASSERT_TIMEOUT_MS,
      });
      const selectedAfterShiftClick = (
        await rowNames(page, `${rowsSelector} .row--selected`)
      ).sort((left, right) => left.localeCompare(right));
      expect(selectedAfterShiftClick).toEqual(
        names.slice(0, 3).sort((left, right) => left.localeCompare(right)),
      );

      const textAfterShift = await page.evaluate(`window.getSelection()?.toString() ?? ""`);
      expect(
        names.some((name) => String(textAfterShift).includes(name)),
        `Shift-range must not highlight filenames; selection was ${JSON.stringify(textAfterShift)}`,
      ).toBe(false);

      await nativeClickSelector(page, `${rowsSelector} .row[aria-label=${JSON.stringify(names[3]!)}]`);
      await nativeKeyInput({ key: "Down", shiftKey: true });
      await expect(async () => {
        const marked = await rowNames(page, `${rowsSelector} .row--selected`);
        expect(marked).toEqual(expect.arrayContaining([names[3]!, names[4]!]));
      }).toPass({ timeout: ASSERT_TIMEOUT_MS });

      const chrome = (await page.evaluate(`(() => {
        const rowName = document.querySelector(${JSON.stringify(`${rowsSelector} .row__name`)});
        const filter = document.querySelector(${JSON.stringify(`[data-testid="pane-${side}-quick-filter"]`)});
        if (!(rowName instanceof HTMLElement) || !(filter instanceof HTMLElement)) {
          throw new Error("row name or filter input missing");
        }
        const rowStyle = getComputedStyle(rowName);
        const filterStyle = getComputedStyle(filter);
        return {
          rowCursor: rowStyle.cursor,
          rowUserSelect: rowStyle.userSelect || rowStyle.getPropertyValue("user-select"),
          rowWebkitUserSelect:
            rowStyle.webkitUserSelect || rowStyle.getPropertyValue("-webkit-user-select"),
          filterCursor: filterStyle.cursor,
          filterUserSelect: filterStyle.userSelect || filterStyle.getPropertyValue("user-select"),
          filterWebkitUserSelect:
            filterStyle.webkitUserSelect || filterStyle.getPropertyValue("-webkit-user-select"),
        };
      })()`)) as {
        rowCursor: string;
        rowUserSelect: string;
        rowWebkitUserSelect: string;
        filterCursor: string;
        filterUserSelect: string;
        filterWebkitUserSelect: string;
      };
      expect(chrome.rowCursor).toBe("default");
      expect([chrome.rowUserSelect, chrome.rowWebkitUserSelect]).toContain("none");
      expect(chrome.filterCursor).toBe("text");
      expect(
        [chrome.filterUserSelect, chrome.filterWebkitUserSelect].some((value) =>
          /text/.test(value ?? ""),
        ),
      ).toBe(true);
    });
  });

  test.describe("10,000-file listing", () => {
    let desktop: RunningDesktop | undefined;
    let fixture: SmokeFixture | undefined;

    test.beforeAll(async () => {
      const selectedBinary = requireBinary();
      fixture = await createTenThousandFileListingFixture();
      desktop = await startDesktopWithFixture(fixture, 90_000);
      expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
    });

    test.afterAll(async () => {
      if (desktop) await stopDesktop(desktop.process);
      desktop = undefined;
    });

    test("Select All reports fixture totals while the window stays bounded", async ({
      tauriPage,
    }) => {
      test.setTimeout(240_000);
      if (!desktop || !fixture) throw new Error("10k fixture did not start");
      const page = await attachMain(tauriPage);
      const side = await activeSide(page);
      const rowsSelector = `[data-testid="pane-${side}-rows"]`;
      await page.waitForSelector(`${rowsSelector} .row`, 30_000);
      const mountedBefore = await page.locator(`${rowsSelector} .row`).count();
      expect(
        mountedBefore,
        "window must stay bounded below the fixture size",
      ).toBeLessThan(fixture.entryNames.length);
      expect(mountedBefore).toBeGreaterThan(0);

      await nativeClickSelector(page, `${rowsSelector} .row`);
      await nativeKeyInput({ key: "a", ctrlKey: true });

      const expectedFooter = `${fixture.entryNames.length} items selected`;
      await expect(page.getByTestId(`pane-${side}-summary`)).toContainText(expectedFooter, {
        timeout: ASSERT_TIMEOUT_MS,
      });
      const mountedAfter = await page.locator(`${rowsSelector} .row`).count();
      expect(mountedAfter).toBeLessThan(fixture.entryNames.length);
      await screenshot(page, "ten-thousand-select-all-footer.png");
    });
  });
});
