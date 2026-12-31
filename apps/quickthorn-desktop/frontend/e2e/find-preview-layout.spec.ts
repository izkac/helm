/**
 * Expanded Find, F12 and layouts, in the real product (workspace-find-redesign
 * task 7.8).
 *
 * - F12 F3 text context: the preview shows the highlighted hit only — its
 *   path, the matched line, the match marked — follows the cursor without ever
 *   showing another hit's text after quick cursor moves, says so when the file
 *   changed since the search, and a first Escape closes only the preview.
 * - Layouts: at the window sizes a user can reach (1280x800, 1024x768 and the
 *   900x480 minimum, through the window manager) and with enlarged text, the
 *   title, Close, status and Search action are fully visible and the results
 *   are usable; the result actions can be brought into view.
 *
 * Spec: openspec/changes/workspace-find-redesign `desktop-find` ("Find criteria
 * cannot collapse the results viewport", results context/preview) and FIND.md
 * F12 / "Cover … 1280×800 and 1024×768, narrow splits, enlarged text".
 *
 * Linux / WebKitGTK only, like every native spec here (see e2e/README.md); the
 * window is resized with wmctrl (helpers/operations.ts `resizeDesktopWindow`),
 * text is enlarged with the root font size like operations-visual.spec.ts.
 * The same scenarios were driven on Windows / WebView2 by
 * design/workspace-refresh/evidence/workspace-find-redesign/native-acceptance/,
 * whose record lists the one layout defect that drive found (result actions at
 * 200% text); the last test below encodes it and stays red until it is fixed.
 */
import { readFile, writeFile } from "node:fs/promises";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  ASSERT_TIMEOUT_MS,
  ATTACH_TIMEOUT_MS,
  attachMainWindow,
  createFindFixture,
  FindDriver,
  GUIDE_NEEDLE_LINE,
  NEEDLE_UNDER_ROOT,
  TXT_UNDER_ROOT,
  type FindFixture,
  type LayoutReach,
} from "./helpers/find.ts";
import { nativeKeyInput } from "./helpers/nativeInput.ts";
import { CHILD_ENV, resizeDesktopWindow } from "./helpers/operations.ts";
import { expect, test } from "./fixtures.ts";

let desktop: RunningDesktop | undefined;
let fixture: FindFixture;

test.beforeAll(async () => {
  fixture = await createFindFixture();
  desktop = await startDesktopWithFixture(fixture, ATTACH_TIMEOUT_MS, CHILD_ENV);
});

test.afterAll(async () => {
  if (desktop) {
    await stopDesktop(desktop.process);
    desktop = undefined;
  }
});

const EVERYDAY = ["title", "close", "status", "search"] as const;
const RESULT_ACTIONS = ["preview", "copyPath", "showInPane", "jump", "pagePrev", "pageNext"] as const;

function notFullyVisible(reach: LayoutReach, names: readonly string[]): string[] {
  return names.filter((name) => (reach.visibleNow[name] ?? 0) < 98);
}

function unreachable(reach: LayoutReach, names: readonly string[]): string[] {
  return names.filter((name) => reach.reachable[name] !== true);
}

