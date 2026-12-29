/** Drive the transfer dialog in native Windows WebView2 using only keyboard input. */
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
  const source = join(root, "fixture");
  const destination = join(isolation, "destination");
  const files = { "included.rs": "copied payload", "excluded.txt": "unchanged" };
  await mkdir(source);
  await mkdir(destination);
  for (const [name, content] of Object.entries(files)) await writeFile(join(source, name), content);
  const listener = createServer();
  await new Promise((resolve, reject) => listener.once("error", reject).listen(0, "127.0.0.1", resolve));
  const { port } = listener.address();
  await new Promise(resolve => listener.close(resolve));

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
  desktop.once("error", error => { launchError = error; });
  const deadline = Date.now() + 30_000;
  let attachError;
  while (!browser && Date.now() < deadline) {
    if (launchError) throw launchError;
    if (desktop.exitCode != null) throw new Error(`Quickthorn exited with code ${desktop.exitCode}`);
    try {
      browser = await chromium.connectOverCDP(`http://127.0.0.1:${port}`, { timeout: 1000 });
    } catch (error) { attachError = error; await wait(250); }
  }
  if (!browser) throw new Error("WebView2 did not publish its debugging endpoint", { cause: attachError });
  const context = browser.contexts()[0];
  const page = context.pages()[0] ?? await context.waitForEvent("page");
  const keyboard = page.keyboard;
  await expect(page.getByTestId("pane-left-rows").getByRole("option", { name: "included.rs" })).toBeVisible();
  // Compare rendered controls, including the effect of dialog-specific CSS.
  const fieldStyle = locator => locator.evaluate(element => {
    const style = getComputedStyle(element);
    const { height, borderRadius, backgroundColor, outline, boxShadow, backgroundImage } = style;
    return { height, borderRadius, backgroundColor, outline, boxShadow, backgroundImage };
  });
  await keyboard.press("Alt+F7");
  const name = page.getByTestId("find-name-input");
  await expect(name).toBeFocused();
  const field = await fieldStyle(name);
  expect(field.outline).toContain("solid 1px");
  expect(field.boxShadow).toBe("none");
  const scope = page.getByTestId("find-scope");
  // History, text, match case, regex, scope.
  for (let i = 0; i < 5; i++) await keyboard.press("Tab");
  await expect(scope).toBeFocused();
  const dropdown = await fieldStyle(scope);
  expect(dropdown.backgroundImage).not.toBe("none");
  await keyboard.press("Escape");
  await expect(name).toBeHidden();
  await keyboard.press("Control+a");
  await keyboard.press("F5");
  const dialog = page.getByRole("dialog", { name: "Copy" });
  const target = dialog.getByRole("combobox", { name: "Destination" });
  await expect(target).toBeFocused();
  await expect.poll(() => fieldStyle(target)).toEqual(field);
  await keyboard.press("Control+a");
  await keyboard.type(destination);
  await expect(dialog.getByText("Directory: items keep their original names.")).toBeVisible();
  await keyboard.press("Tab");
  await expect(dialog.getByRole("textbox", { name: "Filter" })).toBeFocused();
  await expect.poll(() => fieldStyle(dialog.getByRole("textbox", { name: "Filter" }))).toEqual(field);
  await keyboard.type("*.rs");
  await expect(dialog.getByText("Include files: *.rs", { exact: false })).toBeVisible();
  await keyboard.press("Tab");
  const verify = dialog.getByRole("checkbox", { name: "Verify" });
  await expect(verify).toBeFocused();
  await expect(verify).toHaveCSS("outline", field.outline);
  await keyboard.press("Space");
  await expect(verify).toBeChecked();
  await keyboard.press("Tab");
  const speed = dialog.getByRole("combobox", { name: "Speed limit" });
  await expect(speed).toBeFocused();
  await expect.poll(() => fieldStyle(speed)).toEqual(dropdown);
  await keyboard.press("End");
  const custom = dialog.getByRole("textbox", { name: "Custom speed limit" });
  await expect(custom).toBeFocused();
  await keyboard.type("invalid");
  await expect(custom).toHaveAttribute("aria-invalid", "true");
  await expect(custom).toHaveCSS("outline", field.outline);
  await expect(custom).toHaveCSS("outline-offset", "-3px");
  await keyboard.press("Control+a");
  await keyboard.type("10M");
  await expect(dialog.getByText("Limited to 10 MB/s.", { exact: false })).toBeVisible();
  await keyboard.press("Enter");
  await expect(dialog).toBeHidden();
  // Assert the destination only once the job has settled, so an excluded file
  // still queued behind the included one cannot slip past the check.
  const jobs = () => page.evaluate(() => window.__TAURI_INTERNALS__.invoke("run_query", { query: "Jobs" }));
  await expect.poll(async () => (await jobs()).Jobs.map(job => job.state), { timeout: 30_000 }).toEqual(["Completed"]);
  const [job] = (await jobs()).Jobs;
  expect(job.transfer.verified_files).toBe(1);
  expect(job.transfer.filter_counts.files_excluded).toBe(1);
  const expected = Object.keys(files).filter(name => name.endsWith(".rs"));
  expect(await readdir(destination)).toEqual(expected);
  for (const name of expected) expect(await readFile(join(destination, name), "utf8")).toBe(files[name]);
  console.log(`Keyboard-only verified copy wrote only ${expected.join(", ")}.`);
} finally {
  await browser?.close().catch(() => undefined);
  if (desktop?.pid && desktop.exitCode == null) {
    await promisify(execFile)("taskkill.exe", ["/PID", String(desktop.pid), "/T", "/F"], { windowsHide: true }).catch(() => {
      desktop.kill();
    });
  }
  await rm(isolation, { recursive: true, force: true, maxRetries: 8, retryDelay: 250 });
}
