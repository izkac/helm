/**
 * Clear Clipboard and the clipboard privacy settings, against the real X11
 * clipboard. A second process looks at it and fills it, because the app's own
 * view of its clipboard cannot prove what other applications get.
 */
import { execFile, spawn, type ChildProcess } from "node:child_process";
import { mkdtemp, mkdir, readFile, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import type { TauriPage } from "@srsholmes/tauri-playwright";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import type { SmokeFixture } from "./helpers/fixture.ts";
import { nativeKeyInput } from "./helpers/nativeInput.ts";
import { nativeClickSelector, waitForMainWindow } from "./helpers/operations.ts";

const TIMEOUT_MS = 10_000;
const FILES = "x-special/gnome-copied-files";
const PRIVATE = "x-kde-passwordManagerHint";
const PEER = fileURLToPath(new URL("./helpers/clipboardPeer.py", import.meta.url));

let desktop: RunningDesktop | undefined;
let fixture: SmokeFixture;
let owner: ChildProcess | undefined;

async function createFixture(): Promise<SmokeFixture> {
  const isolation = await mkdtemp(join(tmpdir(), "quickthorn-pw-clipboard-"));
  const root = join(isolation, "listing");
  await mkdir(root);
  await writeFile(join(root, "first.txt"), "first\n", "utf8");
  await writeFile(join(root, "second.txt"), "second\n", "utf8");
  const settingsFile = join(isolation, "settings.toml");
  await writeFile(settingsFile, 'version = 1\n[ui]\ntheme = "dark"\nfirst_run_seen = true\n', "utf8");
  return { root, entryNames: ["first.txt", "second.txt"], isolation, settingsFile };
}

/** The formats another application is offered right now. */
async function formats(): Promise<string[]> {
  const { stdout } = await promisify(execFile)("/usr/bin/python3", [PEER, "formats"]);
  return JSON.parse(stdout) as string[];
}

async function anotherAppCopies(text: string): Promise<void> {
  owner = spawn("/usr/bin/python3", [PEER, "own", text], { stdio: ["ignore", "pipe", "inherit"] });
  await new Promise<void>((ready, failed) => {
    owner!.stdout!.once("data", () => ready());
    owner!.once("exit", (code) => failed(new Error(`clipboard peer exited with ${code}`)));
  });
}

const rowSelector = (name: string) => `[data-testid="pane-left-rows"] .row[aria-label=${JSON.stringify(name)}]`;
const pendingCut = (page: TauriPage) => page.locator('[data-testid="pane-left-rows"] .row--pending-cut').count();

async function clearFromTools(page: TauriPage) {
  await page.locator('[data-testid="toolbar-tools-menu"]').click();
  await page.locator('[data-testid="toolbar-tools-menu-clipboard-clear"]').click();
  await expect.poll(formats, { message: "nothing is left for other applications", timeout: TIMEOUT_MS }).toEqual([]);
}

test.describe("clipboard privacy", () => {
  test.use({ mode: "tauri" });
  test.beforeAll(async () => {
    fixture = await createFixture();
    desktop = await startDesktopWithFixture(fixture, 60_000, { WEBKIT_DISABLE_DMABUF_RENDERER: "1" });
  });
  test.afterAll(async () => {
    owner?.kill();
    if (desktop) await stopDesktop(desktop.process);
    desktop = undefined;
  });

  test("clears on request, marks private copies and clears them on time", async ({ tauriPage }) => {
    test.setTimeout(150_000);
    const page = await waitForMainWindow(tauriPage);

    // Defaults: a Cut is offered without a mark, until the user clears it.
    await nativeClickSelector(page, rowSelector("first.txt"));
    await nativeKeyInput({ key: "x", ctrlKey: true });
    await expect.poll(formats, { timeout: TIMEOUT_MS }).toContain(FILES);
    expect(await formats()).not.toContain(PRIVATE);
    await expect.poll(() => pendingCut(page), { timeout: TIMEOUT_MS }).toBe(1);
    await clearFromTools(page);
    await expect.poll(() => pendingCut(page), { timeout: TIMEOUT_MS }).toBe(0);

    await anotherAppCopies("from another application");
    expect(await formats()).toContain("UTF8_STRING");
    await clearFromTools(page);

    // Turn both settings on in the running app.
    await page.keyboard.press("Control+P");
    await expect(page.locator('dialog[aria-label="Command palette"]')).toBeVisible({ timeout: TIMEOUT_MS });
    await page.keyboard.type("Open Settings");
    await page.keyboard.press("Enter");
    await page.locator('[data-testid="settings-section-tab-general"]').click();
    await page.locator('[data-testid="clipboard-clear-after-30s"]').click();
    await page.locator('[data-testid="clipboard-skip-history"]').click();
    await expect
      .poll(() => readFile(fixture.settingsFile, "utf8"), { timeout: TIMEOUT_MS })
      .toMatch(/clear_after = "30s"\s+skip_history = true/);
    await nativeKeyInput({ key: "Escape" });
    await expect.poll(() => page.locator("dialog[open]").count(), { timeout: TIMEOUT_MS }).toBe(0);

    // The first copy's timer must not take the Cut that replaces it.
    await nativeClickSelector(page, rowSelector("first.txt"));
    const firstCopy = Date.now();
    await nativeKeyInput({ key: "c", ctrlKey: true });
    await expect.poll(formats, { timeout: TIMEOUT_MS }).toContain(PRIVATE);
    await expect.poll(() => Date.now() - firstCopy, { timeout: 20_000 }).toBeGreaterThan(10_000);
    await nativeClickSelector(page, rowSelector("second.txt"));
    await nativeKeyInput({ key: "x", ctrlKey: true });
    const cutAt = Date.now();
    await expect.poll(() => pendingCut(page), { timeout: TIMEOUT_MS }).toBe(1);
    await expect.poll(() => Date.now() - firstCopy, { timeout: 40_000 }).toBeGreaterThan(33_000);
    expect(await formats(), "the newer Cut outlives the older timer").toContain(FILES);

    await expect.poll(formats, { message: "the Cut is cleared on time", timeout: 30_000 }).toEqual([]);
    expect(Date.now() - cutAt).toBeGreaterThan(29_000);
    await expect.poll(() => pendingCut(page), { timeout: TIMEOUT_MS }).toBe(0);
    expect(await readFile(join(fixture.root, "second.txt"), "utf8")).toBe("second\n");
  });
});