test.describe("expanded find: text context (F12) and layouts", () => {
  test.use({ mode: "tauri" });
  test.describe.configure({ mode: "serial" });

  test("F12: the preview is scoped to the highlighted hit, flags a changed file, and Escape closes it first", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const find = new FindDriver(await attachMainWindow(tauriPage));

    await find.open();
    await find.reset();
    await find.search({ name: "", content: "needle", root: fixture.root });
    const hits = await find.hits();
    expect(hits, "the needle's text files").toHaveLength(NEEDLE_UNDER_ROOT.length);
    const guide = hits.findIndex((path) => path.endsWith("docs/guide.txt"));
    expect(guide, "docs/guide.txt is a hit").toBeGreaterThanOrEqual(0);

    await test.step("F3 shows the matched line of the highlighted hit, marked, with focus staying on the rows", async () => {
      await find.tid(`find-hit-${guide}`).click();
      await find.tid("find-results").focus();
      await find.page.keyboard.press("F3");
      await expect(find.tid("find-preview-lines")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      expect(await find.text("find-preview-location")).toMatch(new RegExp(`^Line ${GUIDE_NEEDLE_LINE},`));
      expect(await find.text("find-preview-path"), "the full path of the hit").toBe(hits[guide]);
      const mark = (await find.page.evaluate(
        `document.querySelector('[data-testid="find-preview"] mark')?.textContent ?? ""`,
      )) as string;
      expect(mark).toBe("needle");
      expect(await find.activeTestId(), "focus stays on the rows").toBe("find-results");
    });

    await test.step("quick cursor moves settle on the highlighted hit's text only", async () => {
      for (const key of ["ArrowDown", "ArrowDown", "ArrowUp", "ArrowDown", "ArrowDown"]) {
        await find.page.keyboard.press(key);
      }
      await find.page.waitForFunction(
        `document.querySelector('[data-testid="find-results"] [aria-selected="true"]') != null`,
        ASSERT_TIMEOUT_MS,
      );
      const cursor = (await find.page.evaluate(
        `document.querySelector('[data-testid="find-results"] [aria-selected="true"]')?.getAttribute("data-testid") ?? ""`,
      )) as string;
      const index = Number(cursor.replace("find-hit-", ""));
      expect(index, "the cursor moved").not.toBe(guide);
      await expect
        .poll(() => find.text("find-preview-path"), { timeout: ASSERT_TIMEOUT_MS })
        .toBe(hits[index]);

      await test.step("a file that changed since the search is flagged, not passed off as what matched", async () => {
        const changed = hits[index]!;
        await writeFile(changed, "rewritten after the search\nno longer what matched\n");
        await find.page.keyboard.press("F3");
        await find.page.keyboard.press("F3");
        await expect(find.tid("find-preview-changed")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
        expect(await readFile(changed, "utf8"), "the file really changed on disk").toContain("rewritten");
      });
    });

    await test.step("the first Escape closes only the preview, the second the dialog", async () => {
      await nativeKeyInput({ key: "Escape" });
      await expect(find.tid("find-preview")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
      await expect(find.tid("find-overlay")).toHaveCount(1);
      expect(await find.activeTestId(), "focus returns to the rows").toBe("find-results");
      await find.page.keyboard.press("Escape");
      await expect(find.tid("find-overlay")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    });
  });

  test("layouts: at every reachable window size the title, Close, status and Search stay visible and results are usable", async ({ tauriPage }) => {
    test.setTimeout(240_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const page = await attachMainWindow(tauriPage);
    const find = new FindDriver(page);

    const layouts: Array<[label: string, width: number, height: number, text: string]> = [
      ["1280x800", 1280, 800, ""],
      ["1024x768", 1024, 768, ""],
      ["900x480 (the window minimum)", 900, 480, ""],
      ["1024x768 at 150% text", 1024, 768, "150%"],
      ["900x700 at 150% text", 900, 700, "150%"],
    ];
    for (const [label, width, height, text] of layouts) {
      await test.step(label, async () => {
        expect(
          await resizeDesktopWindow(page, desktop!.process.pid!, width, height),
          `the window manager could not size the window to ${width}x${height}`,
        ).toBe(true);
        await page.evaluate(`document.documentElement.style.fontSize = ${JSON.stringify(text)}`);
        await find.open();
        // The last size may have left Results as the one column on show.
        if (await page.locator("#find-view-criteria").isVisible()) await page.locator("#find-view-criteria").click();
        await find.reset();
        await find.search({ name: "*.txt", root: fixture.root });
        // Below ~900px of dialog the layout shows one column at a time: open Results.
        if (await page.locator("#find-view-results").isVisible()) await page.locator("#find-view-results").click();
        const reach = await find.reach();
        expect(notFullyVisible(reach, EVERYDAY), `${label}: title/Close/status/Search`).toEqual([]);
        expect(reach.dialogFits, `${label}: the dialog fits the window (${reach.dialog.join("x")})`).toBe(true);
        expect(reach.dialogScrollsSideways, `${label}: the dialog does not scroll sideways`).toBe(false);
        expect(unreachable(reach, RESULT_ACTIONS), `${label}: result actions can be brought into view`).toEqual([]);
        expect(await find.rowCount(), `${label}: every hit is a row`).toBe(TXT_UNDER_ROOT.length);
        const resultsHeight = (await page.evaluate(`(() => {
          const list = document.querySelector('[data-testid="find-results"]');
          if (!(list instanceof HTMLElement)) return 0;
          let { top, bottom } = list.getBoundingClientRect();
          for (let el = list.parentElement; el; el = el.parentElement) {
            const style = getComputedStyle(el);
            if (/(auto|scroll|hidden)/.test(style.overflowY)) {
              const r = el.getBoundingClientRect();
              top = Math.max(top, r.top);
              bottom = Math.min(bottom, r.bottom);
            }
          }
          return Math.max(0, Math.min(bottom, innerHeight) - Math.max(top, 0));
        })()`)) as number;
        expect(resultsHeight, `${label}: results are usable`).toBeGreaterThanOrEqual(height < 600 ? 40 : 60);

        // Criteria (narrow layouts) and Advanced keep the everyday controls visible too.
        if (await page.locator("#find-view-criteria").isVisible()) await page.locator("#find-view-criteria").click();
        await find.goto("advanced");
        expect(notFullyVisible(await find.reach(), EVERYDAY), `${label}: Advanced`).toEqual([]);
        await find.goto("search");
        await find.close();
      });
    }
    await page.evaluate(`document.documentElement.style.fontSize = ""`);
    await resizeDesktopWindow(page, desktop.process.pid!, 1280, 800);
  });

  // KF6, fixed (native-acceptance/README.md): with the root font size at 200%
  // the right-aligned result actions row used to spill past its start, where
  // Preview could not be reached. Now Jump stays in place and Preview / Copy
  // path / Show in pane scroll sideways in their own group, and the toolbar
  // (with the pager) wraps; every action can be brought fully into view,
  // Preview included, at 1280x800 and 900x700.
  test("layouts: at 200% text every result action can be brought into view", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const page = await attachMainWindow(tauriPage);
    const find = new FindDriver(page);

    for (const [width, height] of [
      [1280, 800],
      [900, 700],
    ] as const) {
      expect(await resizeDesktopWindow(page, desktop.process.pid!, width, height)).toBe(true);
      await page.evaluate(`document.documentElement.style.fontSize = "200%"`);
      await find.open();
      if (await page.locator("#find-view-criteria").isVisible()) await page.locator("#find-view-criteria").click();
      await find.reset();
      await find.search({ name: "*.txt", root: fixture.root });
      if (await page.locator("#find-view-results").isVisible()) await page.locator("#find-view-results").click();
      const reach = await find.reach();
      expect(notFullyVisible(reach, EVERYDAY), `${width}x${height} at 200%: title/Close/status/Search`).toEqual([]);
      expect(reach.reachable.preview, `${width}x${height} at 200%: Preview can be brought into view`).toBe(true);
      expect(unreachable(reach, RESULT_ACTIONS), `${width}x${height} at 200%: result actions`).toEqual([]);
      expect(reach.dialogScrollsSideways, `${width}x${height} at 200%: the dialog does not scroll sideways`).toBe(false);
      await find.close();
    }
    await page.evaluate(`document.documentElement.style.fontSize = ""`);
    await resizeDesktopWindow(page, desktop.process.pid!, 1280, 800);
  });
});
