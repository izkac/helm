import { readFile } from "node:fs/promises";
import { join, resolve } from "node:path";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { createLivePaneChromeFixture, type LivePaneChromeFixture } from "./helpers/fixture.ts";
import { expect, test } from "./fixtures.ts";

/**
 * The product assertion behind desktop-shell's "Toolbar action follows active
 * context" scenario, and the thing deferral `02-2-toolbar-routing` was opened
 * to owe.
 *
 * The toolbar is one global strip above two panes. Nothing in its markup says
 * which pane it acts on — that is resolved at click time from core's active
 * side (`toolbar/toolbarActivation.ts`, `toolbarPaneDispatch.ts`). The unit
 * tests around that resolution mock the dispatch, so they prove the model
 * picks a side; they cannot prove the command lands in that side's directory.
 *
 * This does, through the toolbar's Favorites (which took New folder's slot on
 * 2026-09-29; New folder stays on F7). The two panes are pointed at DIFFERENT
 * directories first — right inside `nested-place`, left still at the root — so
 * "the focused pane's folder" and "the other pane's folder" are
 * distinguishable. A toolbar that resolved the wrong pane, or that captured a
 * pane at render time instead of at click time, saves the root instead of
 * `nested-place`, or opens the entry in the wrong pane, and fails here.
 *
 * The assertions are the hotlist store's real contents on disk and the pane's
 * real location after navigation. Neither is a DOM-only reading, and neither
 * can pass against a stub.
 */

const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ASSERT_TIMEOUT_MS = 20_000;
const WINDOW_TIMEOUT_MS = 60_000;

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

/**
 * Decode this fixture's serialized v2 local text targets independently of the
 * running app's cache. This is deliberately a strict fixture projection, not
 * a general TOML parser. A missing file is an empty hotlist.
 */
async function savedHotlistPaths(): Promise<string[]> {
  let text: string;
  try {
    text = await readFile(join(fixture!.isolation, "hotlist.toml"), "utf8");
  } catch {
    return [];
  }
  expect(/^\s*version\s*=\s*2\s*$/m.test(text), "the actual disk document must be v2").toBe(true);
  return text.split(/^\s*\[\[favorite\]\]\s*$/m).slice(1).map(block => {
    const targetStart = block.indexOf("[favorite.target]");
    expect(targetStart).toBeGreaterThanOrEqual(0);
    const target = block.slice(targetStart);
    const kinds = [...target.matchAll(/^\s*kind\s*=\s*"([^"]+)"\s*$/gm)].map(match => match[1]);
    expect(kinds[0]).toBe("local");
    expect(kinds.slice(1).every(kind => kind === "text")).toBe(true);
    const segments = [...target.matchAll(/^\s*value\s*=\s*("(?:[^"\\]|\\.)*"|'[^']*')\s*$/gm)].map(match =>
      match[1]!.startsWith('"') ? JSON.parse(match[1]!) as string : match[1]!.slice(1, -1),
    );
    expect(segments.length).toBeGreaterThan(0);
    expect(segments).toHaveLength(kinds.length - 1);
    return resolve("/", ...segments);
  });
}

