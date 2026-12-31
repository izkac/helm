import { rm } from "node:fs/promises";
import { resolve } from "node:path";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { createPaneCapacityFixture, type PaneCapacityFixture } from "./helpers/fixture.ts";
import { expect, test } from "./fixtures.ts";

const ASSERT_TIMEOUT_MS = 20_000;

let desktop: RunningDesktop | undefined;
let fixture: PaneCapacityFixture | undefined;

test.beforeAll(async () => {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
  fixture = await createPaneCapacityFixture();
  desktop = await startDesktopWithFixture(fixture);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  if (fixture) await rm(fixture.capacityHydrationGate, { force: true });
  if (desktop) await stopDesktop(desktop.process);
  desktop = undefined;
});

test.describe("pane capacity in the real WebKit product", () => {
  test.use({ mode: "tauri" });

  test("hydrates both cold panes automatically while listing stays usable and aligned", async ({ tauriPage }) => {
    test.setTimeout(120_000);
    if (!desktop || !fixture) throw new Error("quickthorn-desktop fixture did not start");

    const page = await tauriPage.waitForWindow((window) => window.label === "main" || window.visible, {
      timeout: 30_000,
    });
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    const initialLayout: Array<{
      stripTop: number;
      stripHeight: number;
      filterTop: number;
      inFooter: boolean;
      afterRows: boolean;
    }> = [];
    for (const side of ["left", "right"] as const) {
      const pane = page.getByTestId(`pane-${side}`);
      const strip = pane.getByTestId(`pane-${side}-capacity`);
      await expect(strip).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });

      const initial = await strip.evaluate((element) => {
        const footer = element.closest(".panel__footer");
        const panel = element.closest(".panel");
        const rows = panel?.querySelector('[data-testid$="-rows"]');
        const filter = panel?.querySelector('[data-testid$="-quick-filter"]');
        if (!(footer instanceof HTMLElement) || !(panel instanceof HTMLElement)
            || !(rows instanceof HTMLElement) || !(filter instanceof HTMLElement)) {
          throw new Error("capacity strip is not in the pane footer after rows");
        }
        const stripRect = element.getBoundingClientRect();
        return {
          state: element.getAttribute("data-capacity-state"),
          copy: element.textContent?.trim() ?? "",
          meters: element.querySelectorAll('[role="meter"]').length,
          tracks: element.querySelectorAll('[data-testid$="-capacity-track"]').length,
          fills: element.querySelectorAll('[data-testid$="-capacity-fill"]').length,
          stripTop: stripRect.top,
          stripHeight: stripRect.height,
          filterTop: filter.getBoundingClientRect().top,
          inFooter: footer.contains(element),
          afterRows: Boolean(rows.compareDocumentPosition(element) & Node.DOCUMENT_POSITION_FOLLOWING),
        };
      });
      expect(initial.state).toBe("pending");
      expect(initial.copy).toBe("Checking space…");
      expect(initial.meters).toBe(0);
      expect(initial.tracks).toBe(0);
      expect(initial.fills).toBe(0);
      expect(initial.inFooter).toBe(true);
      expect(initial.afterRows).toBe(true);
      initialLayout.push({
        stripTop: initial.stripTop,
        stripHeight: initial.stripHeight,
        filterTop: initial.filterTop,
        inFooter: initial.inFooter,
        afterRows: initial.afterRows,
      });
    }
    expect(initialLayout[0]).toEqual(initialLayout[1]);

    for (const side of ["left", "right"] as const) {
      const pane = page.getByTestId(`pane-${side}`);
      const rows = pane.getByTestId(`pane-${side}-rows`).locator(".row");
      await expect(rows).not.toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
      await expect(pane.getByTestId(`pane-${side}-rows`).locator(`.row[aria-label=${JSON.stringify(fixture.entryNames[0]!)}]`)).toBeVisible();
      await expect(pane.getByTestId(`pane-${side}-quick-filter`)).toBeEnabled();
    }

    await rm(fixture.capacityHydrationGate, { force: true });

    const knownLayout: Array<{ stripTop: number; stripHeight: number; filterTop: number }> = [];
    for (const side of ["left", "right"] as const) {
      const paneLabel = side === "left" ? "Left pane" : "Right pane";
      const pane = page.getByTestId(`pane-${side}`);
      const strip = pane.getByTestId(`pane-${side}-capacity`);
      const meter = strip.getByRole("meter", { name: `${paneLabel} used space` });
      const track = pane.getByTestId(`pane-${side}-capacity-track`);
      const fill = pane.getByTestId(`pane-${side}-capacity-fill`);

      await expect(strip).toHaveAttribute("data-capacity-state", "known", { timeout: ASSERT_TIMEOUT_MS });
      await expect(strip).toContainText(/free of /);
      await expect(meter).toHaveAttribute("aria-valuemin", "0");
      await expect(meter).toHaveAttribute("aria-valuemax", /^\d+$/);
      await expect(meter).toHaveAttribute("aria-valuenow", /^\d+$/);
      await expect(meter).toHaveAttribute("aria-valuetext", /.+ used, .+ free, .+ total/);
      await expect(strip.locator("[aria-live]")).toHaveCount(0);

      const now = Number(await meter.getAttribute("aria-valuenow"));
      const max = Number(await meter.getAttribute("aria-valuemax"));
      expect(now).toBeGreaterThan(0);
      expect(now).toBeLessThanOrEqual(max);
      const trackBox = await track.boundingBox();
      const fillBox = await fill.boundingBox();
      expect(trackBox, `${paneLabel} capacity track has no layout box`).not.toBeNull();
      expect(fillBox, `${paneLabel} capacity fill has no layout box`).not.toBeNull();
      expect(fillBox!.width).toBeGreaterThan(0);
      expect(fillBox!.width).toBeLessThanOrEqual(trackBox!.width);

      const motion = await fill.evaluate((element) => {
        const style = getComputedStyle(element);
        return { transition: style.transitionDuration, animation: style.animationName };
      });
      expect(motion).toEqual({ transition: "0s", animation: "none" });
      const stripBox = await strip.boundingBox();
      const filterTop = Number(await pane.getByTestId(`pane-${side}-quick-filter`).evaluate((element) => {
        const filter = element.parentElement;
        if (!(filter instanceof HTMLElement)) throw new Error("quick-filter row missing");
        return filter.getBoundingClientRect().top;
      }));
      expect(stripBox).not.toBeNull();
      knownLayout.push({ stripTop: stripBox!.y, stripHeight: stripBox!.height, filterTop });
    }
    expect(knownLayout[0]).toEqual(knownLayout[1]);
    expect(knownLayout[0]!.stripHeight).toBe(initialLayout[0]!.stripHeight);

    const fillColors = async () => page.evaluate(`(() => {
      const active = document.querySelector('.pane[data-active="true"] .panel__capacity-fill');
      const inactive = document.querySelector('.pane[data-active="false"] .panel__capacity-fill');
      if (!(active instanceof HTMLElement) || !(inactive instanceof HTMLElement)) throw new Error('capacity fills missing');
      const tokenColor = (name) => {
        const probe = document.createElement('span');
        probe.style.backgroundColor = 'var(' + name + ')';
        document.body.append(probe);
        const color = getComputedStyle(probe).backgroundColor;
        probe.remove();
        return color;
      };
      return {
        active: getComputedStyle(active).backgroundColor,
        inactive: getComputedStyle(inactive).backgroundColor,
        // A nearly full disk draws its own warning colour.
        accent: tokenColor({ low: '--attention', critical: '--danger' }[active.closest('.panel__capacity')?.dataset.capacityLevel] ?? '--action'),
        neutral: tokenColor('--border-strong'),
      };
    })()`);
    const before = await fillColors();
    expect(before.active).toBe(before.accent);
    expect(before.inactive).toBe(before.accent);

    const inactiveSide = await page.getAttribute('.pane[data-active="false"]', "data-side");
    expect(inactiveSide).toMatch(/^(left|right)$/);
    await page.getByTestId(`pane-${inactiveSide}-rows`).locator('[role="option"]').first().click();
    await expect(page.locator(`.pane[data-side="${inactiveSide}"]`)).toHaveAttribute("data-active", "true");
    const after = await fillColors();
    expect(after.active).toBe(after.accent);
    expect(after.inactive).toBe(after.accent);

    const separator = page.getByTestId("pane-separator");
    await page.evaluate(`(() => {
      const separator = document.querySelector('[data-testid="pane-separator"]');
      if (!(separator instanceof HTMLElement) || !separator.parentElement) throw new Error('pane separator missing');
      const pointerId = 93;
      const captured = new Set();
      Object.defineProperties(separator, {
        setPointerCapture: { configurable: true, value: (id) => captured.add(id) },
        hasPointerCapture: { configurable: true, value: (id) => captured.has(id) },
        releasePointerCapture: { configurable: true, value: (id) => captured.delete(id) },
      });
      try {
        const parent = separator.parentElement.getBoundingClientRect();
        const startX = separator.getBoundingClientRect().left + separator.getBoundingClientRect().width / 2;
        const targetX = parent.left + parent.width * 0.75;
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

    const narrowPane = page.getByTestId("pane-right");
    const narrowStrip = narrowPane.getByTestId("pane-right-capacity");
    const narrowWidth = Number(await narrowPane.evaluate((element) => element.getBoundingClientRect().width));
    expect(narrowWidth).toBeLessThanOrEqual(30 * 16);
    await expect(narrowStrip.getByRole("meter", { name: "Right pane used space" })).toBeVisible();
    await expect(narrowStrip.locator(".panel__capacity-used")).toBeHidden();
    await expect(narrowStrip.locator(".panel__capacity-free")).toBeVisible();

    const narrowLayout = await page.evaluate(`(() => {
      const measure = (side) => {
        const pane = document.querySelector('[data-testid="pane-' + side + '"]');
        const strip = pane?.querySelector('[data-testid="pane-' + side + '-capacity"]');
        const filter = pane?.querySelector('[data-testid="pane-' + side + '-quick-filter"]')?.parentElement;
        const crumbs = pane?.querySelector('.panel__breadcrumbs');
        if (!(pane instanceof HTMLElement) || !(strip instanceof HTMLElement)
            || !(filter instanceof HTMLElement) || !(crumbs instanceof HTMLElement)) {
          throw new Error(side + ' pane alignment surfaces missing');
        }
        return {
          stripHeight: strip.getBoundingClientRect().height,
          filterTop: filter.getBoundingClientRect().top,
          breadcrumbOverflowX: getComputedStyle(crumbs).overflowX,
          breadcrumbHiddenCount: crumbs.querySelectorAll('button[hidden], [hidden] button').length,
          breadcrumbCurrentWidth: crumbs.querySelector('button[aria-current="location"]')?.getBoundingClientRect().width ?? 0,
          breadcrumbButtonHeights: Array.from(crumbs.querySelectorAll('button'))
            .filter((button) => button.getClientRects().length > 0)
            .map((button) => button.getBoundingClientRect().height),
        };
      };
      return { left: measure('left'), right: measure('right') };
    })()`);
    expect(narrowLayout.left.stripHeight).toBe(knownLayout[0]!.stripHeight);
    expect(narrowLayout.right.stripHeight).toBe(knownLayout[1]!.stripHeight);
    expect(narrowLayout.left.filterTop).toBe(narrowLayout.right.filterTop);
    // A narrow bar never scrolls: it folds the first folders and keeps the
    // current one in view.
    expect(narrowLayout.right.breadcrumbOverflowX).toBe("hidden");
    expect(narrowLayout.right.breadcrumbHiddenCount).toBeGreaterThan(0);
    expect(narrowLayout.right.breadcrumbCurrentWidth).toBeGreaterThan(0);
    expect(new Set(narrowLayout.right.breadcrumbButtonHeights).size).toBe(1);
  });
});
