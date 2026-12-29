/** Verify Git and SVN badges in the Windows file pane against local repositories. */
import { execFile, spawn } from "node:child_process";
import { appendFile, mkdir, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:net";
import { pathToFileURL } from "node:url";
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
  const source = root;
  const run = (binary, args, cwd = root) => promisify(execFile)(binary, args, { cwd, windowsHide: true });
  const repository = join(isolation, "repository");
  const wc = join(root, "working-copy");
  await appendFile(settingsFile, '\n[vcs]\ngit = true\nsvn = true\n');
  await run("git", ["init"]);
  await run("git", ["add", "alpha.txt"]);
  await run("git", ["-c", "user.name=Quickthorn", "-c", "user.email=fixture@example.invalid",
    "-c", "commit.gpgsign=false", "commit", "-m", "fixture"]);
  await appendFile(join(root, "alpha.txt"), "edit");
  await mkdir(join(root, "new-folder"));
  await writeFile(join(root, "new-folder", "child"), "new");
  await run("svnadmin", ["create", repository]);
  await run("svn", ["checkout", pathToFileURL(repository).href, wc]);
  await mkdir(join(wc, "new-folder"));
  await writeFile(join(wc, "added.txt"), "scheduled");
  await run("svn", ["add", "added.txt"], wc);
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
  const rows = page.getByTestId("pane-left-rows");
  const option = name => rows.getByRole("option", { name, exact: true });
  const badge = name => option(name).locator(".row__git-marker");
  async function check(name, text, label, token) {
    await expect(badge(name)).toHaveText(text);
    await expect(badge(name)).toHaveAttribute("title", label);
    const matches = await badge(name).evaluate((badge, token) => {
      const probe = document.createElement("span");
      probe.style.color = "var(--" + token + ")";
      badge.after(probe);
      try {
        const letter = badge.querySelector('[data-vcs-mark]:not([data-vcs-mark=" "])');
        return getComputedStyle(probe).color === getComputedStyle(letter).color;
      } finally { probe.remove(); }
    }, token);
    expect(matches).toBe(true);
  }
  await expect(page.getByTestId("pane-left-vcs-header")).toHaveText("Git");
  await check("new-folder", "N", "Untracked", "file-color-blue");
  await check("alpha.txt", "M", "Staged: no change, Unstaged: Modified", "attention");
  await option("working-copy").dblclick();
  await expect(page.getByTestId("pane-left-vcs-header")).toHaveText("SVN");
  await check("new-folder", "N", "Unversioned", "file-color-blue");
  await check("added.txt", "A", "Added", "file-color-green");
  console.log("Verified live Git and SVN file and folder badges in WebView2.");
} finally {
  await browser?.close().catch(() => undefined);
  if (desktop?.pid && desktop.exitCode == null) {
    await promisify(execFile)("taskkill.exe", ["/PID", String(desktop.pid), "/T", "/F"], { windowsHide: true }).catch(() => {
      desktop.kill();
    });
  }
  await rm(isolation, { recursive: true, force: true, maxRetries: 8, retryDelay: 250 });
}
