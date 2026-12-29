import { rowNames } from "./helpers/rowNames.ts";
/**
 * Real-webview acceptance for core-owned modifier selection and opaque tab
 * activation/close independence. This deliberately uses the packaged Tauri/WebKit application:
 * no mock bridge, direct command dispatch, or direct core query is involved.
 *
 * @srsholmes/tauri-playwright's locator.click cannot carry keyboard
 * modifiers. Modifier clicks therefore dispatch actual DOM MouseEvents inside
 * the attached webview; the product's normal row handler remains the only
 * route from the event to core.
 */
import { readFile } from "node:fs/promises";

import {
  startDesktop,
  startDesktopWithFixture,
  stopDesktop,
  type RunningDesktop,
} from "./helpers/app.ts";
import { expect, test } from "./fixtures.ts";

const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ATTACH_TIMEOUT_MS = 45_000;
const ASSERT_TIMEOUT_MS = 15_000;

let desktop: RunningDesktop | undefined;
let persistedSplitPercent: number | undefined;

test.beforeAll(async () => {
  desktop = await startDesktop(ATTACH_TIMEOUT_MS);
});

test.afterAll(async () => {
  if (desktop) {
    await stopDesktop(desktop.process);
    desktop = undefined;
  }
});

test.describe("real-webview modifier selection, tabs, and splitter", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("selection refreshes from core and opaque tab activation/close stay independent", async ({
    tauriPage,
  }) => {
    test.setTimeout(120_000);
    if (!desktop) {
      throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    }

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: 30_000 },
    );

    const html = await page.content();
    expect(
      html.includes(PLACEHOLDER_MARKER),
      `webview still shows the missing-frontend placeholder (${PLACEHOLDER_MARKER}); ` +
        "run: cd apps/quickthorn-desktop/frontend && npm run build",
    ).toBe(false);
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    const activeSide = await page.getAttribute(
      '.pane[data-active="true"]',
      "data-side",
    );
    expect(
      activeSide,
      "fresh workspace must report exactly one active pane",
    ).toMatch(/^(left|right)$/);
    const owningSide = activeSide as "left" | "right";
    const otherSide = owningSide === "left" ? "right" : "left";
    const paneSelector = `.pane[data-side="${owningSide}"]`;
    const rowsSelector = `${paneSelector} [data-testid="pane-${owningSide}-rows"]`;

    // Every expected member comes from the isolated fixture's basenames. The
    // sort only chooses first/middle/last; no expected name is copied here.
    const names = [...desktop.fixture.entryNames].sort((left, right) =>
      left.localeCompare(right),
    );
    expect(
      names.length,
      "modifier fixture needs distinct first/middle/last rows",
    ).toBe(3);
    expect(
      new Set(names).size,
      "modifier fixture basenames must be distinct",
    ).toBe(names.length);
    const [first, middle, last] = names as [string, string, string];

    const row = (name: string) =>
      page.locator(`${rowsSelector} .row[aria-label=${JSON.stringify(name)}]`).first();

    for (const name of names) {
      await expect(
        row(name),
        `fixture row ${name} never appeared in ${owningSide} pane`,
      ).toBeVisible({
        timeout: ASSERT_TIMEOUT_MS,
      });
    }

    async function modifierClick(name: string, ctrl: boolean, shift: boolean) {
      const script = `(() => {
        const pane = document.querySelector(${JSON.stringify(rowsSelector)});
        if (!pane) throw new Error(${JSON.stringify(`row container missing: ${rowsSelector}`)});
        const row = Array.from(pane.querySelectorAll('.row')).find((candidate) =>
          candidate.getAttribute("aria-label") === ${JSON.stringify(name)}
        );
        if (!row) throw new Error(${JSON.stringify(`fixture row missing: ${name}`)});
        row.dispatchEvent(new MouseEvent('click', {
          bubbles: true,
          cancelable: true,
          ctrlKey: ${ctrl},
          shiftKey: ${shift},
          view: window,
        }));
      })()`;
      await page.evaluate(script);
    }

    async function assertProjection(
      target: string,
      expectedMembers: readonly string[],
    ) {
      const expected = [...expectedMembers].sort((left, right) =>
        left.localeCompare(right),
      );
      await expect(async () => {
        const cursors = await rowNames(page,
          `${rowsSelector} .row--cursor`,
        );
        expect(
          cursors,
          `fresh window projection never put the sole cursor on ${target}`,
        ).toEqual([target]);
      }).toPass({ timeout: ASSERT_TIMEOUT_MS });
      await expect(
        page.locator(`${rowsSelector} .row--selected`),
        `fresh window projection did not report ${expected.length} selected rows`,
      ).toHaveCount(expected.length, { timeout: ASSERT_TIMEOUT_MS });
      await expect(async () => {
        const actual = (
          await rowNames(page,
            `${rowsSelector} .row--selected`,
          )
        ).sort((left, right) => left.localeCompare(right));
        expect(
          actual,
          "selected membership must come from the refreshed core window",
        ).toEqual(expected);
      }).toPass({ timeout: ASSERT_TIMEOUT_MS });
    }

    await modifierClick(first, true, false);
    await assertProjection(first, [first]);

    await modifierClick(last, true, false);
    await assertProjection(last, [first, last]);

    await modifierClick(middle, false, true);
    await assertProjection(middle, [middle, last]);

    await modifierClick(first, true, true);
    await assertProjection(first, names);

    // Create a second tab through the shipped chord, then discover opaque ids
    // and active/background state from native button attributes rather than
    // relying on render order or path labels (both tabs intentionally share a path).
    await page.keyboard.press("Control+T");
    const tabLabels = page.locator(`${paneSelector} button[data-tab-id]`);
    await expect(
      tabLabels,
      "Ctrl+T did not project two tab label buttons",
    ).toHaveCount(2, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    const labels = await tabLabels.all();
    // The plugin socket supports one in-flight request resolver. Keep these
    // reads sequential so one response cannot steal another's resolver.
    const observed: Array<{ id: string | null; current: string | null }> = [];
    for (const label of labels) {
      observed.push({
        id: await label.getAttribute("data-tab-id"),
        current: await label.getAttribute("aria-current"),
      });
    }
    const ids = observed.map(({ id }) => id);
    expect(
      ids.every((id) => id !== null),
      "every tab label must expose an opaque id",
    ).toBe(true);
    expect(
      new Set(ids).size,
      "the two tab labels must expose distinct opaque ids",
    ).toBe(2);
    expect(
      observed.filter(({ current }) => current === "page"),
      "exactly one tab must be current before switching panes",
    ).toHaveLength(1);
    const current = observed.find(({ current }) => current === "page");
    expect(
      current,
      "one native tab label must be identifiable as current",
    ).toBeDefined();
    const closeTargetId = current!.id;
    expect(
      closeTargetId,
      "the current tab label must expose its opaque id",
    ).not.toBeNull();
    const background = observed.find(({ current }) => current !== "page");
    expect(
      background,
      "one native tab label must be identifiable as background",
    ).toBeDefined();
    const backgroundId = background!.id;
    expect(
      backgroundId,
      "the background tab label must expose its opaque id",
    ).not.toBeNull();

    await page.keyboard.press("Tab");
    await expect(
      page.locator(`.pane[data-side="${otherSide}"][data-active="true"]`),
      `Tab did not make the ${otherSide} pane active before direct tab activation`,
    ).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });

    const backgroundLabel = page.locator(
      `${paneSelector} button[data-tab-id="${backgroundId}"]`,
    );
    await backgroundLabel.click();

    await expect(
      backgroundLabel,
      `clicking opaque tab ${backgroundId} did not make it current`,
    ).toHaveAttribute("aria-current", "page", { timeout: ASSERT_TIMEOUT_MS });
    await expect(
      page.locator(`${paneSelector}[data-active="true"]`),
      `activating opaque tab ${backgroundId} did not reactivate its ${owningSide} pane`,
    ).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });

    // The tab that was current before opaque activation is now the background
    // close target. Find its native close sibling through the wrapper carrying
    // that opaque label id; neither render order nor the shared path identifies it.
    const closeTargetLabel = page.locator(
      `${paneSelector} button[data-tab-id="${closeTargetId}"]`,
    );
    const closeTargetTab = page.locator(
      `${paneSelector} .tabstrip__tab:has(button[data-tab-id="${closeTargetId}"])`,
    );
    await expect(
      closeTargetTab,
      `opaque background tab ${closeTargetId} did not have one wrapper`,
    ).toHaveCount(1, { timeout: ASSERT_TIMEOUT_MS });
    await closeTargetTab.locator(".tabstrip__close").click();

    // Keep observations sequential: the plugin transport has one in-flight
    // resolver. Closing the background tab must not activate it or close the
    // current tab, and it must leave exactly the same pane active.
    await expect(
      closeTargetLabel,
      `native close did not remove background tab ${closeTargetId}`,
    ).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect(
      backgroundLabel,
      `closing background tab ${closeTargetId} changed current tab ${backgroundId}`,
    ).toHaveAttribute("aria-current", "page", { timeout: ASSERT_TIMEOUT_MS });
    await expect(
      page.locator(`.pane[data-active="true"]`),
      "background close changed the number of active panes",
    ).toHaveCount(1, { timeout: ASSERT_TIMEOUT_MS });
    await expect(
      page.locator(`${paneSelector}[data-active="true"]`),
      `background close moved activation away from the ${owningSide} pane`,
    ).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  });

  test("pointer and keyboard resize persist through the isolated settings store", async ({
    tauriPage,
  }) => {
    test.setTimeout(150_000);
    if (!desktop) {
      throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    }

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: 30_000 },
    );
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    const separatorSelector =
      '[role="separator"][aria-label="Resize file panes"]';
    const separator = page.locator(separatorSelector);
    await expect(separator).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });

    // Read every bound from the native accessibility surface at runtime. The
    // target deliberately differs from both the current value and each bound.
    const orientation = await separator.getAttribute("aria-orientation");
    const min = Number(await separator.getAttribute("aria-valuemin"));
    const max = Number(await separator.getAttribute("aria-valuemax"));
    const initial = Number(await separator.getAttribute("aria-valuenow"));
    expect(orientation).toBe("vertical");
    expect(Number.isFinite(min) && Number.isFinite(max) && min < max).toBe(
      true,
    );
    expect(initial).toBeGreaterThanOrEqual(min);
    expect(initial).toBeLessThanOrEqual(max);
    const pointerTarget = Math.min(
      max - 1,
      initial + Math.max(2, Math.floor((max - initial) * 0.6)),
    );
    expect(pointerTarget).toBeGreaterThan(initial);
    expect(pointerTarget).toBeLessThan(max);

    const before = (await page.evaluate(`(() => {
      const left = document.querySelector('[data-testid="pane-left"]');
      const right = document.querySelector('[data-testid="pane-right"]');
      if (!(left instanceof HTMLElement) || !(right instanceof HTMLElement)) {
        throw new Error('pane geometry unavailable before splitter drag');
      }
      return {
        left: left.getBoundingClientRect().width,
        right: right.getBoundingClientRect().width,
      };
    })()`)) as { left: number; right: number };

    // tauri-playwright currently synthesizes MouseEvent for its mouse API, so
    // the real webview dispatches production PointerEvents here. Synthetic
    // pointer ids are not browser-active: only this separator gets the three
    // pointer-capture methods shimmed for the duration of the gesture.
    await page.evaluate(`(() => {
      const separator = document.querySelector(${JSON.stringify(separatorSelector)});
      if (!(separator instanceof HTMLElement) || !separator.parentElement) {
        throw new Error('native pane separator or parent missing');
      }
      const pointerId = 73;
      const captured = new Set();
      Object.defineProperties(separator, {
        setPointerCapture: { configurable: true, value: (id) => captured.add(id) },
        hasPointerCapture: { configurable: true, value: (id) => captured.has(id) },
        releasePointerCapture: { configurable: true, value: (id) => captured.delete(id) },
      });
      try {
        const rect = separator.parentElement.getBoundingClientRect();
        const startX = separator.getBoundingClientRect().left +
          separator.getBoundingClientRect().width / 2;
        const targetX = rect.left + rect.width * ${pointerTarget} / 100;
        const dispatch = (type, clientX) => separator.dispatchEvent(
          new PointerEvent(type, {
            bubbles: true,
            cancelable: true,
            button: 0,
            buttons: type === 'pointerup' ? 0 : 1,
            clientX,
            pointerId,
            pointerType: 'mouse',
          }),
        );
        dispatch('pointerdown', startX);
        dispatch('pointermove', targetX);
        dispatch('pointerup', targetX);
      } finally {
        delete separator.setPointerCapture;
        delete separator.hasPointerCapture;
        delete separator.releasePointerCapture;
      }
    })()`);

    await expect(async () => {
      expect(Number(await separator.getAttribute("aria-valuenow"))).toBe(
        pointerTarget,
      );
    }).toPass({ timeout: ASSERT_TIMEOUT_MS });
    const afterPointer = (await page.evaluate(`(() => ({
      left: document.querySelector('[data-testid="pane-left"]').getBoundingClientRect().width,
      right: document.querySelector('[data-testid="pane-right"]').getBoundingClientRect().width,
    }))()`)) as { left: number; right: number };
    expect(afterPointer.left).toBeGreaterThan(before.left);
    expect(afterPointer.right).toBeLessThan(before.right);

    const pointerSetting = `pane_split_percent = ${pointerTarget}`;
    await expect
      .poll(
        async () => {
          try {
            const settings = await readFile(
              desktop!.fixture.settingsFile,
              "utf8",
            );
            return settings.split(/\r?\n/).includes(pointerSetting);
          } catch {
            return false;
          }
        },
        { timeout: ASSERT_TIMEOUT_MS },
      )
      .toBe(true);
    expect(
      await page.locator('[data-pane-split-status="error"]').count(),
      "pointer completion must persist without a pane-layout error",
    ).toBe(0);

    await page.evaluate(`(() => {
      const separator = document.querySelector(${JSON.stringify(separatorSelector)});
      if (!(separator instanceof HTMLElement)) throw new Error('separator missing');
      separator.focus();
    })()`);
    await expect(separator).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
    const key = pointerTarget < max ? "ArrowRight" : "ArrowLeft";
    await page.keyboard.press(key);
    let keyboardValue = pointerTarget;
    await expect(async () => {
      keyboardValue = Number(await separator.getAttribute("aria-valuenow"));
      if (key === "ArrowRight") {
        expect(keyboardValue).toBeGreaterThan(pointerTarget);
      } else {
        expect(keyboardValue).toBeLessThan(pointerTarget);
      }
      expect(keyboardValue).toBeGreaterThanOrEqual(min);
      expect(keyboardValue).toBeLessThanOrEqual(max);
    }).toPass({ timeout: ASSERT_TIMEOUT_MS });

    const expectedSetting = `pane_split_percent = ${keyboardValue}`;
    await expect
      .poll(
        async () => {
          try {
            const settings = await readFile(
              desktop!.fixture.settingsFile,
              "utf8",
            );
            return settings.split(/\r?\n/).includes(expectedSetting);
          } catch {
            return false;
          }
        },
        { timeout: ASSERT_TIMEOUT_MS },
      )
      .toBe(true);
    expect(
      await page.locator('[data-pane-split-status="error"]').count(),
      "successful persistence must not surface a pane-layout error",
    ).toBe(0);

    // Geometry-only input must leave both projected panes and their stable
    // row/tab controls present and usable.
    for (const side of ["left", "right"] as const) {
      await expect(page.locator(`[data-testid="pane-${side}"]`)).toBeVisible({
        timeout: ASSERT_TIMEOUT_MS,
      });
      expect(
        await page.locator(`[data-testid="pane-${side}-rows"] .row`).count(),
      ).toBeGreaterThanOrEqual(desktop.fixture.entryNames.length);
      expect(
        await page
          .locator(`.pane[data-side="${side}"] button[data-tab-id]`)
          .count(),
      ).toBeGreaterThan(0);
    }

    persistedSplitPercent = keyboardValue;
    const fixture = desktop.fixture;
    const oldProcess = desktop.process;
    await stopDesktop(oldProcess);
    desktop = undefined;
    desktop = await startDesktopWithFixture(fixture, ATTACH_TIMEOUT_MS);
  });

  test("restart restores the persisted splitter before further input", async ({
    tauriPage,
  }) => {
    test.setTimeout(150_000);
    if (!desktop || persistedSplitPercent === undefined) {
      throw new Error("the serial resize/restart setup did not complete");
    }

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: 30_000 },
    );
    const html = await page.content();
    expect(
      html.includes(PLACEHOLDER_MARKER),
      `webview still shows the missing-frontend placeholder (${PLACEHOLDER_MARKER})`,
    ).toBe(false);
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    const separator = page.locator(
      '[role="separator"][aria-label="Resize file panes"]',
    );
    await expect(separator).toHaveAttribute(
      "aria-valuenow",
      String(persistedSplitPercent),
      { timeout: ASSERT_TIMEOUT_MS },
    );

    const geometry = (await page.evaluate(`(() => {
      const panes = document.querySelector('.panes');
      const separator = document.querySelector('[role="separator"][aria-label="Resize file panes"]');
      const left = document.querySelector('[data-testid="pane-left"]');
      const right = document.querySelector('[data-testid="pane-right"]');
      if (![panes, separator, left, right].every((node) => node instanceof HTMLElement)) {
        throw new Error('restored pane geometry unavailable');
      }
      return {
        parent: panes.getBoundingClientRect().width,
        separator: separator.getBoundingClientRect().width,
        left: left.getBoundingClientRect().width,
        right: right.getBoundingClientRect().width,
      };
    })()`)) as {
      parent: number;
      separator: number;
      left: number;
      right: number;
    };
    const expectedLeft =
      (geometry.parent * persistedSplitPercent) / 100 - geometry.separator / 2;
    const tolerance = Math.max(2, geometry.parent / 500);
    expect(Math.abs(geometry.left - expectedLeft)).toBeLessThanOrEqual(
      tolerance,
    );
    expect(
      Math.abs(
        geometry.left + geometry.separator + geometry.right - geometry.parent,
      ),
    ).toBeLessThanOrEqual(tolerance);
    expect(await page.locator('[data-pane-split-status="error"]').count()).toBe(
      0,
    );
  });
});
