/** Run from the checkout with QUICKTHORN_DESKTOP_BIN set to the freshly built Windows executable. */
import { execFile, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import { appendFile, mkdir, mkdtemp, readFile, realpath, rm, stat, writeFile } from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { basename, dirname, join, relative } from "node:path";
import { setTimeout as wait } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { chromium, expect } from "@playwright/test";
import { createSmokeFixture } from "./helpers/fixture.ts";

if (process.platform !== "win32") throw new Error("This native GUI journey requires Windows WebView2");
if (!process.env.QUICKTHORN_DESKTOP_BIN) throw new Error("Set QUICKTHORN_DESKTOP_BIN to the freshly built Quickthorn Windows executable");
const binary = await realpath(process.env.QUICKTHORN_DESKTOP_BIN);
if (!(await stat(binary)).isFile()) throw new Error(`QUICKTHORN_DESKTOP_BIN is not a file: ${binary}`);
const hash = createHash("sha256");
for await (const chunk of createReadStream(binary)) hash.update(chunk);

const sessionEvidence = fileURLToPath(new URL(
  "../../../../.forge/sessions/20261202T144803Z-command-dock-0bb262/native-command-dock/",
  import.meta.url,
));
await mkdir(sessionEvidence, { recursive: true });
const evidence = await mkdtemp(join(sessionEvidence, "run-"));
const journal = join(evidence, "journey.md");
await writeFile(journal, [
  "# Native Command Dock journey",
  "",
  `Run started ${new Date().toISOString()}`,
  `Binary \`${binary}\``,
  `SHA-256 \`${hash.digest("hex")}\``,
  "",
].join("\n"));

async function record(message) {
  console.log(message);
  await appendFile(journal, `\n- ${message}\n`);
}

const runFile = promisify(execFile);
const fixture = await createSmokeFixture();
const { isolation } = fixture;
const root = await realpath(fixture.root);
const workFolder = join(root, "dock-work");
const historyFile = join(isolation, "cmdline_history.json");
const sample = "O'Brien & notes.txt";
const created = "dock-result.txt";
const payload = "Command Dock fixture";
const createLine = `Add-Content -Encoding ascii -LiteralPath '${created}' -Value '${payload}'; Write-Output 'Created ${created}'`;
const stderrLine = "1..30 | ForEach-Object { [Console]::Error.WriteLine(\"Fixture error on stderr $_\") }; exit 7";
const silentLine = "$null = 'silent fixture'";
const stoppedFile = "should-not-finish.txt";
const longLine = `Write-Output "Waiting in the fixture (PID $PID)"; Start-Sleep -Seconds 40; Set-Content -LiteralPath '${stoppedFile}' -Value 'unexpected'`;
const psQuote = (value) => `'${value.replaceAll("'", "''")}'`;

let desktop;
let browser;
let page;
let phase = "launch";
let exited = false;
let launchError;
let stderr = "";

// Windows chrome is outside the browser target. Resize only the launched
// process's own window and measure the resulting WebView2 client area.
async function resizeWindow(width, height) {
  const command = `
    $ErrorActionPreference = 'Stop'
    Add-Type @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
public static class QuickthornJourneyWindow {
    [StructLayout(LayoutKind.Sequential)]
    private struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] private static extern IntPtr SetThreadDpiAwarenessContext(IntPtr value);
    [DllImport("user32.dll")] private static extern uint GetDpiForWindow(IntPtr window);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool GetWindowRect(IntPtr window, out Rect bounds);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool GetClientRect(IntPtr window, out Rect bounds);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int width, int height, uint flags);
    public static void Resize(IntPtr window, int width, int height) {
        SetThreadDpiAwarenessContext(new IntPtr(-4));
        Rect outer, client;
        if (!GetWindowRect(window, out outer) || !GetClientRect(window, out client))
            throw new Win32Exception(Marshal.GetLastWin32Error());
        double scale = GetDpiForWindow(window) / 96.0;
        if (scale == 0) throw new InvalidOperationException("The Quickthorn window has no DPI.");
        int outerWidth = (int)Math.Round(width * scale) + outer.Right - outer.Left - client.Right;
        int outerHeight = (int)Math.Round(height * scale) + outer.Bottom - outer.Top - client.Bottom;
        // Keep the window in place and preserve focus and stacking order.
        if (!SetWindowPos(window, IntPtr.Zero, 0, 0, outerWidth, outerHeight, 0x16))
            throw new Win32Exception(Marshal.GetLastWin32Error());
    }
}
'@
    $window = (Get-Process -Id ${desktop.pid}).MainWindowHandle
    if ($window -eq 0) { throw 'Quickthorn has no main window' }
    [QuickthornJourneyWindow]::Resize($window, ${width}, ${height})
  `;
  await runFile("powershell.exe", ["-NoProfile", "-NonInteractive", "-EncodedCommand",
    Buffer.from(command, "utf16le").toString("base64")], { windowsHide: true, timeout: 10_000 });
  await expect.poll(() => page.evaluate(() => [innerWidth, innerHeight])).toEqual([width, height]);
}

async function captureLayout(name, width, height, controls) {
  for (const control of controls) await expect(control).toBeInViewport({ ratio: 0.99 });
  const geometry = await page.evaluate(() => ({
    width: innerWidth,
    height: innerHeight,
    scrollWidth: document.documentElement.scrollWidth,
    scrollHeight: document.documentElement.scrollHeight,
    deviceScale: devicePixelRatio,
  }));
  expect([geometry.width, geometry.height]).toEqual([width, height]);
  if (geometry.scrollHeight > height || geometry.scrollWidth > width) {
    const overflow = await page.evaluate(() => Array.from(document.querySelectorAll("body *"))
      .filter(el => el.getBoundingClientRect().top >= innerHeight &&
        getComputedStyle(el).position === "absolute")
      .slice(-5).map(el => ({ tag: el.tagName, class: el.className,
        top: el.getBoundingClientRect().top, containingBlock: el.offsetParent?.className })));
    await record(`Unexpected document overflow at ${name}: ${JSON.stringify({ geometry, overflow })}`);
  }
  expect(geometry.scrollWidth).toBeLessThanOrEqual(width);
  expect(geometry.scrollHeight).toBeLessThanOrEqual(height);
  await page.screenshot({ path: join(evidence, name), scale: "css", animations: "disabled" });
  await record(`[${name}](${name}) shows the native ${width}×${height} client area at ${geometry.deviceScale}× display scale. The dock, panes and visible controls fit without page scrolling.`);
}

try {
  await mkdir(workFolder);
  await writeFile(join(workFolder, sample), "Selected insertion fixture\n");
  await appendFile(fixture.settingsFile, '\n[tools]\nshell = "powershell.exe"\n');

  const listener = createServer();
  await new Promise((done, reject) => listener.once("error", reject).listen(0, "127.0.0.1", done));
  const { port } = listener.address();
  await new Promise((done) => listener.close(done));
  const env = {
    ...process.env,
    QUICKTHORN_SETTINGS_FILE: fixture.settingsFile,
    QUICKTHORN_KEYMAP_FILE: join(isolation, "keymap.toml"),
    QUICKTHORN_SESSION_FILE: join(isolation, "session.toml"),
    QUICKTHORN_QUEUE_DIR: join(isolation, "queue"),
    QUICKTHORN_HOTLIST_FILE: join(isolation, "hotlist.toml"),
    QUICKTHORN_CONNECTIONS_FILE: join(isolation, "connections.toml"),
    QUICKTHORN_SAVED_SEARCHES_FILE: join(isolation, "saved-searches.json"),
    QUICKTHORN_FOLDER_SUGGESTIONS_FILE: join(isolation, "folder-suggestions.toml"),
    WEBVIEW2_USER_DATA_FOLDER: join(isolation, "webview"),
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
  };
  delete env.QUICKTHORN_UI_AUTORUN;
  delete env.QUICKTHORN_E2E_PANE_CAPACITY_GATE;
  delete env.QUICKTHORN_E2E_LIST_STALL_PATH;
  desktop = spawn(binary, [root], { windowsHide: true, stdio: ["ignore", "ignore", "pipe"], env });
  desktop.once("error", (error) => { launchError = error; });
  desktop.once("exit", () => { exited = true; });
  desktop.stderr.setEncoding("utf8").on("data", (chunk) => { stderr = (stderr + chunk).slice(-6000); });

  const endpoint = `http://127.0.0.1:${port}`;
  let attachError;
  const deadline = Date.now() + 30_000;
  while (!browser && Date.now() < deadline) {
    if (launchError) throw launchError;
    if (exited) throw new Error(`Quickthorn exited before WebView2 attached (code ${desktop.exitCode})`);
    try {
      browser = await chromium.connectOverCDP(endpoint, { timeout: 1000 });
    } catch (error) {
      attachError = error;
      await wait(250);
    }
  }
  if (!browser) throw new Error("WebView2 did not publish its debugging endpoint", { cause: attachError });
  const context = browser.contexts()[0];
  page = context.pages()[0] ?? await context.waitForEvent("page", { timeout: 10_000 });
  page.setDefaultTimeout(10_000);

  const leftRows = page.getByTestId("pane-left-rows");
  const rightRows = page.getByTestId("pane-right-rows");
  const leftFile = (name) => leftRows.getByRole("option", { name, exact: true });
  const rightFile = (name) => rightRows.getByRole("option", { name, exact: true });
  const dock = page.getByTestId("command-dock");
  const input = page.getByTestId("command-dock-input");
  const prompt = page.getByTestId("command-dock-prompt");
  const output = page.getByTestId("command-dock-output");
  const drawer = page.getByRole("region", { name: "Command output" });
  const lines = page.getByTestId("command-dock-lines");
  const historyButton = page.getByTestId("command-dock-history");
  const history = page.locator("#command-dock-suggestions");
  const bar = page.getByTestId("function-key-bar");
  const palette = page.getByRole("dialog", { name: "Command palette" });
  const closeDrawer = drawer.getByRole("button", { name: "Close", exact: true });
  const shellMode = dock.locator("#command-dock-mode");
  const expectPath = (path) => expect.poll(async () =>
    (await prompt.getAttribute("title"))?.toLowerCase()).toBe(path.toLowerCase());
  const send = async (line) => {
    await input.fill(line);
    await page.keyboard.press("Enter");
    await expect(input).toHaveValue("");
  };
  const focusDock = async () => {
    await page.keyboard.press("Control+Backquote");
    await expect(input).toBeFocused();
  };
  const choosePalette = async (title) => {
    await page.keyboard.press("Control+p");
    const filter = palette.getByRole("textbox");
    await expect(filter).toBeFocused();
    await filter.fill(title);
    await expect(palette.getByRole("option", { name: new RegExp(title, "i") })).toHaveAttribute("aria-selected", "true");
    await page.keyboard.press("Enter");
    await expect(palette).toBeHidden();
    await expect(input).toBeFocused();
  };
  const chooseRun = async (line) => {
    const select = drawer.getByRole("combobox", { name: "Run" });
    const option = select.locator("option").filter({ hasText: line });
    await expect(option).toHaveCount(1);
    await select.selectOption(await option.getAttribute("value"));
    await expect(select.locator("option:checked")).toContainText(line);
  };

  await expect(leftFile("dock-work")).toBeVisible();
  expect(new URL(page.url()).hostname, "The page must come from the packaged Quickthorn WebView").toBe("tauri.localhost");
  const entry = await page.locator('script[type="module"][src]').getAttribute("src");
  const stylesheet = await page.locator('link[rel="stylesheet"][href]').getAttribute("href");
  expect(entry).toMatch(/^\.\/assets\/index-[\w-]+\.js$/);
  expect(stylesheet).toMatch(/^\.\/assets\/index-[\w-]+\.css$/);
  const dist = await readFile(new URL("../dist/index.html", import.meta.url), "utf8");
  expect(dist, "The executable must embed the current frontend build").toContain(`src="${entry}"`);
  expect(dist, "The executable must embed the current stylesheet").toContain(`href="${stylesheet}"`);
  await record(`The packaged webview loaded ${entry} and ${stylesheet} from the current production build.`);
  await resizeWindow(1280, 800);
  await leftFile("dock-work").dblclick();
  await expect(leftFile(sample)).toBeVisible();
  await expectPath(workFolder);
  await expect(rightFile("dock-work")).toBeVisible();
  await captureLayout("normal-idle-1280x800.png", 1280, 800,
    [leftRows, rightRows, bar, input, historyButton]);
  await record(`Attached to packaged Quickthorn at ${new URL(page.url()).origin}. The left pane entered dock-work and the right pane stayed in its parent.`);

  phase = "discover the dock and insert the selected item";
  await leftFile(sample).click();
  await choosePalette("Focus Command Dock");
  await expect(shellMode).toHaveText(/^powershell\.exe$/i);
  await expect(input).toHaveAttribute("placeholder", /\S/);
  await page.keyboard.press("Tab");
  await expect(historyButton).toBeFocused();
  await page.keyboard.press("Shift+Tab");
  await expect(input).toBeFocused();
  await input.fill("no-such-fixture-command-xyz");
  await page.keyboard.press("Tab");
  await expect(dock.getByText("No completions", { exact: true })).toBeVisible();
  await expect(input).toBeFocused();
  await page.keyboard.type("x");
  await expect(input).toHaveValue("no-such-fixture-command-xyzx");
  await input.fill("");
  await page.keyboard.press("Escape");
  await expect(leftRows).toBeFocused();
  await page.keyboard.press("Control+Enter");
  await expect(input).toBeFocused();
  await expect(input).toHaveValue(psQuote(sample));
  await input.fill("");
  await page.keyboard.press("Escape");
  await choosePalette("Insert Folder Path in Command Dock");
  await expect(input).toHaveValue(psQuote(workFolder));
  await input.fill("Get-Content -LiteralPath ");
  await page.keyboard.press("End");
  await page.keyboard.press("Control+Shift+Enter");
  const originalDraft = `Get-Content -LiteralPath ${psQuote(join(workFolder, sample))}`;
  await expect(input).toHaveValue(originalDraft);
  await page.keyboard.press("Escape");
  await expect(leftRows).toBeFocused();
  await record("Found Focus Command Dock and Insert Folder Path in the palette. Ctrl+Enter inserted the quoted cursor name and Ctrl+Shift+Enter appended its quoted path at the input caret.");

  phase = "preserve a separate draft for each tab";
  const originalTab = await leftRows.getAttribute("data-tab");
  expect(originalTab).toBeTruthy();
  await page.keyboard.press("Control+t");
  await expect.poll(async () => {
    const tab = await leftRows.getAttribute("data-tab");
    return Boolean(tab && tab !== originalTab);
  }).toBe(true);
  const secondTab = await leftRows.getAttribute("data-tab");
  await focusDock();
  await expect(input).toHaveValue("");
  const secondDraft = "Write-Output 'second tab draft'";
  await input.fill(secondDraft);
  await page.keyboard.press("Escape");
  await expect(leftRows).toBeFocused();
  await page.keyboard.press("Control+Tab");
  await expect(leftRows).toHaveAttribute("data-tab", originalTab);
  await focusDock();
  await expect(input).toHaveValue(originalDraft);
  await page.keyboard.press("Escape");
  await page.keyboard.press("Control+Tab");
  await expect(leftRows).toHaveAttribute("data-tab", secondTab);
  await focusDock();
  await expect(input).toHaveValue(secondDraft);
  await page.keyboard.press("Escape");
  await page.keyboard.press("Control+Tab");
  await expect(leftRows).toHaveAttribute("data-tab", originalTab);
  await focusDock();
  await record("Escape returned focus to the left file list. Two tabs kept their own draft text when reopened with Ctrl+`.");

  phase = "run a real shell command and refresh the originating list";
  await expect(leftFile(created)).toHaveCount(0);
  await expect(stat(join(workFolder, created))).rejects.toHaveProperty("code", "ENOENT");
  await send(createLine);
  await expect(drawer).toBeVisible();
  await expect(lines.locator('[data-stream="stdout"]')).toHaveText(`Created ${created}`);
  await expect(drawer.getByText("Exit 0", { exact: true })).toBeVisible();
  expect(await readFile(join(workFolder, created), "utf8")).toBe(`${payload}\r\n`);
  await expect(leftFile(created)).toBeVisible();
  await expect(rightFile(created)).toHaveCount(0);
  await expect(stat(join(root, created))).rejects.toHaveProperty("code", "ENOENT");
  await record("Enter ran PowerShell in dock-work. The drawer showed stdout and Exit 0, the file contained the expected bytes, and the originating file list showed dock-result.txt without a manual refresh.");
  await captureLayout("normal-output-1280x800.png", 1280, 800,
    [leftRows, rightRows, bar, input, historyButton, output, drawer, lines, closeDrawer]);
  await page.keyboard.press("Escape");
  await expect(drawer).toBeHidden();
  await page.keyboard.press("Escape");
  await expect(leftRows).toBeFocused();

  phase = "recall and forget the recorded command";
  await focusDock();
  await input.fill("unfinished command");
  await page.keyboard.press("ArrowUp");
  await expect(input).toHaveValue(createLine);
  await page.keyboard.press("ArrowDown");
  await expect(input).toHaveValue("unfinished command");
  await page.keyboard.press("Alt+F8");
  await expect(history).toBeVisible();
  const recall = history.getByText(createLine, { exact: true });
  await expect(recall).toBeVisible();
  await page.keyboard.press("ArrowDown");
  await expect(history.locator("[data-dock-history-choice]:focus")).toContainText(createLine);
  await page.keyboard.press("Enter");
  await expect(history).toBeHidden();
  await expect(input).toHaveValue(createLine);
  await expect(drawer).toBeHidden();
  const storedHistory = async () => JSON.parse(await readFile(historyFile, "utf8")).entries;
  await expect.poll(async () => (await storedHistory()).map(({ line }) => line)).toContain(createLine);
  await page.keyboard.press("Alt+F8");
  const forget = history.getByRole("button", { name: `Forget ${createLine}`, exact: true });
  await forget.click();
  await expect(forget).toHaveCount(0);
  await expect.poll(async () => (await storedHistory()).map(({ line }) => line)).not.toContain(createLine);
  await expect(input).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(history).toBeHidden();
  await record("Up and Down recalled the saved command and restored the unfinished draft. Alt+F8 opened history, picking populated the input, and Forget removed the entry from the UI and isolated history file.");

  phase = "navigate with cd and return focus";
  await send("cd ..");
  await expectPath(root);
  await expect(leftFile("alpha.txt")).toBeVisible();
  await expect(leftFile(sample)).toHaveCount(0);
  await expect(drawer).toBeHidden();
  await page.keyboard.press("Escape");
  await expect(leftRows).toBeFocused();
  await record("cd .. moved the originating pane to the fixture parent and displayed its listing. Escape returned focus to that pane.");

  phase = "fit the minimum window and recover from stderr";
  await resizeWindow(900, 480);
  await focusDock();
  await send(stderrLine);
  await expect(drawer.getByText("Exit 7", { exact: true })).toBeVisible();
  const finalError = lines.locator('[data-stream="stderr"]').last();
  await expect(finalError).toContainText("Fixture error on stderr 30");
  await expect(finalError).toBeInViewport({ ratio: 0.99 });
  await expect.poll(() => lines.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThanOrEqual(2);
  expect(await readFile(join(workFolder, created), "utf8")).toBe(`${payload}\r\n`);
  await captureLayout("minimum-stderr-900x480.png", 900, 480,
    [leftRows, rightRows, bar, input, historyButton, output, drawer, lines, closeDrawer,
      drawer.getByRole("button", { name: "Copy" }), drawer.getByRole("button", { name: "Open in terminal" })]);
  await closeDrawer.click();
  await expect(drawer).toBeHidden();
  await expect(output).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(leftRows).toBeFocused();
  await record("A real stderr line opened the drawer with Exit 7. Close restored focus to Output, and Escape returned focus to the left file list.");

  phase = "silent success and history at the minimum size";
  await focusDock();
  await send(silentLine);
  await expect(dock.getByRole("status").filter({ hasText: /^Done in / })).toBeVisible();
  await expect(drawer).toBeHidden();
  await page.keyboard.press("Alt+F8");
  await expect(history.getByText(silentLine, { exact: true })).toBeVisible();
  await page.keyboard.press("ArrowDown");
  const recent = history.locator("[data-dock-history-choice]:focus");
  await expect(recent).toContainText(silentLine);
  await expect(recent).toBeVisible();
  await captureLayout("minimum-history-900x480.png", 900, 480,
    [leftRows, rightRows, bar, input, output, historyButton, history, recent]);
  await page.keyboard.press("Escape");
  await expect(history).toBeHidden();
  await record("Silent success displayed Done in … without opening the drawer. The history popover remained usable at the minimum size.");

  phase = "stop a running shell";
  await send(longLine);
  const stop = dock.getByRole("button", { name: "Stop", exact: true });
  await expect(stop).toBeEnabled();
  await captureLayout("minimum-running-inline-900x480.png", 900, 480, [rightRows, input, stop, output]);
  await output.click();
  await expect(drawer.getByText("Running", { exact: true })).toBeVisible();
  await expect(stop).toHaveCount(1);
  await expect(dock.getByText(/^Done in /)).toHaveCount(0);
  expect((await input.boundingBox()).width).toBeGreaterThanOrEqual(240);
  const runningLine = lines.locator('[data-stream="stdout"]');
  const pidLine = /^Waiting in the fixture \(PID ([1-9]\d*)\)$/;
  await expect(runningLine).toHaveText(pidLine);
  const shellPid = Number(pidLine.exec(await runningLine.innerText())[1]);
  await captureLayout("minimum-running-900x480.png", 900, 480,
    [leftRows, rightRows, bar, input, output, drawer, runningLine, stop]);
  process.kill(shellPid, 0); // Confirm this was a live OS process before using Stop.
  await stop.click();
  await expect(drawer.getByText("Stopped", { exact: true })).toBeVisible();
  await expect(dock.getByText(/^Done in /)).toHaveCount(0);
  await page.screenshot({ path: join(evidence, "minimum-stopped-900x480.png"), scale: "css" });
  await expect(stop).toHaveCount(0);
  await expect.poll(() => {
    try {
      process.kill(shellPid, 0);
      return true;
    } catch (error) {
      if (error.code !== "ESRCH") throw error;
      return false;
    }
  }).toBe(false);
  await expect(stat(join(root, stoppedFile))).rejects.toHaveProperty("code", "ENOENT");
  await expect(output).toBeFocused();
  await chooseRun(stderrLine);
  await expect(finalError).toContainText("Fixture error on stderr 30");
  await closeDrawer.click();
  await page.keyboard.press("Escape");
  await expect(leftRows).toBeFocused();
  await record("Stop ended the live PowerShell PID printed in stdout. The final file was absent, and the earlier error was still available from the run selector.");

  phase = "return focus to the right pane";
  await rightFile("alpha.txt").click();
  await focusDock();
  await page.keyboard.press("Escape");
  await expect(rightRows).toBeFocused();
  await record("The same dock shortcut and Escape returned focus to the right file list when that pane opened the dock.");

  phase = "insert and recall immediately after switching panes";
  await leftFile("beta.txt").click();
  await page.keyboard.press("Control+Enter");
  await expect(input).toBeFocused();
  await expect(input).toHaveValue(psQuote("beta.txt"));
  await input.fill("");
  await page.keyboard.press("Escape");
  await expect(leftRows).toBeFocused();
  await rightFile("alpha.txt").click();
  await page.keyboard.press("Alt+F8");
  await expect(history).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(history).toBeHidden();
  await page.keyboard.press("Escape");
  await expect(rightRows).toBeFocused();
  await record("Insert Name and History both followed an immediate pane switch.");

  phase = "announce a command that fails without printing";
  await focusDock();
  await send("exit 3");
  await expect(drawer.getByText("Exit 3", { exact: true })).toBeVisible();
  await expect(drawer.getByText("No output", { exact: true })).toBeVisible();
  await record("A silent exit 3 opened its own drawer with the exit code and an empty output view.");

  phase = "announce background failure while leaving browsing uninterrupted";
  await page.keyboard.press("Escape");
  await expect(drawer).toBeHidden();
  await input.focus();
  const release = "release-background-command.txt";
  const background = `$deadline = [DateTime]::UtcNow.AddSeconds(30); while (!(Test-Path -LiteralPath '${release}') -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 100 }; exit 9`;
  await send(background);
  const secondRun = "Set-Content -Encoding ascii -LiteralPath 'newer-run.txt' -Value 'finished'";
  await send(secondRun);
  await expect.poll(async () => (await storedHistory()).find(entry => entry.line === secondRun)?.last_exit_code).toBe(0);
  expect(await readFile(join(root, "newer-run.txt"), "utf8")).toBe("finished\r\n");
  await page.keyboard.press("Escape");
  await expect(rightRows).toBeFocused();
  await writeFile(join(root, release), "finish");
  await expect(output).toHaveAccessibleName(/Exit 9/i);
  await expect(drawer).toBeHidden();
  await expect(rightRows).toBeFocused();
  await captureLayout("minimum-background-failure-900x480.png", 900, 480, [rightRows, output]);
  await output.click();
  await expect(drawer.getByText("Exit 9", { exact: true })).toBeVisible();
  await record("An older background run failed after a newer run had succeeded. Output announced Exit 9, left the right file list focused, and opened the failing run on request.");
  await closeDrawer.click();
  await input.focus();
  phase = "complete a filename and edit a confirmation without executing";
  await input.fill("Get-Content al");
  await page.keyboard.press("End");
  await page.keyboard.press("Tab");
  await expect(input).toHaveValue(/alpha\.txt/);
  await expect(history).toContainText("alpha.txt");
  await captureLayout("minimum-completion-900x480.png", 900, 480, [rightRows, input, history]);
  await page.keyboard.press("Escape");
  await expect(history).toBeHidden();
  const missing = "never-created-command-dock-fixture";
  await input.fill(`Remove-Item -Recurse -LiteralPath '${missing}'`);
  await page.keyboard.press("Enter");
  await expect(shellMode).toHaveText("Enter to confirm");
  const commandToConfirm = dock.locator(".command-dock__confirm-line");
  await expect(commandToConfirm).toHaveText(`Remove-Item -Recurse -LiteralPath '${missing}'`);
  await expect(dock.getByText(/^Done in /)).toHaveCount(0);
  expect((await historyButton.boundingBox()).height).toBeLessThanOrEqual((await dock.locator(".command-dock__row").boundingBox()).height);
  await captureLayout("minimum-confirmation-900x480.png", 900, 480, [rightRows, input, shellMode, commandToConfirm]);
  await input.fill("Write-Output 'edited'");
  await expect(shellMode).not.toContainText("confirm");
  await expect.poll(async () => (await storedHistory()).some(({ line }) => line.includes(missing))).toBe(false);
  await record("Tab inserted the matching filename. The first Enter on a recursive remove showed confirmation. Editing cleared the warning and the command stayed out of history.");
} catch (error) {
  await appendFile(journal, `\n## Failed during ${phase}\n\n\`\`\`text\n${error.stack ?? error}\n${stderr}\n\`\`\`\n`);
  if (page) await page.screenshot({ path: join(evidence, "failure.png"), timeout: 3000 }).catch(() => undefined);
  console.error(`Native journey failed during ${phase}. Evidence: ${journal}`);
  throw error;
} finally {
  try {
    if (desktop?.pid && !exited) {
      // Include only this run's descendants, in case failure left a shell running.
      try {
        await runFile("taskkill.exe", ["/PID", String(desktop.pid), "/T", "/F"], {
          windowsHide: true, timeout: 5000,
        });
      } catch (error) {
        if (!exited) throw error;
      }
    }
  } finally {
    await browser?.close();
    const resolved = await realpath(isolation);
    if (dirname(resolved) !== await realpath(tmpdir()) || !basename(resolved).startsWith("quickthorn-pw-iso-")) {
      throw new Error(`Refusing to remove unexpected fixture path: ${resolved}`);
    }
    await rm(resolved, { recursive: true, force: true, maxRetries: 8, retryDelay: 150 });
  }
}

await record("Windows WebView2 Command Dock product journey passed");
console.log(`Evidence: ${relative(process.cwd(), journal)}`);
