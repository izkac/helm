/**
 * Native XTEST product loop for shared `file.activate`.
 * Association opening is PATH-hijacked `xdg-open`; runnables write marker files.
 * Playwright locator.dblclick is not used as the activation input.
 */
import { execFile } from "node:child_process";
import { chmod, mkdir, mkdtemp, readFile, realpath, unlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { delimiter, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import type { SmokeFixture } from "./helpers/fixture.ts";
import { nativeDragInput, nativeKeyInput } from "./helpers/nativeInput.ts";
import { nativeClickSelector, waitForMainWindow } from "./helpers/operations.ts";

const run = promisify(execFile);
const ASSERT_TIMEOUT_MS = 20_000;
const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const SCREENSHOT_DIR = fileURLToPath(
  new URL("../../../../docs/reports/pane-audit-2026-09-09/verification/", import.meta.url),
);

interface ActivationFixture extends SmokeFixture {
  associationLog: string;
  execMarker: string;
  peerMarker: string;
  recorderDir: string;
  echoPath: string;
  nestedDir: string;
  zipName: string;
}

let desktop: RunningDesktop | undefined;
let fixture: ActivationFixture | undefined;
let page: import("@playwright/test").Page | undefined;

function requireLinuxDisplay(): void {
  if (process.platform !== "linux" || !process.env.DISPLAY) {
    throw new Error("Native activation tests require Linux/X11 and DISPLAY");
  }
}

function requireBinary(): string {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
  return selectedBinary;
}

async function writeExecutable(path: string, body: string): Promise<void> {
  await writeFile(path, body, "utf8");
  await chmod(path, 0o755);
}

async function createActivationFixture(): Promise<ActivationFixture> {
  const isolation = await mkdtemp(join(tmpdir(), "quickthorn-pw-activate-"));
  const root = join(isolation, "listing");
  const recorderDir = join(isolation, "recorder");
  const nestedDir = join(root, "nested-place");
  await mkdir(root);
  await mkdir(recorderDir);
  await mkdir(nestedDir);
  const associationLog = join(isolation, "association.log");
  const execMarker = join(isolation, "exec-marker.log");
  const peerMarker = join(isolation, "peer-marker.log");
  const echoPath = join(root, "echo.txt");
  await writeFile(join(root, "alpha.txt"), "alpha-peer\n", "utf8");
  await writeFile(join(root, "charlie.txt"), "charlie-peer\n", "utf8");
  await writeFile(echoPath, "echo-winner\n", "utf8");
  await writeFile(join(nestedDir, "inside-nested.txt"), "nested\n", "utf8");
  await writeExecutable(
    join(root, "run-once.sh"),
    `#!/bin/sh\nprintf 'cwd=%s\\n' "$(pwd)" >>'${execMarker}'\n`,
  );
  await writeExecutable(
    join(root, "peer-run.sh"),
    `#!/bin/sh\nprintf 'cwd=%s\\n' "$(pwd)" >>'${peerMarker}'\n`,
  );
  await writeExecutable(join(root, "windows-only.bat"), "@echo off\r\n");
  const zipName = "backup.zip";
  await run("/usr/bin/python3", [
    "-c",
    `import zipfile; z=zipfile.ZipFile(${JSON.stringify(join(root, zipName))}, "w"); z.writestr("from-zip.txt", "zip-payload\\n"); z.close()`,
  ]);
  await writeExecutable(
    join(recorderDir, "xdg-open"),
    `#!/bin/sh\nprintf '%s\\n' "$@" >>'${associationLog}'\n`,
  );
  const settingsFile = join(isolation, "settings.toml");
  await writeFile(settingsFile, 'version = 1\n[ui]\ntheme = "dark"\nfirst_run_seen = true\n', "utf8");
  const entryNames = [
    "alpha.txt",
    "backup.zip",
    "charlie.txt",
    "echo.txt",
    "nested-place",
    "peer-run.sh",
    "run-once.sh",
    "windows-only.bat",
  ];
  return {
    root,
    entryNames,
    isolation,
    settingsFile,
    associationLog,
    execMarker,
    peerMarker,
    recorderDir,
    echoPath,
    nestedDir,
    zipName,
  };
}

async function screenshot(name: string): Promise<void> {
  if (!page) throw new Error("no page");
  await mkdir(SCREENSHOT_DIR, { recursive: true });
  await page.screenshot({ path: `${SCREENSHOT_DIR}${name}`, fullPage: true });
}

function rowSelector(side: "left" | "right", name: string): string {
  return `[data-testid="pane-${side}-rows"] .row[aria-label=${JSON.stringify(name)}]`;
}

async function nativeDblclickSelector(
  targetPage: import("@playwright/test").Page,
  selector: string,
): Promise<void> {
  const encoded = JSON.stringify(selector);
  const geometry = JSON.parse(
    await targetPage.evaluate(`JSON.stringify((() => {
      const el = document.querySelector(${encoded});
      if (el == null || typeof el.getBoundingClientRect !== "function") {
        throw new Error("missing control " + ${encoded});
      }
      const rect = el.getBoundingClientRect();
      return {
        target: [rect.left + rect.width / 2, rect.top + rect.height / 2],
        scale: window.devicePixelRatio,
      };
    })())`),
  ) as { target: number[]; scale: number };
  await nativeDragInput({ phase: "dblclick", ...geometry });
}

async function waitForLog(path: string, timeoutMs = 8_000): Promise<string> {
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    try {
      const contents = await readFile(path, "utf8");
      if (contents.trim()) return contents;
    } catch {
      // not written yet
    }
    await new Promise((resolveWait) => setTimeout(resolveWait, 40));
  }
  throw new Error(`timed out waiting for marker at ${path}`);
}

async function logLines(path: string): Promise<string[]> {
  try {
    return (await readFile(path, "utf8")).split("\n").map((line) => line.trim()).filter(Boolean);
  } catch {
    return [];
  }
}

async function clearLog(path: string): Promise<void> {
  try {
    await unlink(path);
  } catch {
    // absent is fine
  }
}

async function locationOf(side: "left" | "right"): Promise<string | null> {
  if (!page) throw new Error("no page");
  return page.locator(`[data-testid="pane-${side}-breadcrumbs"] [aria-current="location"]`).getAttribute("data-target");
}

async function selectedNames(side: "left" | "right"): Promise<string[]> {
  if (!page) throw new Error("no page");
  const encoded = JSON.stringify(`[data-testid="pane-${side}-rows"] .row--selected`);
  return JSON.parse(
    await page.evaluate(`JSON.stringify(Array.from(
      document.querySelectorAll(${encoded}),
      (row) => row.getAttribute("aria-label") ?? ""
    ).sort())`),
  ) as string[];
}

test.describe("pane item activation native input", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test.beforeAll(async () => {
    requireLinuxDisplay();
    const selectedBinary = requireBinary();
    fixture = await createActivationFixture();
    desktop = await startDesktopWithFixture(fixture, 45_000, {
      PATH: `${fixture.recorderDir}${delimiter}${process.env.PATH ?? ""}`,
      WEBKIT_DISABLE_DMABUF_RENDERER: "1",
    });
    expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
  });

  test.afterAll(async () => {
    if (desktop) await stopDesktop(desktop.process);
    desktop = undefined;
  });

  test("native double-click and Enter activate one target in both panes", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop || !fixture) throw new Error("activation fixture did not start");
    page = await waitForMainWindow(tauriPage);
    expect(
      (await page.content()).includes(PLACEHOLDER_MARKER),
      `webview still shows the missing-frontend placeholder (${PLACEHOLDER_MARKER})`,
    ).toBe(false);

    const leftNest = `${rowSelector("left", "nested-place")} .row__name`;
    await expect(page.locator(rowSelector("left", "nested-place"))).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await nativeDblclickSelector(page, leftNest);
    await expect
      .poll(async () => locationOf("left"), { timeout: ASSERT_TIMEOUT_MS })
      .toBe(fixture.nestedDir);
    // Entering a folder puts the cursor on its first row, the parent row.
    await expect(page.locator(rowSelector("left", ".."))).toHaveClass(/row--cursor/, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await screenshot("activation-dir-enter.png");

    await nativeKeyInput({ key: "BackSpace" });
    await expect
      .poll(async () => locationOf("left"), { timeout: ASSERT_TIMEOUT_MS })
      .toBe(fixture.root);

    await nativeClickSelector(page, `${rowSelector("left", "alpha.txt")} .row__check`);
    await nativeClickSelector(page, `${rowSelector("left", "charlie.txt")} .row__check`);
    await expect
      .poll(async () => selectedNames("left"), { timeout: ASSERT_TIMEOUT_MS })
      .toEqual(["alpha.txt", "charlie.txt"]);
    await nativeDblclickSelector(page, `${rowSelector("left", "echo.txt")} .row__name`);
    const firstOpen = await waitForLog(fixture.associationLog);
    const echoReal = await realpath(fixture.echoPath);
    expect(firstOpen.trim().split("\n").filter(Boolean), "ordinary file association once").toEqual([
      echoReal,
    ]);
    await expect
      .poll(async () => selectedNames("left"), { timeout: ASSERT_TIMEOUT_MS })
      .toEqual(["alpha.txt", "charlie.txt"]);
    expect(await logLines(fixture.execMarker), "marked executable peers stay idle").toEqual([]);
    expect(await logLines(fixture.peerMarker)).toEqual([]);
    await screenshot("activation-ordinary-file.png");

    await clearLog(fixture.associationLog);
    await nativeClickSelector(page, rowSelector("left", "echo.txt"));
    await nativeKeyInput({ key: "Return" });
    const enterOpen = await waitForLog(fixture.associationLog);
    expect(enterOpen.trim().split("\n").filter(Boolean), "Enter agrees with double-click").toEqual([
      echoReal,
    ]);

    await nativeClickSelector(page, rowSelector("left", "run-once.sh"));
    await nativeKeyInput({ key: "Return" });
    const execLog = await waitForLog(fixture.execMarker);
    const recordedCwd = execLog.trim().replace(/^cwd=/, "");
    const listingReal = await realpath(fixture.root);
    expect(
      [fixture.root, listingReal].includes(recordedCwd),
      `executable cwd must be the containing directory, got ${recordedCwd}`,
    ).toBe(true);
    expect(await logLines(fixture.peerMarker), "only the activated executable runs").toEqual([]);
    await screenshot("activation-executable.png");

    await nativeDblclickSelector(page, `${rowSelector("left", fixture.zipName)} .row__name`);
    await expect(page.locator(rowSelector("left", "from-zip.txt"))).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await screenshot("activation-archive.png");
    await nativeKeyInput({ key: "BackSpace" });
    await expect
      .poll(async () => locationOf("left"), { timeout: ASSERT_TIMEOUT_MS })
      .toBe(fixture.root);

    await nativeClickSelector(page, rowSelector("right", "echo.txt"));
    await expect(page.locator('[data-testid="pane-right"]')).toHaveAttribute("data-active", "true", {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await clearLog(fixture.associationLog);
    await nativeDblclickSelector(page, `${rowSelector("right", "echo.txt")} .row__name`);
    const rightOpen = await waitForLog(fixture.associationLog);
    expect(rightOpen.trim().split("\n").filter(Boolean), "inactive pane switch then activate").toEqual([
      echoReal,
    ]);
    await screenshot("activation-right-pane.png");

    await nativeDblclickSelector(page, `${rowSelector("right", "windows-only.bat")} .row__name`);
    await expect(page.locator(".statusbar__error")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect(page.locator(".statusbar__error")).toContainText(/Windows script|not executed|unsupported/i);
    await screenshot("activation-failure.png");
  });
});
