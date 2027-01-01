/**
 * Shared desktop operations helpers for workspace-operations-redesign e2e.
 * Real jobs only: copies go through the shipped F5 / fn-bar command, held
 * by a real filename collision when a parked state is needed.
 */
import { execFile } from "node:child_process";
import { access, mkdir, mkdtemp, readdir, readFile, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";

import type { TauriPage } from "@srsholmes/tauri-playwright";
import type { Page } from "@playwright/test";

import { expect } from "../fixtures.ts";
import type { SmokeFixture } from "./fixture.ts";
import { navigatePaneToChild } from "./drag.ts";
import { nativeDragInput } from "./nativeInput.ts";

const execFileAsync = promisify(execFile);

export const ASSERT_TIMEOUT_MS = 20_000;
export const COPY_TIMEOUT_MS = 60_000;
export const ATTACH_TIMEOUT_MS = 60_000;
export const BULK_FILE_COUNT = 4000;
/** The bulk folder holds 16 MB, so copying it takes about half a minute. */
const BULK_SPEED_LIMIT = 512 * 1024;
export const BULK_DIR_NAME = "bulk";
export const CHILD_ENV: NodeJS.ProcessEnv = {
  TZ: "UTC",
  LC_ALL: "C.UTF-8",
  LANG: "C.UTF-8",
  WEBKIT_DISABLE_DMABUF_RENDERER: "1",
};

export interface OperationsFile {
  name: string;
  contents: Buffer;
}

export interface OperationsFixture extends SmokeFixture {
  sourceDir: string;
  sourceName: string;
  destDir: string;
  destName: string;
  smallFiles: OperationsFile[];
  firstCopied: string;
  firstCopiedBytes: Buffer;
  collision: string;
  collidingBytes: Buffer;
  collisionSourceBytes: Buffer;
  bulkDir: string;
  bulkFileCount: number;
  longName: string;
}

export interface DrawerJob {
  id: string | null;
  state: string | null;
}

export async function createOperationsFixture(options?: {
  withBulk?: boolean;
  withLongName?: boolean;
  theme?: string;
  /** Bytes per second. Without it only the bulk folder is slowed down. */
  speedLimit?: number;
}): Promise<OperationsFixture> {
  const isolation = await mkdtemp(join(tmpdir(), "quickthorn-pw-ops-"));
  const root = join(isolation, "listing");
  const sourceName = "source";
  const destName = "dest";
  const sourceDir = join(root, sourceName);
  const destDir = join(root, destName);
  await mkdir(sourceDir, { recursive: true });
  await mkdir(destDir, { recursive: true });

  const smallFiles: OperationsFile[] = [
    { name: "alpha.txt", contents: Buffer.from("alpha-payload-distinct\n", "utf8") },
    { name: "beta.txt", contents: Buffer.from("beta-payload-distinct-xx\n", "utf8") },
    { name: "gamma.txt", contents: Buffer.from("gamma-payload-distinct-yyyy\n", "utf8") },
  ];
  for (const file of smallFiles) {
    await writeFile(join(sourceDir, file.name), file.contents);
  }

  const firstCopied = "held-first.bin";
  const firstCopiedBytes = Buffer.alloc(64 * 1024, 0x61);
  await writeFile(join(sourceDir, firstCopied), firstCopiedBytes);

  const collision = "settings.toml";
  const collisionSourceBytes = Buffer.from("source-settings-body\n", "utf8");
  const collidingBytes = Buffer.from("occupied-by-destination\n", "utf8");
  await writeFile(join(sourceDir, collision), collisionSourceBytes);

  const longName =
    "a-very-long-operation-filename-that-must-wrap-rather-than-cover-the-action-slots.bin";
  if (options?.withLongName) {
    await writeFile(join(sourceDir, longName), Buffer.from("long-name-payload\n", "utf8"));
  }

  const bulkDir = join(sourceDir, BULK_DIR_NAME);
  let bulkFileCount = 0;
  if (options?.withBulk) {
    await mkdir(bulkDir);
    const payload = Buffer.alloc(4096, 0x68);
    const writes: Promise<void>[] = [];
    for (let i = 0; i < BULK_FILE_COUNT; i += 1) {
      writes.push(writeFile(join(bulkDir, `bulk-${String(i).padStart(5, "0")}.bin`), payload));
    }
    await Promise.all(writes);
    bulkFileCount = BULK_FILE_COUNT;
  }

  const theme = options?.theme ?? "light";
  const settingsFile = join(isolation, "settings.toml");
  // The app's own speed limit keeps a copy running while a spec measures it,
  // on a fast disk as well as on a slow one.
  const speedLimit = options?.speedLimit ?? (options?.withBulk ? BULK_SPEED_LIMIT : undefined);
  const transfer = speedLimit === undefined ? "" : `[transfer]\nspeed_limit = ${speedLimit}\n`;
  await writeFile(
    settingsFile,
    `version = 1\n[ui]\ntheme = "${theme}"\nfirst_run_seen = true\n${transfer}`,
    "utf8",
  );

  return {
    root,
    entryNames: [sourceName, destName],
    isolation,
    settingsFile,
    sourceDir,
    sourceName,
    destDir,
    destName,
    smallFiles,
    firstCopied,
    firstCopiedBytes,
    collision,
    collidingBytes,
    collisionSourceBytes,
    bulkDir,
    bulkFileCount,
    longName,
  };
}

export async function waitForMainWindow(tauriPage: {
  waitForWindow: (
    predicate: (window: { label?: string; visible?: boolean }) => boolean,
    options: { timeout: number },
  ) => Promise<TauriPage>;
}): Promise<TauriPage> {
  const page = await tauriPage.waitForWindow((window) => window.label === "main" || Boolean(window.visible), {
    timeout: 30_000,
  });
  await page.waitForSelector('[data-testid="pane-left"]', 30_000);
  await expect(page.getByTestId("global-activity-row")).toBeVisible({ timeout: 30_000 });
  return page;
}

export function row(page: TauriPage, side: "left" | "right", name: string) {
  return page.getByTestId(`pane-${side}-rows`).locator(`.row[aria-label=${JSON.stringify(name)}]`).first();
}

export async function openSourceAndDest(page: TauriPage, fixture: OperationsFixture): Promise<void> {
  await navigatePaneToChild(page, "left", fixture.sourceName, fixture.sourceDir);
  await navigatePaneToChild(page, "right", fixture.destName, fixture.destDir);
  await row(page, "left", fixture.smallFiles[0]!.name).click();
  await expect(page.locator('.pane[data-side="left"][data-active="true"]')).toBeVisible({
    timeout: ASSERT_TIMEOUT_MS,
  });
}

export async function selectedNames(page: TauriPage, side: "left" | "right" = "left"): Promise<string[]> {
  return (await page.evaluate(
    `(() => [...document.querySelectorAll('.pane[data-side="${side}"] .row.row--selected')].map((el) => el.getAttribute("aria-label")))()`,
  )) as string[];
}

export async function clearSelection(page: TauriPage): Promise<void> {
  await expect(async () => {
    const current = await selectedNames(page);
    for (const name of current) {
      await row(page, "left", name).click();
      await expect(row(page, "left", name)).toHaveClass(/row--cursor/, { timeout: 10_000 });
      await page.keyboard.press("Insert");
      await expect(async () => {
        expect(await selectedNames(page), `${name} is still selected`).not.toContain(name);
      }).toPass({ timeout: 10_000, intervals: [100, 250] });
    }
    expect(await selectedNames(page), "selection was not cleared").toEqual([]);
  }).toPass({ timeout: 20_000, intervals: [200, 400] });
}

export async function selectNames(page: TauriPage, names: string[]): Promise<void> {
  await clearSelection(page);
  for (const name of names) {
    await row(page, "left", name).click();
    await expect(row(page, "left", name)).toHaveClass(/row--cursor/, { timeout: ASSERT_TIMEOUT_MS });
    await page.keyboard.press("Insert");
    await expect(row(page, "left", name)).toHaveClass(/row--selected/, { timeout: ASSERT_TIMEOUT_MS });
  }
  expect((await selectedNames(page)).sort()).toEqual([...names].sort());
}

export async function startCopy(page: TauriPage): Promise<void> {
  const dialog = page.locator("dialog.transfer-request");
  for (let attempt = 1; attempt <= 3; attempt += 1) {
    await page.locator('[data-testid="fnbar-file-copy"]').click();
    await expect(dialog).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    // A refresh of a folder the test has just changed can arrive only now. The
    // dialog then asks to be reopened, so do that.
    let ready = false;
    let outOfDate = false;
    await expect(async () => {
      ready = await dialog.locator(".shell-overlay__btn--primary").isEnabled();
      outOfDate = ((await dialog.textContent()) ?? "").includes("Cancel and reopen Copy or Move");
      expect(ready || outOfDate, "the Copy dialog never became ready").toBe(true);
    }).toPass({ timeout: ASSERT_TIMEOUT_MS, intervals: [50, 100] });
    if (ready && !outOfDate) {
      await page.keyboard.press("Enter");
      // The same late refresh can also arrive between the check and the key.
      let closed = false;
      await expect(async () => {
        closed = (await dialog.count()) === 0;
        outOfDate = !closed && ((await dialog.textContent()) ?? "").includes("Cancel and reopen Copy or Move");
        expect(closed || outOfDate, "the Copy dialog neither started nor explained itself").toBe(true);
      }).toPass({ timeout: ASSERT_TIMEOUT_MS, intervals: [50, 100] });
      if (closed) return;
    }
    await dialog.locator(".transfer-request__close").click();
    await expect(dialog).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
  }
  throw new Error("the Copy dialog was out of date three times in a row");
}

/** Confirm the real preflight added to the function-key Copy/Move route. */
export async function confirmTransferRequest(page: TauriPage | Page): Promise<void> {
  const dialog = page.locator("dialog.transfer-request");
  await expect(dialog).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  await expect(dialog.locator(".shell-overlay__btn--primary")).toBeEnabled({ timeout: ASSERT_TIMEOUT_MS });
  await page.keyboard.press("Enter");
  await expect(dialog).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
}

/**
 * Activate a row control that captures the job id on pointer-down / Enter
 * before click. Playwright's locator.click is `HTMLElement.click()` here —
 * no pointerdown — so Pause/Resume/Cancel would otherwise be silent no-ops.
 */
export async function activateControl(
  page: TauriPage,
  selector: string,
  via: "pointer" | "keyboard" = "pointer",
): Promise<void> {
  const encoded = JSON.stringify(selector);
  const keyboard = via === "keyboard";
  await page.evaluate(`(() => {
    const el = document.querySelector(${encoded});
    if (!(el instanceof HTMLElement)) {
      throw new Error("missing control " + ${encoded});
    }
    const nativeCapture = el.setPointerCapture.bind(el);
    el.setPointerCapture = () => {};
    if (${keyboard ? "true" : "false"}) {
      el.focus();
      el.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    } else {
      el.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, cancelable: true, pointerId: 1 }));
    }
    el.setPointerCapture = nativeCapture;
    el.click();
  })()`);
}

export async function waitForIdleBand(page: TauriPage, timeout = COPY_TIMEOUT_MS): Promise<void> {
  await expect(page.getByTestId("global-activity-row")).toHaveAttribute("data-activity", "idle", {
    timeout,
  });
}

export async function waitForActivity(page: TauriPage, mode: "single" | "two" | "many"): Promise<void> {
  await expect(page.getByTestId("global-activity-row")).toHaveAttribute("data-activity", mode, {
    timeout: COPY_TIMEOUT_MS,
  });
}

/**
 * The Queue disclosure has two halves and only one is on screen at a time
 * (task 8.5: the open drawer REPLACES the band, so the counts and Undo are
 * drawn once). Collapsed, the band's `.activity-row__queue-toggle` opens it;
 * expanded, the drawer header's `.job-panel__collapse` is the same disclosure
 * in its expanded state and closes it. Both helpers key off whether the
 * drawer is in the document, not off an attribute of a control that may not
 * be rendered. After native XTEST drags, Playwright's locator.click and a
 * synthetic `HTMLElement.click()` are both no-ops on the band toggle, so both
 * helpers fall back to a real XTEST click at the control's box (same input
 * path as in-app drag).
 */
async function clickQueueDisclosure(page: TauriPage, selector: string): Promise<boolean> {
  const encoded = JSON.stringify(selector);
  return (await page.evaluate(`(() => {
    const el = document.querySelector(${encoded});
    if (!(el instanceof HTMLElement)) throw new Error("missing control " + ${encoded});
    el.click();
    return document.getElementById("job-panel") !== null;
  })()`)) as boolean;
}

export async function nativeClickSelector(
  page: TauriPage,
  selector: string,
  modifiers: { ctrlKey?: boolean; shiftKey?: boolean; button?: number } = {},
): Promise<void> {
  const encoded = JSON.stringify(selector);
  const geometry = JSON.parse(
    await page.evaluate(`JSON.stringify((() => {
      const el = document.querySelector(${encoded});
      if (el == null || typeof el.getBoundingClientRect !== "function") throw new Error("missing control " + ${encoded});
      const rect = el.getBoundingClientRect();
      return {
        target: [rect.left + rect.width / 2, rect.top + rect.height / 2],
        scale: window.devicePixelRatio,
      };
    })())`),
  ) as { target: number[]; scale: number };
  await nativeDragInput({ phase: "click", ...geometry, ...modifiers });
}

export async function openQueue(page: TauriPage): Promise<void> {
  if ((await page.locator("#job-panel").count()) > 0) return;
  const toggle = page.locator(".activity-row__queue-toggle");
  await expect(toggle).toHaveAttribute("aria-controls", "job-panel");
  await expect(toggle).toHaveAttribute("aria-expanded", "false");
  const opened = await clickQueueDisclosure(page, ".activity-row__queue-toggle");
  if (!opened) await nativeClickSelector(page, ".activity-row__queue-toggle");
  await expect(page.locator("#job-panel")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
}

export async function closeQueue(page: TauriPage): Promise<void> {
  if ((await page.locator("#job-panel").count()) === 0) return;
  const selector =
    (await page.locator(".job-panel__collapse").count()) > 0
      ? ".job-panel__collapse"
      : ".activity-row__queue-toggle";
  await clickQueueDisclosure(page, selector);
  if ((await page.locator("#job-panel").count()) > 0) await nativeClickSelector(page, selector);
  await expect(page.locator("#job-panel")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
}

export async function readDrawerJobs(page: TauriPage): Promise<DrawerJob[]> {
  return (await page.evaluate(`(() => [...document.querySelectorAll("#job-panel .job-panel__row")].map((row) => ({
    id: row.getAttribute("data-job-id"),
    state: row.getAttribute("data-job-state"),
  })))()`)) as DrawerJob[];
}

export function detailsDialog(page: TauriPage) {
  return page.locator("dialog.transfer-details");
}

export function conflictCard(page: TauriPage) {
  return page.locator(".conflict-card");
}

export async function parkCopyOnCollision(page: TauriPage, fixture: OperationsFixture): Promise<void> {
  await parkCopyOf(page, fixture, [fixture.firstCopied, fixture.collision], fixture.collision, fixture.collidingBytes);
}

export async function parkCopyOf(
  page: TauriPage,
  fixture: OperationsFixture,
  names: string[],
  destCollisionName: string,
  destCollisionBytes: Buffer,
): Promise<void> {
  await writeFile(join(fixture.destDir, destCollisionName), destCollisionBytes);
  await selectNames(page, names);
  await startCopy(page);
  await expect(page.getByRole("dialog", { name: "Conflict decision" })).toBeVisible({
    timeout: COPY_TIMEOUT_MS,
  });
}

export async function dismissConflict(page: TauriPage): Promise<void> {
  await page.locator(".conflict-card__dismiss").click();
  await expect(page.getByRole("dialog", { name: "Conflict decision" })).toHaveCount(0, {
    timeout: ASSERT_TIMEOUT_MS,
  });
}

/**
 * Resize the real desktop window through the window manager. A webview cannot
 * resize its own OS window from script, so the supported-viewport assertions
 * (1280x800 / 1024x768) have to go through wmctrl the same way the visual
 * capture spec does. Resolves once the webview itself reports the new inner
 * size, so callers measure a settled layout.
 */
export async function resizeDesktopWindow(
  page: TauriPage,
  pid: number,
  width: number,
  height: number,
): Promise<boolean> {
  let wid: string | null = null;
  try {
    const { stdout } = await execFileAsync("wmctrl", ["-lp"]);
    for (const line of stdout.split("\n")) {
      const parts = line.trim().split(/\s+/);
      if (parts.length >= 5 && parts[2] === String(pid)) {
        wid = parts[0]!;
        break;
      }
    }
    if (!wid) return false;
    await execFileAsync("wmctrl", ["-i", "-r", wid, "-b", "remove,maximized_vert,maximized_horz"]);
    await execFileAsync("wmctrl", ["-i", "-r", wid, "-e", `0,60,60,${width},${height}`]);
  } catch {
    return false;
  }
  const deadline = Date.now() + 10_000;
  while (Date.now() < deadline) {
    const current = (await page.evaluate("[innerWidth, innerHeight]")) as [number, number];
    if (current[0] === width && current[1] === height) return true;
    await new Promise((done) => setTimeout(done, 250));
  }
  return false;
}

export async function waitUntilFileEquals(path: string, expected: Buffer, timeout = COPY_TIMEOUT_MS): Promise<void> {
  await expect(async () => {
    expect(await readFile(path)).toEqual(expected);
  }).toPass({ timeout, intervals: [100, 250, 500] });
}

export async function fileExists(path: string): Promise<boolean> {
  try {
    await access(path);
    return true;
  } catch {
    return false;
  }
}

export async function stagingArtefacts(root: string): Promise<string[]> {
  const found: string[] = [];
  const stack = [root];
  while (stack.length > 0) {
    const dir = stack.pop()!;
    let entries: string[] = [];
    try {
      entries = await readdir(dir);
    } catch {
      continue;
    }
    for (const name of entries) {
      if (name.startsWith(".quickthorn-staging.")) found.push(name);
      stack.push(join(dir, name));
    }
  }
  return found;
}

export async function countFiles(dir: string): Promise<number> {
  let count = 0;
  const stack = [dir];
  while (stack.length > 0) {
    const current = stack.pop()!;
    let entries: Array<{ name: string; isDirectory(): boolean; isFile(): boolean }> = [];
    try {
      entries = await readdir(current, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const entry of entries) {
      const path = join(current, entry.name);
      if (entry.isDirectory()) stack.push(path);
      else if (entry.isFile() && !entry.name.startsWith(".quickthorn-staging.")) count += 1;
    }
  }
  return count;
}

export async function copySmallFileAndWait(
  page: TauriPage,
  fixture: OperationsFixture,
  file: OperationsFile,
): Promise<void> {
  await selectNames(page, [file.name]);
  await startCopy(page);
  await waitUntilFileEquals(join(fixture.destDir, file.name), file.contents);
  await waitForIdleBand(page);
}
