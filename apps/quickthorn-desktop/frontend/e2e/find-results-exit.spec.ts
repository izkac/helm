/**
 * Find dialog Advanced vs. results, and the fed pane's exit — the two gaps
 * the user's screenshots show (workspace-find-redesign task 1.2).
 *
 * Spec: openspec/changes/workspace-find-redesign `desktop-find`
 * ("Find criteria cannot collapse the results viewport", "Desktop results
 * have a direct pane-local exit") and `find-files` ("Find results can be
 * closed for one tab without navigation").
 *
 * Written RED against the pre-redesign binary, where it reproduces both
 * gaps: opening Advanced grows the one criteria form above the results and
 * pushes the result list out of the dialog's visible area, and a fed pane
 * offers no Close results control (breadcrumbs were the only way out).
 *
 * Controls are found by role and accessible name, falling back to the
 * pre-redesign controls only where the old dialog had an equivalent (the
 * Advanced disclosure toggle, the Feed to listbox button), so the same spec
 * measures the old binary and accepts the redesigned one. Domain state is
 * read through the real `run_query` bridge, not inferred from markup.
 *
 * Linux/WebKitGTK only, like every native spec here (see e2e/README.md).
 */
import { startDesktop, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { rowNames } from "./helpers/rowNames.ts";
import { expect, test } from "./fixtures.ts";

const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ATTACH_TIMEOUT_MS = 45_000;
const ASSERT_TIMEOUT_MS = 30_000;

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

test.describe("desktop find: Advanced keeps results, fed pane closes results", () => {
  test.use({ mode: "tauri" });

  test("Advanced never squeezes results out; Close results restores the folder", async ({
    tauriPage,
  }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const fixture = desktop.fixture;

    const page = await tauriPage.waitForWindow(
      (w) => w.label === "main" || w.visible,
      { timeout: 60_000 },
    );
    expect((await page.content()).includes(PLACEHOLDER_MARKER)).toBe(false);
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    const dom = (expression: string) => page.evaluate(expression);
    const query = (q: unknown) =>
      dom(`window.__TAURI_INTERNALS__.invoke("run_query", {query: ${JSON.stringify(q)}})`) as Promise<any>;
    /** Click the first element matching `selector` whose accessible name matches `name`. */
    const clickNamed = (selector: string, name: RegExp, root = "document") =>
      dom(`(() => {
        const scope = ${root};
        const re = new RegExp(${JSON.stringify(name.source)}, ${JSON.stringify(name.flags)});
        const el = Array.from(scope?.querySelectorAll(${JSON.stringify(selector)}) ?? []).find((c) =>
          re.test((c.getAttribute("aria-label") ?? c.textContent ?? "").trim()));
        if (!(el instanceof HTMLElement)) return false;
        el.click();
        return true;
      })()`) as Promise<boolean>;
    /** Height of the results list actually visible inside its scrolling ancestors. */
    const visibleResultsHeight = () =>
      dom(`(() => {
        const list = document.querySelector('[data-testid="find-results"]');
        if (!(list instanceof HTMLElement) || list.offsetParent === null) return 0;
        let { top, bottom } = list.getBoundingClientRect();
        for (let el = list.parentElement; el; el = el.parentElement) {
          const style = getComputedStyle(el);
          if (/(auto|scroll|hidden)/.test(style.overflowY)) {
            const r = el.getBoundingClientRect();
            top = Math.max(top, r.top);
            bottom = Math.min(bottom, r.bottom);
          }
        }
        top = Math.max(top, 0);
        bottom = Math.min(bottom, window.innerHeight);
        return Math.max(0, bottom - top);
      })()`) as Promise<number>;
    const highlightedHit = () =>
      dom(`document.querySelector('[data-testid="find-results"] [aria-selected="true"]')?.getAttribute("data-testid") ?? null`);

    const side = (await page.getAttribute('.pane[data-active="true"]', "data-side")) as "left" | "right";
    expect(side).toMatch(/^(left|right)$/);
    const paneSelector = `[data-testid="pane-${side}"]`;
    const rowsSelector = `[data-testid="pane-${side}-rows"] .row:not(.row--parent)`;
    await expect(page.locator(rowsSelector)).toHaveCount(fixture.entryNames.length, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    const workspaceBefore = (await query("Workspace")).Workspace;
    const paneBefore = workspaceBefore[side];
    const tabBefore = paneBefore.tabs.find((t: any) => t.tab === paneBefore.active_tab);
    const namesBefore = await rowNames(page, rowsSelector);

    await test.step("search lists every fixture file", async () => {
      await page.keyboard.press("Alt+F7");
      await expect(page.locator('[data-testid="find-overlay"]')).toBeVisible({ timeout: 15_000 });
      await page.locator('[data-testid="find-name-input"]').fill("*.txt");
      await page.click('[data-testid="find-start"]');
      await expect(page.locator('[data-testid="find-results"]')).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      await expect
        .poll(async () => (await query({ Find: { offset: 0, len: 0 } })).Find.window.total, {
          timeout: ASSERT_TIMEOUT_MS,
        })
        .toBe(fixture.entryNames.length);
    });

    await test.step("opening Advanced cannot take the results' space", async () => {
      await expect.poll(visibleResultsHeight, { timeout: ASSERT_TIMEOUT_MS }).toBeGreaterThan(0);
      const heightBefore = await visibleResultsHeight();
      const hitBefore = await highlightedHit();
      expect(
        hitBefore,
        "a hit must be highlighted before Advanced opens, or the survival check below proves nothing",
      ).not.toBeNull();

      const tabbed = await clickNamed('[role="tab"]', /^Advanced\b/);
      if (!tabbed) {
        // Pre-redesign dialog: Advanced is a disclosure inside the criteria form.
        await page.click('[data-testid="find-advanced-toggle"]');
      }
      await expect(page.locator('[data-testid="find-size-min"]')).toBeVisible({ timeout: 10_000 });
      await expect(
        page.locator('[data-testid="find-start"]'),
        "the shared Search/Stop action stays reachable on Advanced",
      ).toBeVisible();
      if (tabbed) {
        expect(await clickNamed('[role="tab"]', /^Search\b/), "Search tab").toBe(true);
      }

      const heightAfter = await visibleResultsHeight();
      expect(
        heightAfter,
        `Advanced shrank the visible results from ${heightBefore}px to ${heightAfter}px`,
      ).toBeGreaterThanOrEqual(heightBefore - 1);
      expect(await highlightedHit(), "the highlighted hit survives Advanced").toBe(hitBefore);
    });

    await test.step("Show in pane feeds the active pane", async () => {
      const fed =
        (await clickNamed("button", /^Show in pane$/)) ||
        (await clickNamed('[data-testid="find-feed"]', /./));
      expect(fed, "no Show in pane / Feed to listbox control").toBe(true);
      await expect(page.locator('[data-testid="find-overlay"]')).toHaveCount(0, { timeout: 15_000 });
      await expect
        .poll(async () => (await query({ PaneChrome: { tab: tabBefore.tab } })).PaneChrome.listing_kind, {
          timeout: ASSERT_TIMEOUT_MS,
        })
        .toBe("find_results");
    });

    await test.step("the fed pane's Close results returns to the same folder", async () => {
      const closed = await clickNamed(
        "button",
        /^Close (find )?results$/i,
        `document.querySelector(${JSON.stringify(paneSelector)})`,
      );
      expect(closed, "the fed pane has no Close results control").toBe(true);

      await expect
        .poll(async () => (await query({ PaneChrome: { tab: tabBefore.tab } })).PaneChrome.listing_kind, {
          timeout: ASSERT_TIMEOUT_MS,
        })
        .toBe("directory");
      await expect.poll(() => rowNames(page, rowsSelector), { timeout: ASSERT_TIMEOUT_MS }).toEqual(namesBefore);

      const workspaceAfter = (await query("Workspace")).Workspace;
      const paneAfter = workspaceAfter[side];
      expect(workspaceAfter.active_side, "closing results keeps pane focus").toBe(workspaceBefore.active_side);
      expect(paneAfter.active_tab, "the same tab is shown — not closed or replaced").toBe(tabBefore.tab);
      expect(paneAfter.tabs.map((t: any) => t.tab)).toEqual(paneBefore.tabs.map((t: any) => t.tab));
      expect(paneAfter.tabs.find((t: any) => t.tab === tabBefore.tab)?.path).toBe(tabBefore.path);

      const search = (await query({ Find: { offset: 0, len: 0 } })).Find;
      expect(search.window.total, "the shared search is still queryable").toBe(fixture.entryNames.length);
    });
  });
});
