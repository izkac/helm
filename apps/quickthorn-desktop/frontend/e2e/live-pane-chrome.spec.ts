import { rowNames } from "./helpers/rowNames.ts";
import { resolve } from "node:path";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { createLivePaneChromeFixture, type LivePaneChromeFixture } from "./helpers/fixture.ts";
import { expect, test } from "./fixtures.ts";

const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ASSERT_TIMEOUT_MS = 20_000;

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

test.describe("live pane chrome in the real WebKit product", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("sorts, navigates, filters, restores focus, and opens a mounted location", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop || !fixture) throw new Error("quickthorn-desktop fixture did not start");

    const page = await tauriPage.waitForWindow((window) => window.label === "main" || window.visible, {
      timeout: 30_000,
    });
    const html = await page.content();
    expect(
      html.includes(PLACEHOLDER_MARKER),
      `webview still shows the missing-frontend placeholder (${PLACEHOLDER_MARKER}); ` +
        "run: cd apps/quickthorn-desktop/frontend && npm run build",
    ).toBe(false);
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    for (const side of ["left", "right"] as const) {
      const pane = page.getByTestId(`pane-${side}`);
      const paneLabel = side === "left" ? "Left pane" : "Right pane";
      const sortGroup = pane.locator(`[role="group"][aria-label="${paneLabel} sort controls"]`);
      await expect(sortGroup).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      const sortButtons = sortGroup.locator("button");
      await expect(sortButtons).toHaveCount(4);
      const buttons = await sortButtons.all();
      const buttonTexts: string[] = [];
      for (const button of buttons) {
        buttonTexts.push((await button.textContent()) ?? "");
        expect(await button.getAttribute("aria-pressed")).toMatch(/^(true|false)$/);
        expect(await button.getAttribute("aria-label")).toMatch(/(Name|Extension|Size|Modified).*(ascending|descending)/);
      }
      expect(buttonTexts).toEqual(expect.arrayContaining([expect.stringContaining("Name"), expect.stringContaining("Ext"), expect.stringContaining("Size"), expect.stringContaining("Modified")]));
      await expect(sortGroup.locator('[aria-pressed="true"] .panel__sort-direction')).toHaveText(/[↑↓]/);
      await expect(sortGroup.locator("[aria-sort]")).toHaveCount(0);

      const breadcrumbs = pane.getByTestId(`pane-${side}-breadcrumbs`);
      await expect(pane.locator(`[data-testid="pane-${side}-breadcrumbs"] [aria-current="location"]`)).toHaveCount(1);
      await expect(breadcrumbs).toHaveAttribute("aria-label", `${paneLabel} location`);
      const refresh = pane.getByTestId(`pane-${side}-refresh`);
      await expect(refresh).toBeVisible();
      await expect(refresh).toHaveAttribute("aria-label", `Refresh ${side} pane (Ctrl+R)`);
      await expect(refresh).toHaveAttribute("title", "Refresh pane (Ctrl+R)");
      await expect(pane.getByTestId(`pane-${side}-filter-toggle`)).toBeVisible();
      await expect(pane.locator(`input[type="search"][aria-label="${paneLabel} quick filter"]`)).toBeAttached();
      await expect(pane.locator('[role="status"][aria-live="polite"]')).toHaveCount(1);
      const listbox = pane.getByTestId(`pane-${side}-rows`);
      await expect(listbox).toHaveAttribute("role", "listbox");
      await expect(listbox).toHaveAttribute("aria-label", `${paneLabel} files`);
      await expect(listbox).toHaveAttribute("aria-multiselectable", "true");
      await expect(pane.locator(`[data-testid="pane-${side}-rows"] [role="option"]`)).not.toHaveCount(0);
      const activeDescendant = await listbox.getAttribute("aria-activedescendant");
      if (activeDescendant !== null) {
        expect(activeDescendant).toMatch(new RegExp(`^pane-${side}-row-`));
        await expect(pane.locator(`#${activeDescendant}`)).toHaveCount(1);
      }
      await expect(pane.locator('[role="alert"]')).toHaveCount(0);
    }

    const separator = page.getByTestId("pane-separator");
    await page.evaluate(`(() => {
      const separator = document.querySelector('[data-testid="pane-separator"]');
      if (!(separator instanceof HTMLElement) || !separator.parentElement) {
        throw new Error('production pane separator missing');
      }
      const pointerId = 91;
      const captured = new Set();
      Object.defineProperties(separator, {
        setPointerCapture: { configurable: true, value: (id) => captured.add(id) },
        hasPointerCapture: { configurable: true, value: (id) => captured.has(id) },
        releasePointerCapture: { configurable: true, value: (id) => captured.delete(id) },
      });
      try {
        const rect = separator.parentElement.getBoundingClientRect();
        const startX = separator.getBoundingClientRect().left + separator.getBoundingClientRect().width / 2;
        const targetX = rect.left + rect.width * 0.75;
        const dispatch = (type, clientX) => separator.dispatchEvent(new PointerEvent(type, {
          bubbles: true, cancelable: true, button: 0,
          buttons: type === 'pointerup' ? 0 : 1,
          clientX, pointerId, pointerType: 'mouse',
        }));
        dispatch('pointerdown', startX);
        dispatch('pointermove', targetX);
        dispatch('pointerup', targetX);
      } finally {
        delete separator.setPointerCapture;
        delete separator.hasPointerCapture;
        delete separator.releasePointerCapture;
      }
    })()`);
    await expect(separator).toHaveAttribute("aria-valuenow", "75", { timeout: ASSERT_TIMEOUT_MS });
    const narrowWidth = Number(await page.evaluate(`document.querySelector('[data-testid="pane-right"]').getBoundingClientRect().width`));
    expect(narrowWidth).toBeLessThanOrEqual(30 * 16);
    for (const selector of [
      '[data-testid="pane-right-sort-name"]',
      '[data-testid="pane-right-breadcrumbs"] button[aria-current="location"]',
      '[data-testid="pane-right-drive-menu"]',
      '[data-testid="pane-right-refresh"]',
      '[data-testid="pane-right-filter-toggle"]',
    ]) {
      const state = (await page.evaluate(`(() => {
        const control = document.querySelector(${JSON.stringify(selector)});
        if (!(control instanceof HTMLElement)) return { found: false, visible: false, focused: false };
        const style = getComputedStyle(control);
        const rect = control.getBoundingClientRect();
        control.focus();
        return {
          found: true,
          visible: style.display !== 'none' && style.visibility !== 'hidden' && rect.width > 0 && rect.height > 0,
          focused: document.activeElement === control,
        };
      })()`)) as unknown as { found: boolean; visible: boolean; focused: boolean };
      expect(state, `narrow control unavailable: ${selector}`).toEqual({ found: true, visible: true, focused: true });
    }
    await page.evaluate(`document.querySelector('[data-testid="pane-separator"]').focus()`);
    await page.keyboard.press("Enter");
    await expect(separator).toHaveAttribute("aria-valuenow", "50", { timeout: ASSERT_TIMEOUT_MS });

    const activeSide = await page.getAttribute('.pane[data-active="true"]', "data-side");
    expect(activeSide).toMatch(/^(left|right)$/);
    const inactiveSide = activeSide === "left" ? "right" : "left";
    const preservedSide = activeSide as "left" | "right";
    const refreshedPane = page.getByTestId(`pane-${inactiveSide}`);
    const preservedPane = page.getByTestId(`pane-${preservedSide}`);
    const toggleFirstRow = (side: "left" | "right") => page.evaluate(`(() => {
      const row = document.querySelector('[data-testid="pane-${side}-rows"] .row');
      if (!(row instanceof HTMLElement)) throw new Error('${side} pane first row missing');
      row.dispatchEvent(new MouseEvent('click', {
        bubbles: true, cancelable: true, button: 0, ctrlKey: true,
      }));
    })()`);
    await toggleFirstRow(inactiveSide);
    await expect(refreshedPane.locator(".row--selected")).toHaveCount(1, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await toggleFirstRow(preservedSide);
    await expect(preservedPane.locator(".row--selected")).toHaveCount(1, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect(refreshedPane).toHaveAttribute("data-active", "false", {
      timeout: ASSERT_TIMEOUT_MS,
    });
    const inactivePath = await page
      .getByTestId(`pane-${inactiveSide}-breadcrumbs`)
      .locator('button[aria-current="location"]')
      .getAttribute("data-target");
    await page.getByTestId(`pane-${inactiveSide}-refresh`).click();
    await expect(refreshedPane).toHaveAttribute("data-active", "true", {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect(refreshedPane.locator(".row--selected")).toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect(preservedPane.locator(".row--selected")).toHaveCount(1, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect(
      page.getByTestId(`pane-${inactiveSide}-breadcrumbs`).locator('button[aria-current="location"]'),
    ).toHaveAttribute("data-target", inactivePath ?? "", { timeout: ASSERT_TIMEOUT_MS });
    const side = inactiveSide;
    const pane = page.getByTestId(`pane-${side}`);
    const rows = pane.getByTestId(`pane-${side}-rows`).locator(".row");
    const renderedRowNames = async () => rowNames(page, `[data-testid="pane-${side}-rows"] .row`);

    await expect(async () => expect(await renderedRowNames()).toEqual(fixture!.namesByAscendingName)).toPass({ timeout: ASSERT_TIMEOUT_MS });
    await rows.first().click();
    await expect(pane.getByTestId(`pane-${side}-rows`)).toHaveAttribute("aria-activedescendant", new RegExp(`^pane-${side}-row-`));
    await pane.getByTestId(`pane-${side}-sort-size`).click();
    await expect(async () => {
      const actualFiles = (await renderedRowNames()).filter((name) => fixture!.filesByAscendingSize.includes(name));
      expect(actualFiles).toEqual(fixture!.filesByAscendingSize);
    }).toPass({ timeout: ASSERT_TIMEOUT_MS });
    await pane.getByTestId(`pane-${side}-sort-size`).click();
    await expect(async () => {
      const actualFiles = (await renderedRowNames()).filter((name) => fixture!.filesByAscendingSize.includes(name));
      expect(actualFiles).toEqual([...fixture!.filesByAscendingSize].reverse());
    }).toPass({ timeout: ASSERT_TIMEOUT_MS });

    const currentCrumb = pane.getByTestId(`pane-${side}-breadcrumbs`).locator('button[aria-current="location"]');
    await rows.filter({ hasText: "nested-place" }).dblclick();
    await expect(currentCrumb).toHaveAttribute("data-target", fixture.nestedDir, { timeout: ASSERT_TIMEOUT_MS });
    await expect(async () => expect(await renderedRowNames()).toEqual(fixture!.nestedEntryNames)).toPass({ timeout: ASSERT_TIMEOUT_MS });
    const crumbs = pane.getByTestId(`pane-${side}-breadcrumbs`).locator("button");
    let rootCrumbIndex = -1;
    for (let index = 0; index < await crumbs.count(); index += 1) {
      if (await crumbs.nth(index).getAttribute("data-target") === fixture.root) rootCrumbIndex = index;
    }
    expect(rootCrumbIndex, "fixture-root breadcrumb missing").toBeGreaterThanOrEqual(0);
    await crumbs.nth(rootCrumbIndex).click();
    await expect(currentCrumb).toHaveAttribute("data-target", fixture.root, { timeout: ASSERT_TIMEOUT_MS });
    await expect(async () => expect(await renderedRowNames()).toEqual(fixture!.namesByAscendingName)).toPass({ timeout: ASSERT_TIMEOUT_MS });

    await page.keyboard.press("Control+f");
    const filter = pane.getByTestId(`pane-${side}-quick-filter`);
    await expect(filter).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
    const beforeAnnouncementCount = Number(await pane.getByTestId(`pane-${side}-status`).getAttribute("data-announcement-count"));
    await filter.fill(fixture.filterNeedle);
    await expect(async () => expect(await renderedRowNames()).toEqual(fixture!.filterMatches)).toPass({ timeout: ASSERT_TIMEOUT_MS });
    await expect(pane.getByTestId(`pane-${side}-status`)).toHaveText(`${fixture.filterMatches.length} matches`);
    const afterAnnouncementCount = Number(await pane.getByTestId(`pane-${side}-status`).getAttribute("data-announcement-count"));
    expect(afterAnnouncementCount).toBeGreaterThan(beforeAnnouncementCount);
    const cursor = pane.locator(".row--cursor");
    await expect(cursor).toHaveAttribute("aria-label", fixture.filterMatches[0]!);
    await page.keyboard.press("ArrowDown");
    await expect(cursor).toHaveAttribute("aria-label", fixture.filterMatches[1]!);
    await page.keyboard.press("Control+f");
    await expect(filter).toBeFocused();
    await page.keyboard.press("ArrowUp");
    await expect(cursor).toHaveAttribute("aria-label", fixture.filterMatches[0]!);
    await expect(filter).toHaveValue(fixture.filterNeedle);
    await pane.getByTestId(`pane-${side}-sort-name`).click();
    await expect(pane.getByTestId(`pane-${side}-sort-name`)).toHaveAttribute("aria-label", /Name.*descending/);
    await expect(pane.getByTestId(`pane-${side}-status`)).toHaveAttribute("data-announcement-count", String(afterAnnouncementCount));

    await page.keyboard.press("Escape");
    await expect(filter).toHaveValue("");
    await expect(pane.getByTestId(`pane-${side}-rows`)).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
    await expect(async () => expect(await renderedRowNames()).toEqual(fixture!.namesByDescendingName)).toPass({ timeout: ASSERT_TIMEOUT_MS });

    await pane.getByTestId(`pane-${side}-drive-menu`).click();
    const overlay = page.getByTestId("locations-overlay");
    await expect(overlay).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect(overlay).toHaveAttribute("data-pane", side);
    // The OS root is System on Linux and Windows; extra mounted drives are
    // Local. Exercise the first mounted row with known capacity on either OS.
    const mountedRow = overlay
      // `LocationsOverlay` rows are `role="button"` inside a plain `<ul>` —
      // there is no listbox here, so `role="option"` matches nothing.
      .locator('li[role="button"]')
      .filter({ has: page.locator(".locations-menu__capacity", { hasText: "free of" }) })
      .first();
    await expect(mountedRow, "no mounted location with known capacity in the locations menu").toBeVisible();
    // Keep these locators rooted at the overlay. The Tauri Playwright adapter
    // cannot append a child selector after `.first()` (`:nth-match(0)`).
    await expect(overlay.getByTestId("location-provider-glyph").first(), "Mounted location provider glyph missing").toBeVisible();
    await expect(overlay.locator(".locations-menu__capacity", { hasText: "free of" }).first(), "Mounted location capacity missing").toBeVisible();
    const spaceTrack = overlay.getByTestId("location-space-track").first();
    const spaceFill = overlay.getByTestId("location-space-fill").first();
    await expect(spaceTrack, "Mounted location capacity track missing").toBeVisible();
    await expect(spaceFill, "Mounted location used-space fill missing").toBeVisible();
    const trackBox = await spaceTrack.boundingBox();
    const fillBox = await spaceFill.boundingBox();
    expect(trackBox, "Mounted location capacity track has no layout box").not.toBeNull();
    expect(fillBox, "Mounted location used-space fill has no layout box").not.toBeNull();
    expect(fillBox!.width).toBeGreaterThan(0);
    expect(fillBox!.width).toBeLessThanOrEqual(trackBox!.width);
    const locationLabel = await mountedRow.getAttribute("aria-label");
    expect(locationLabel).toContain("free of");
    const locationRoot = await mountedRow.evaluate((element) =>
      element.querySelector(".locations-menu__row-id")?.textContent?.trim() ?? null,
    );
    expect(locationRoot, "Mounted location row root missing").not.toBeNull();
    await mountedRow.click();
    await expect(overlay).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect(async () => {
      const path = (await currentCrumb.getAttribute("data-target")) ?? "";
      const alerts = await page.allTextContents(`[data-testid="pane-${side}"] [role="alert"]`);
      expect(path, `Mounted location did not open: ${locationLabel}; alerts=${alerts.join(" | ")}`).toBe(locationRoot);
    }).toPass({ timeout: ASSERT_TIMEOUT_MS });
    await expect(async () => expect(await renderedRowNames()).not.toEqual(expect.arrayContaining(fixture!.entryNames))).toPass({ timeout: ASSERT_TIMEOUT_MS });
  });
});
