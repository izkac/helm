/** Native Windows acceptance for the Ctrl+M pattern builder, corrections and Undo. */
import { execFile, spawn } from "node:child_process";
import { mkdir, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:net";
import { join } from "node:path";
import { setTimeout as wait } from "node:timers/promises";
import { promisify } from "node:util";
import { chromium, expect } from "@playwright/test";
import { createSmokeFixture } from "./helpers/fixture.ts";

const binary = process.env.QUICKTHORN_DESKTOP_BIN;
if (process.platform !== "win32" || !binary) throw new Error("Run on Windows with QUICKTHORN_DESKTOP_BIN set.");
const { root, isolation, settingsFile } = await createSmokeFixture();
let desktop;
let browser;
try {
  const source = join(root, "Reports");
  const files = ["Budget.txt", "Notes.txt", "Plan.txt"];
  await mkdir(source);
  for (const name of files) await writeFile(join(source, name), name);
  const listener = createServer();
  await new Promise((resolve, reject) => listener.once("error", reject).listen(0, "127.0.0.1", resolve));
  const { port } = listener.address();
  await new Promise((resolve) => listener.close(resolve));

  const env = {
    ...process.env,
    QUICKTHORN_SETTINGS_FILE: settingsFile,
    QUICKTHORN_QUEUE_DIR: join(isolation, "queue"),
    QUICKTHORN_KEYMAP_FILE: join(isolation, "keymap.toml"),
    QUICKTHORN_SESSION_FILE: join(isolation, "session.toml"),
    QUICKTHORN_HOTLIST_FILE: join(isolation, "hotlist.toml"),
    QUICKTHORN_CONNECTIONS_FILE: join(isolation, "connections.toml"),
    QUICKTHORN_SAVED_SEARCHES_FILE: join(isolation, "saved-searches.json"),
    QUICKTHORN_FOLDER_SUGGESTIONS_FILE: join(isolation, "folder-suggestions.toml"),
    WEBVIEW2_USER_DATA_FOLDER: join(isolation, "webview"),
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
  };
  delete env.QUICKTHORN_UI_AUTORUN;
  desktop = spawn(binary, [source], { windowsHide: true, stdio: "ignore", env });
  let launchError;
  desktop.once("error", (error) => {
    launchError = error;
  });
  const deadline = Date.now() + 30_000;
  let attachError;
  while (!browser && Date.now() < deadline) {
    if (launchError) throw launchError;
    if (desktop.exitCode != null) throw new Error(`Quickthorn exited with code ${desktop.exitCode}`);
    try {
      browser = await chromium.connectOverCDP(`http://127.0.0.1:${port}`, { timeout: 1000 });
    } catch (error) {
      attachError = error;
      await wait(250);
    }
  }
  if (!browser) throw new Error("WebView2 did not publish its debugging endpoint", { cause: attachError });
  const context = browser.contexts()[0];
  const page = context.pages()[0] ?? (await context.waitForEvent("page"));
  const keyboard = page.keyboard;
  const by = (id) => page.getByTestId("multi-rename-" + id);
  await expect(page.getByTestId("pane-left-rows").getByRole("option", { name: files[0] })).toBeVisible();
  await keyboard.press("Control+a");
  await keyboard.press("Control+m");
  await expect(by("mask")).toBeFocused();
  await expect(by("rows").locator("tbody tr")).toHaveCount(files.length);
  await expect(by("apply")).toBeDisabled();
  await expect(by("undo")).toBeHidden();
  for (const token of ["P", "YMD", "C", "E"]) {
    if (token !== "P") await keyboard.type(token === "E" ? "." : "_");
    await by("token-" + token).click();
  }
  await by("dates").click();
  await by("date-iso").click();
  await by("counter-width").fill("3");
  await expect(by("after-0")).toHaveText(/^Reports_\d{4}-\d{2}-\d{2}_001\.txt$/);
  await expect(by("sample")).toContainText("001, 002, 003");
  await expect(by("apply")).toBeEnabled();
  const geometry = () =>
    by("overlay").evaluate((dialog) => {
      const form = dialog.querySelector("form").getBoundingClientRect();
      const table = dialog.querySelector("table").getBoundingClientRect();
      return { stacked: form.bottom <= table.top, overflow: dialog.scrollWidth > dialog.clientWidth };
    });
  await page.setViewportSize({ width: 1280, height: 800 });
  await expect.poll(geometry).toEqual({ stacked: false, overflow: false });
  await expect(by("footer").evaluate(node => node.scrollHeight <= node.clientHeight)).resolves.toBe(true);
  await page.setViewportSize({ width: 860, height: 700 });
  await expect.poll(geometry).toEqual({ stacked: true, overflow: false });
  await by("counter-step").fill("0");
  await expect(by("filter-issues")).toContainText("3");
  await by("filter-changes").click();
  await expect(by("rows").locator("tbody tr")).toHaveCount(0);
  await expect(by("apply")).toBeDisabled();
  await by("filter-issues").click();
  await by("edit-1").click();
  const correction = by("after-1").getByRole("textbox");
  await correction.fill("Notes_final.txt");
  await correction.press("Enter");
  await expect(by("filter-issues")).toContainText("2");
  await expect(by("apply")).toBeDisabled();
  await by("counter-step").fill("2");
  await expect(by("filter-issues")).toContainText("0");
  await by("filter-all").click();
  await expect(by("after-1")).toHaveText("Notes_final.txt");
  await expect(by("after-2")).toHaveText(/_005\.txt$/);
  await expect(by("apply")).toBeEnabled();
  const destinations = await Promise.all(files.map((_, i) => by("after-" + i).innerText()));
  await by("apply").click();
  await expect(by("undo")).toBeEnabled({ timeout: 15_000 });
  expect((await readdir(source)).sort()).toEqual([...destinations].sort());
  for (const [i, name] of destinations.entries())
    expect(await readFile(join(source, name), "utf8")).toBe(files[i]);
  await by("undo").click();
  await expect.poll(async () => (await readdir(source)).sort()).toEqual(files);
  for (const name of files) expect(await readFile(join(source, name), "utf8")).toBe(name);
  console.log("Verified multi-rename and undo");
} finally {
  await browser?.close().catch(() => undefined);
  if (desktop?.pid && desktop.exitCode == null) {
    await promisify(execFile)("taskkill.exe", ["/PID", String(desktop.pid), "/T", "/F"], {
      windowsHide: true,
    }).catch(() => {
      desktop.kill();
    });
  }
  await rm(isolation, { recursive: true, force: true, maxRetries: 8, retryDelay: 250 });
}