test.describe("toolbar actions follow the active pane in the real product", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("Favorites saves the focused pane's folder, not the other one", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop || !fixture) throw new Error("quickthorn-desktop fixture did not start");

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );
    expect((await page.content()).includes(PLACEHOLDER_MARKER)).toBe(false);
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    const rightRow = (name: string) =>
      page
        .getByTestId("pane-right-rows")
        .locator(`.row[aria-label=${JSON.stringify(name)}]`)
        .first();

    // Focus the RIGHT pane and take it somewhere the left pane is not.
    // One dblclick, not a click then a dblclick — the pair lands as a triple
    // click and the navigation never fires.
    await expect(rightRow("nested-place")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await rightRow("nested-place").dblclick();
    await expect(
      page.locator('.pane[data-side="right"] [data-testid="pane-right-breadcrumbs"]'),
      "the right pane must be inside nested-place before the toolbar acts",
    ).toContainText("nested-place", { timeout: ASSERT_TIMEOUT_MS });
    await expect(
      page.locator('.pane[data-side="left"] [data-testid="pane-left-breadcrumbs"]'),
      "the left pane must NOT have followed — the two paths are what makes this test meaningful",
    ).not.toContainText("nested-place", { timeout: ASSERT_TIMEOUT_MS });
    await expect(
      page.locator('.pane[data-side="right"]'),
      "the right pane must be the active one when the toolbar is clicked",
    ).toHaveAttribute("data-active", "true", { timeout: ASSERT_TIMEOUT_MS });
    expect(await savedHotlistPaths(), "the fixture must start with an empty hotlist").toEqual([]);

    await page.getByTestId("toolbar-hotlist-go").click();
    const hotlist = page.getByTestId("favorites-picker");
    await expect(hotlist, "the toolbar must open the shared Favorites picker").toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await page.waitForSelector('[data-testid="favorites-search"]:not(:disabled)', ASSERT_TIMEOUT_MS);
    const addCurrent = hotlist.locator(".favorites-picker__actions > button.shell-overlay__btn:not([aria-expanded])");
    await expect(addCurrent).toHaveCount(1);
    await expect(addCurrent).toHaveText("Add current folder");
    await expect(addCurrent).toBeEnabled({ timeout: ASSERT_TIMEOUT_MS });
    await addCurrent.click();
    await expect(hotlist.locator('[role="option"]')).toHaveCount(1, { timeout: ASSERT_TIMEOUT_MS });

    // The assertion that matters: what core wrote to the store on disk.
    await expect
      .poll(savedHotlistPaths, {
        message: `Add current must save the focused right pane (${fixture.nestedDir}), not the left (${fixture.root})`,
        timeout: ASSERT_TIMEOUT_MS,
      })
      .toEqual([fixture.nestedDir]);

    await page.keyboard.press("Escape");
    await expect(hotlist).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
  });

  /**
   * The mirror, and the reason this file discriminates at all.
   *
   * `hotlist.go` does NOT travel with a pane: `dispatchToolbarCommand`
   * (`toolbar/toolbarPaneDispatch.ts`) special-cases only `panel.drive_menu`
   * and sends everything else through `routeShellActivation(id)`, which opens
   * the picker; the picker's Add/Go then execute without a pane argument, so
   * core resolves the active side itself. Breaking the frontend's
   * `resolveActiveSide` therefore does not move this command, and a
   * single-direction test would pass no matter which pane core picked, as
   * long as the two panes' paths happened to line up with the assertion.
   *
   * Opening the saved entry from the OTHER pane fixes that: the right pane is
   * already in `nested-place`, so only a Go that lands in the focused LEFT
   * pane moves anything — any implementation that ignores the active side
   * (hardcoded, captured at render, or reading a stale snapshot) fails one of
   * the two tests.
   */
  test("the same button opens the saved folder in the left pane when the left pane is focused", async ({
    tauriPage,
  }) => {
    test.setTimeout(180_000);
    if (!desktop || !fixture) throw new Error("quickthorn-desktop fixture did not start");

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    const leftRow = (name: string) =>
      page
        .getByTestId("pane-left-rows")
        .locator(`.row[aria-label=${JSON.stringify(name)}]`)
        .first();
    const currentLocation = (side: "left" | "right") =>
      page
        .getByTestId(`pane-${side}-breadcrumbs`)
        .locator('button[aria-current="location"]');

    // The right pane is still inside `nested-place` from the previous test
    // (serial mode). Focus the LEFT pane, which is still at the root.
    await leftRow("amber-small.txt").click();
    await expect(
      page.locator('.pane[data-side="left"]'),
      "the left pane must be the active one for this direction",
    ).toHaveAttribute("data-active", "true", { timeout: ASSERT_TIMEOUT_MS });
    await expect(currentLocation("left")).toHaveAttribute("data-target", fixture.root, {
      timeout: ASSERT_TIMEOUT_MS,
    });

    await page.getByTestId("toolbar-hotlist-go").click();
    const hotlist = page.getByTestId("favorites-picker");
    await expect(hotlist).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await page.waitForSelector('[data-testid="favorites-search"]:not(:disabled)', ASSERT_TIMEOUT_MS);
    const saved = hotlist.locator('[role="option"]');
    await expect(saved).toHaveCount(1, { timeout: ASSERT_TIMEOUT_MS });
    await expect(saved).toHaveAttribute("title", fixture.nestedDir);
    await saved.click();
    await expect(hotlist).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });

    await expect(
      currentLocation("left"),
      `Go must open ${fixture.nestedDir} in the focused left pane`,
    ).toHaveAttribute("data-target", fixture.nestedDir, { timeout: ASSERT_TIMEOUT_MS });
    await expect(
      page.locator('.pane[data-side="left"]'),
      "opening a favorite must leave the left pane focused",
    ).toHaveAttribute("data-active", "true", { timeout: ASSERT_TIMEOUT_MS });
    await expect(currentLocation("right")).toHaveAttribute("data-target", fixture.nestedDir);
  });
});
