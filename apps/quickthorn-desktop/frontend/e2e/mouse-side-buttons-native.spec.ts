/**
 * The back and forward buttons on the side of a mouse, through the real
 * webview: XTest presses of X11 buttons 8 and 9, which wry turns into DOM
 * buttons 3 and 4. Simulated clicks would skip exactly that translation.
 */
import { mkdir, mkdtemp, readFile, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { TauriPage } from "@srsholmes/tauri-playwright";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import type { SmokeFixture } from "./helpers/fixture.ts";
import { nativeDragInput, nativeKeyInput } from "./helpers/nativeInput.ts";
import { nativeClickSelector, waitForMainWindow } from "./helpers/operations.ts";

const BACK = 8;
const FORWARD = 9;
const TIMEOUT_MS = 10_000;

type Side = "left" | "right";
let desktop: RunningDesktop | undefined;
let fixture: SmokeFixture;

/** `base/listing/outer`, each folder holding one file that names it. */
async function createNestedFixture(): Promise<SmokeFixture> {
  const isolation = await mkdtemp(join(tmpdir(), "quickthorn-pw-side-buttons-"));
  const base = join(isolation, "base");
  const root = join(base, "listing");
  await mkdir(join(root, "outer"), { recursive: true });
  await writeFile(join(base, "in-base.txt"), "base\n", "utf8");
  await writeFile(join(root, "in-listing.txt"), "listing\n", "utf8");
  await writeFile(join(root, "outer", "in-outer.txt"), "outer\n", "utf8");
  const settingsFile = join(isolation, "settings.toml");
  await writeFile(settingsFile, 'version = 1\n[ui]\ntheme = "dark"\nfirst_run_seen = true\n', "utf8");
  return { root, entryNames: ["outer", "in-listing.txt"], isolation, settingsFile };
}

const rowSelector = (side: Side, name: string) =>
  `[data-testid="pane-${side}-rows"] .row[aria-label=${JSON.stringify(name)}]`;

/** Which folder a pane shows, read from its marker file. */
async function folderOf(page: TauriPage, side: Side): Promise<string | null> {
  return (await page.evaluate(`(() => {
    const names = [...document.querySelectorAll('[data-testid="pane-${side}-rows"] .row')].map(row => row.getAttribute("aria-label"));
    return ["in-base.txt", "in-listing.txt", "in-outer.txt"].find(name => names.includes(name)) ?? null;
  })()`)) as string | null;
}

async function expectFolders(page: TauriPage, left: string, right: string, why: string) {
  await expect
    .poll(async () => [await folderOf(page, "left"), await folderOf(page, "right")], { message: why, timeout: TIMEOUT_MS })
    .toEqual([`in-${left}.txt`, `in-${right}.txt`]);
}

const expectActive = (page: TauriPage, side: Side) =>
  expect.poll(() => page.getAttribute('.pane[data-active="true"]', "data-side"), { timeout: TIMEOUT_MS }).toBe(side);

async function enterOuter(page: TauriPage, side: Side) {
  const [target, scale] = JSON.parse((await page.evaluate(`JSON.stringify((() => {
    const rect = document.querySelector(${JSON.stringify(rowSelector(side, "outer"))}).getBoundingClientRect();
    return [[rect.left + rect.width / 2, rect.top + rect.height / 2], window.devicePixelRatio];
  })())`)) as string) as [number[], number];
  await nativeDragInput({ phase: "dblclick", target, scale });
}

const press = (page: TauriPage, side: Side, button: number) =>
  nativeClickSelector(page, `[data-testid="pane-${side}-rows"]`, { button });

test.describe("mouse side buttons", () => {
  test.use({ mode: "tauri" });
  test.beforeAll(async () => {
    fixture = await createNestedFixture();
    desktop = await startDesktopWithFixture(fixture, 60_000, { WEBKIT_DISABLE_DMABUF_RENDERER: "1" });
  });
  test.afterAll(async () => {
    if (desktop) await stopDesktop(desktop.process);
    desktop = undefined;
  });

  test("go through history under the pointer, wait for menus, and follow the setting", async ({ tauriPage }) => {
    test.setTimeout(120_000);
    const page = await waitForMainWindow(tauriPage);
    await expectFolders(page, "listing", "listing", "both panes start in the listing");

    // Right: listing → outer → listing. Previous is then outer, parent is base.
    await enterOuter(page, "right");
    await expectFolders(page, "listing", "outer", "double-click enters the folder");
    await nativeKeyInput({ key: "BackSpace" });
    await expectFolders(page, "listing", "listing", "Backspace returns to the listing");
    await nativeClickSelector(page, rowSelector("left", "in-listing.txt"));
    await expectActive(page, "left");

    await press(page, "right", BACK);
    await expectFolders(page, "listing", "outer", "back shows the previous folder of the pane under the pointer");
    await expectActive(page, "right");
    await press(page, "right", FORWARD);
    await expectFolders(page, "listing", "listing", "forward returns from it");

    // An open menu owns the pointer: the press is ignored.
    await nativeClickSelector(page, rowSelector("right", "in-listing.txt"), { button: 3 });
    await expect(page.locator(".context-menu")).toBeVisible({ timeout: TIMEOUT_MS });
    await press(page, "left", BACK);
    await press(page, "right", BACK);
    await nativeDragInput({ phase: "dwell", durationMs: 700 });
    await expectFolders(page, "listing", "listing", "neither pane moves behind an open menu");
    await nativeKeyInput({ key: "Escape" });
    await expect.poll(() => page.locator(".context-menu").count(), { timeout: TIMEOUT_MS }).toBe(0);

    // Change the setting in the running app; the next press follows it.
    await page.keyboard.press("Control+P");
    await expect(page.locator('dialog[aria-label="Command palette"]')).toBeVisible({ timeout: TIMEOUT_MS });
    await page.keyboard.type("Open Settings");
    await expect(page.locator(".shell-overlay__row--active")).toContainText("Open Settings", { timeout: TIMEOUT_MS });
    await page.keyboard.press("Enter");
    await page.locator('[data-testid="settings-section-tab-general"]').click();
    await page.locator('[data-testid="general-mouse-back-parent"]').click();
    await expect
      .poll(() => readFile(fixture.settingsFile, "utf8"), { timeout: TIMEOUT_MS })
      .toContain('mouse_back_button = "parent"');
    await nativeKeyInput({ key: "Escape" });
    await expect.poll(() => page.locator("dialog[open]").count(), { timeout: TIMEOUT_MS }).toBe(0);

    await press(page, "right", BACK);
    await expectFolders(page, "listing", "base", "back now goes up one folder");
  });
});
