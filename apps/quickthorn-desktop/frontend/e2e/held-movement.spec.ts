import { rm, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { createSmokeFixture, type SmokeFixture } from "./helpers/fixture.ts";
import { expect, test } from "./fixtures.ts";

const ASSERT_TIMEOUT_MS = 20_000;

let desktop: RunningDesktop | undefined;
let fixture: SmokeFixture | undefined;

test.beforeAll(async () => {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");

  fixture = await createSmokeFixture();
  const addedNames = Array.from({ length: 120 }, (_, index) =>
    `held-movement-${String(index).padStart(3, "0")}.txt`
  );
  for (const name of addedNames) {
    await writeFile(join(fixture.root, name), `${name}\n`, "utf8");
  }
  fixture.entryNames.push(...addedNames);

  desktop = await startDesktopWithFixture(fixture);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
  if (fixture) await rm(fixture.isolation, { recursive: true, force: true });
  desktop = undefined;
  fixture = undefined;
});

test.describe("cursor movement in the real WebKit product", () => {
  test.use({ mode: "tauri" });

  test("PageDown rests at the bottom edge and PageUp rests at the top edge", async ({
    tauriPage,
  }) => {
    if (!desktop || !fixture) throw new Error("quickthorn-desktop fixture did not start");

    const page = await tauriPage.waitForWindow((window) => window.label === "main" || window.visible, {
      timeout: 30_000,
    });
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    const activeSide = await page.getAttribute('.pane[data-active="true"]', "data-side");
    expect(activeSide).toMatch(/^(left|right)$/);
    const scroller = page.getByTestId(`pane-${activeSide}-rows`);
    const cursor = scroller.locator(".row--cursor");
    await scroller.focus();
    await page.keyboard.press("Home");
    await expect(cursor).toHaveAttribute("aria-posinset", "1", {
      timeout: ASSERT_TIMEOUT_MS,
    });

    const geometry = async () => scroller.evaluate((element) => {
      const cursorRow = element.querySelector(".row--cursor");
      if (!(element instanceof HTMLElement) || !(cursorRow instanceof HTMLElement)) {
        throw new Error("page-key cursor geometry is missing");
      }
      const viewport = element.getBoundingClientRect();
      const row = cursorRow.getBoundingClientRect();
      const rows = Array.from(element.querySelectorAll(".row"));
      const first = rows.at(0)?.getBoundingClientRect();
      const last = rows.at(-1)?.getBoundingClientRect();
      const viewportTop = viewport.top + element.clientTop;
      const viewportBottom = viewportTop + element.clientHeight;
      return {
        blankBottom: last == null ? element.clientHeight : Math.max(0, viewportBottom - last.bottom),
        blankTop: first == null ? element.clientHeight : Math.max(0, first.top - viewportTop),
        bottomGap: viewportBottom - row.bottom,
        rowHeight: row.height,
        topGap: row.top - viewportTop,
      };
    });
    const expectEdge = async (edge: "bottom" | "top") => {
      await scroller.evaluate(
        () => new Promise<void>((done) => requestAnimationFrame(() => done())),
      );
      const measured = await geometry();
      expect(measured.blankTop, "PageUp must not expose an unfetched strip").toBeLessThanOrEqual(1);
      expect(measured.blankBottom, "PageDown must not expose an unfetched strip").toBeLessThanOrEqual(1);
      const gap = edge === "bottom" ? measured.bottomGap : measured.topGap;
      expect(
        Math.abs(gap - measured.rowHeight),
        `Page${edge === "bottom" ? "Down" : "Up"} must keep one context row at the ${edge}`,
      ).toBeLessThanOrEqual(1);
    };

    // Measure once the cursor has moved: a slow machine needs more than a frame.
    const pressAndMeasure = async (key: "PageDown" | "PageUp") => {
      const before = await cursor.getAttribute("aria-posinset");
      await page.keyboard.press(key);
      await expect
        .poll(() => cursor.getAttribute("aria-posinset"), {
          message: `${key} did not move the cursor`,
          timeout: ASSERT_TIMEOUT_MS,
        })
        .not.toBe(before);
      await expectEdge(key === "PageDown" ? "bottom" : "top");
    };
    await pressAndMeasure("PageDown");
    await pressAndMeasure("PageDown");
    await pressAndMeasure("PageDown");
    await pressAndMeasure("PageUp");
    await pressAndMeasure("PageUp");
  });

  test("repeated keydowns before one keyup land the cursor and move its viewport", async ({
    tauriPage,
  }) => {
    test.setTimeout(120_000);
    if (!desktop || !fixture) throw new Error("quickthorn-desktop fixture did not start");

    const page = await tauriPage.waitForWindow((window) => window.label === "main" || window.visible, {
      timeout: 30_000,
    });
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    const activeSide = await page.getAttribute('.pane[data-active="true"]', "data-side");
    expect(activeSide).toMatch(/^(left|right)$/);
    const scroller = page.getByTestId(`pane-${activeSide}-rows`);
    const firstRow = scroller.locator(".row").first();
    const cursor = scroller.locator(".row--cursor");
    await expect(firstRow).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    const clickedPosition = await firstRow.getAttribute("aria-posinset");
    if (clickedPosition == null) throw new Error("held-key start row has no aria-posinset");
    await firstRow.click();
    await expect(cursor).toHaveCount(1, { timeout: ASSERT_TIMEOUT_MS });
    await expect(cursor).toHaveAttribute("aria-posinset", clickedPosition, {
      timeout: ASSERT_TIMEOUT_MS,
    });

    const before = await scroller.evaluate((element) => {
      const cursorRow = element.querySelector(".row--cursor");
      if (!(element instanceof HTMLElement) || !(cursorRow instanceof HTMLElement)) {
        throw new Error("held-key cursor geometry is missing");
      }
      return {
        cursorPosition: Number(cursorRow.getAttribute("aria-posinset")),
        rowHeight: cursorRow.getBoundingClientRect().height,
        scrollTop: element.scrollTop,
        total: Number(cursorRow.getAttribute("aria-setsize")),
        viewportHeight: element.clientHeight,
      };
    });
    const keydownCount = Math.ceil(before.viewportHeight / before.rowHeight) + 6;
    const expectedPosition = before.cursorPosition + keydownCount;
    expect(expectedPosition).toBeLessThan(before.total);

    const holdSamples: Array<{ cursorPosition: number; scrollTop: number }> = [];
    try {
      for (let index = 0; index < keydownCount; index += 1) {
        // The first down starts the physical hold. Playwright marks every
        // later down for the still-held key as a repeated keydown.
        await page.keyboard.down("ArrowDown");
        await scroller.evaluate(
          () => new Promise<void>((done) => requestAnimationFrame(() => done())),
        );
        holdSamples.push(await scroller.evaluate((element) => {
          const cursorRow = element.querySelector(".row--cursor");
          if (!(element instanceof HTMLElement) || !(cursorRow instanceof HTMLElement)) {
            throw new Error("held-key cursor sample is missing");
          }
          return {
            cursorPosition: Number(cursorRow.getAttribute("aria-posinset")),
            scrollTop: element.scrollTop,
          };
        }));
      }
    } finally {
      await page.keyboard.up("ArrowDown");
    }

    await expect(cursor).toHaveAttribute("aria-posinset", String(expectedPosition), {
      timeout: ASSERT_TIMEOUT_MS,
    });
    const tolerance = before.rowHeight / 100;
    for (const sample of holdSamples) {
      const expectedScrollTop = Math.max(
        0,
        sample.cursorPosition * before.rowHeight + before.rowHeight - before.viewportHeight,
      );
      expect(
        Math.abs(sample.scrollTop - expectedScrollTop),
        `held cursor ${sample.cursorPosition} must reach the bottom safe edge before ` +
          "the viewport follows it by one row",
      ).toBeLessThanOrEqual(tolerance);
    }
    await scroller.evaluate(
      () => new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(done))),
    );
    const after = await scroller.evaluate((element) => {
      const cursorRow = element.querySelector(".row--cursor");
      if (!(element instanceof HTMLElement) || !(cursorRow instanceof HTMLElement)) {
        throw new Error("held-key landing geometry is missing");
      }
      const viewport = element.getBoundingClientRect();
      const landed = cursorRow.getBoundingClientRect();
      return {
        cursorBottom: landed.bottom,
        cursorTop: landed.top,
        scrollTop: element.scrollTop,
        viewportBottom: viewport.top + element.clientTop + element.clientHeight,
        viewportTop: viewport.top + element.clientTop,
      };
    });
    expect(after.scrollTop).toBeGreaterThan(before.scrollTop);
    expect(after.cursorTop).toBeGreaterThanOrEqual(after.viewportTop);
    expect(after.cursorBottom).toBeLessThanOrEqual(after.viewportBottom);
  });
});
