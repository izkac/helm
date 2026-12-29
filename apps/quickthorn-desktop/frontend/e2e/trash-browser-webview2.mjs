// Task 5.2 Windows desktop check over WebView2 CDP:
//   node apps/quickthorn-desktop/frontend/e2e/trash-browser-webview2.mjs <quickthorn-desktop.exe> [quickthorn-cli.exe]
//
// Proves on native Windows Recycle Bin against a single uniquely named temporary file:
// 1. Open Trash via the Locations switcher (`switcher-open-trash`).
// 2. Find the uniquely named file in the Trash panel and check fn-bar labels (F6, Shift+Delete, F8 disabled).
// 3. Press F8 on the Trash row -> opens Delete permanently from Trash confirmation, Escape keeps item.
// 4. Press Shift+Delete -> destructive guard asserts Trash route + core prompt text naming the unique file + "permanently", then cancels with Escape.
// 5. Restore the file via the Trash panel Restore button -> byte-identical file returns to its original path and disappears from Trash.
import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { once } from "node:events";
import { access, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { promisify } from "node:util";

const execFileAsync = promisify(execFile);

async function eventually(check, timeout = 20_000) {
  const deadline = Date.now() + timeout;
  for (;;) {
    try {
      return await check();
    } catch (error) {
      if (Date.now() >= deadline) throw error;
      await delay(120);
    }
  }
}

async function clickBox(page, selector) {
  const box = await eventually(async () => {
    const rect = await page.evaluate((sel) => {
      const el = document.querySelector(sel);
      if (!el) return null;
      el.scrollIntoView({ block: "nearest", inline: "nearest" });
      const r = el.getBoundingClientRect();
      if (r.width === 0 || r.height === 0) return null;
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    }, selector);
    assert(rect, `Waiting for clickable bounding box: ${selector}`);
    return rect;
  });
  await page.mouse.click(box.x, box.y);
}

async function freePort() {
  const server = createServer().listen(0, "127.0.0.1");
  await once(server, "listening");
  const port = server.address().port;
  server.close();
  await once(server, "close");
  return port;
}

async function main(argv) {
  assert.equal(process.platform, "win32", "This CDP check requires Windows WebView2");
  const binary = argv[0];
  assert(binary, "Pass the built quickthorn-desktop.exe as the first argument");
  const cliBinary = argv[1] ?? join(dirname(binary), "quickthorn-cli.exe");

  const { chromium } = await import("playwright-core");
  const isolation = await mkdtemp(join(tmpdir(), "quickthorn-trash-cdp-"));
  const root = await realpath(isolation).then((dir) => join(dir, "listing"));
  await mkdir(root, { recursive: true });

  const uniqueName = `quickthorn-cdp-trash-${process.pid}-${Date.now()}.txt`;
  const uniqueFile = join(root, uniqueName);
  const payload = `quickthorn-cdp-trash-restore-payload-${Date.now()}`;
  await writeFile(uniqueFile, payload, "utf8");

  // Move the uniquely named temp file into the real Windows Recycle Bin via quickthorn-cli.
  await execFileAsync(await realpath(cliBinary), ["trash", uniqueFile]);
  let stillThere = true;
  try {
    await access(uniqueFile);
  } catch {
    stillThere = false;
  }
  assert.equal(stillThere, false, "Fixture file must be moved to Windows Recycle Bin before opening desktop");

  const settingsFile = join(isolation, "settings.toml");
  await writeFile(settingsFile, 'version = 1\n[ui]\nfirst_run_seen = true\ntheme = "dark"\n');

  const localAppData = join(isolation, "local-app-data");
  const appData = join(isolation, "app-data");
  await mkdir(localAppData);
  await mkdir(appData);

  const port = await freePort();
  const childEnv = Object.fromEntries(
    Object.entries(process.env).filter(
      ([name]) => !/^(QUICKTHORN_|WEBVIEW2_|APPDATA$|LOCALAPPDATA$)/i.test(name),
    ),
  );

  const child = spawn(await realpath(binary), [root], {
    env: {
      ...childEnv,
      LOCALAPPDATA: localAppData,
      APPDATA: appData,
      WEBVIEW2_USER_DATA_FOLDER: join(isolation, "webview"),
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
      QUICKTHORN_SETTINGS_FILE: settingsFile,
      QUICKTHORN_SESSION_FILE: join(isolation, "session.toml"),
      QUICKTHORN_QUEUE_DIR: join(isolation, "queue"),
      QUICKTHORN_FOLDER_SUGGESTIONS_FILE: join(isolation, "folder-suggestions.toml"),
      QUICKTHORN_KEYMAP_FILE: join(isolation, "keymap.toml"),
      QUICKTHORN_HOTLIST_FILE: join(isolation, "hotlist.toml"),
      QUICKTHORN_CONNECTIONS_FILE: join(isolation, "connections.toml"),
      QUICKTHORN_SAVED_SEARCHES_FILE: join(isolation, "saved-searches.json"),
      QUICKTHORN_FAKE_CREDENTIALS: "1",
    },
    stdio: "ignore",
  });

  const url = `http://127.0.0.1:${port}`;
  let browser;
  let page;

  async function step(name, fn) {
    const out = await fn();
    console.log(`PASS ${name} ${JSON.stringify(out)}`);
  }

  try {
    browser = await eventually(async () => {
      assert(child.pid && child.exitCode === null, "Isolated Quickthorn process exited before WebView2 attached");
      return chromium.connectOverCDP(url, { timeout: 1_000 });
    }, 30_000);

    page = await eventually(() => {
      const target = browser
        .contexts()
        .flatMap((ctx) => ctx.pages())
        .find((p) => /^(http:\/\/tauri\.localhost|tauri:\/\/localhost)/.test(p.url()));
      assert(target, "Waiting for the bundled Tauri page");
      return target;
    }, 30_000);

    await step("Open Trash from Locations switcher", async () => {
      await eventually(async () => {
        const ready = await page.evaluate(() => Boolean(document.querySelector('[data-testid="pane-left-drive-menu"]')));
        assert(ready, "Waiting for left pane drive menu button");
      });
      await clickBox(page, '[data-testid="pane-left-drive-menu"]');
      await clickBox(page, '[data-testid="switcher-open-trash"]');
      await eventually(async () => {
        const mounted = await page.evaluate(() => Boolean(document.querySelector('[data-testid="pane-left-trash-panel"]')));
        assert(mounted, "Waiting for TrashPanel to mount in left pane");
      });
      return { route: "trash" };
    });

    await step("Filter and select uniquely named Recycle Bin row", async () => {
      await clickBox(page, '[data-testid="trash-left-filter"]');
      await page.keyboard.type(uniqueName);
      await eventually(async () => {
        const diag = await page.evaluate(() => ({
          rowText: document.querySelector('[data-testid="trash-row"]')?.textContent ?? "",
          filterVal: document.querySelector('[data-testid="trash-left-filter"]')?.value ?? "",
          footer: document.querySelector('[data-testid="trash-left-footer"]')?.textContent ?? "",
          sources: document.querySelector('[data-testid="trash-left-sources"]')?.textContent ?? "",
          banner: document.querySelector('.trash-panel__banner')?.textContent ?? "",
          unsupported: document.querySelector('[data-testid="trash-left-unsupported"]')?.textContent ?? "",
        }));
        assert(
          diag.rowText.includes(uniqueName),
          `Waiting for unique row ${uniqueName}, got: ${JSON.stringify(diag)}`,
        );
      });
      await clickBox(page, '[data-testid="trash-row"]');
      const fnbar = await page.evaluate(() => ({
        f6Title: document.querySelector('[data-testid="fnbar-file-move"]')?.getAttribute("aria-label") ?? "",
        f8Title: document.querySelector('[data-testid="fnbar-trash-purge"]')?.getAttribute("aria-label") ?? "",
      }));
      assert(fnbar.f6Title.includes("Restore to other pane"), `Unexpected F6 label: ${fnbar.f6Title}`);
      assert(fnbar.f8Title.includes("Delete permanently"), `Unexpected F8 label: ${fnbar.f8Title}`);
      return fnbar;
    });

    await step("Press F8 on Trash row -> opens Delete permanently confirmation, Escape keeps item", async () => {
      await page.keyboard.press("F8");
      const promptText = await eventually(async () => {
        const text = await page.evaluate(() => document.querySelector("dialog[open]")?.textContent ?? "");
        assert(
          text.includes("Delete permanently from Trash"),
          `Expected Delete permanently from Trash confirmation on F8, got: ${text}`,
        );
        return text;
      });
      await page.keyboard.press("Escape");
      const stillListed = await page.evaluate(
        (name) => (document.querySelector('[data-testid="trash-row"]')?.textContent ?? "").includes(name),
        uniqueName,
      );
      assert.equal(stillListed, true, "Item must remain in Trash after cancelling F8 prompt");
      return { promptText };
    });

    await step("Shift+Delete destructive guard (assert route + prompt text, then Escape)", async () => {
      // Assert we are on the Trash route before issuing Shift+Delete.
      const onTrashRoute = await page.evaluate(() => Boolean(document.querySelector('[data-testid="pane-left-trash-panel"]')));
      assert.equal(onTrashRoute, true, "Destructive guard: active pane must be Trash route");
      await page.keyboard.press("Shift+Delete");
      const promptText = await eventually(async () => {
        const text = await page.evaluate(() => {
          const dialog = document.querySelector('dialog[open][data-testid="confirm-delete-prompt"]');
          return dialog ? (dialog.textContent ?? "") : null;
        });
        assert(text != null, "Waiting for ConfirmDeletePrompt dialog[open]");
        return text;
      });
      assert(
        promptText.toLowerCase().includes("permanently") &&
          promptText.includes(uniqueName) &&
          !promptText.includes("Skips Trash"),
        `Destructive guard: prompt must name 'permanently' and ${uniqueName} and not 'Skips Trash', got: ${promptText}`,
      );
      // Cancel without deleting — we restore the file in the next step.
      await page.keyboard.press("Escape");
      await eventually(async () => {
        const open = await page.evaluate(() => Boolean(document.querySelector('dialog[open][data-testid="confirm-delete-prompt"]')));
        assert.equal(open, false, "ConfirmDeletePrompt should close on Escape");
      });
      return { promptContainsUniqueName: true, cancelled: true };
    });

    await step("Restore file from Trash panel and verify byte-identical recovery", async () => {
      await clickBox(page, '[data-testid="trash-left-restore"]');
      await eventually(async () => {
        const content = await readFile(uniqueFile, "utf8");
        assert.equal(content, payload, "Restored bytes must match original payload");
      }, 20_000);
      await eventually(async () => {
        const remaining = await page.evaluate(() => document.querySelectorAll('[data-testid="trash-row"]').length);
        assert.equal(remaining, 0, "Restored item should leave the filtered Trash view");
      }, 15_000);
      return { restored: uniqueFile };
    });
  } finally {
    if (browser) await browser.close().catch(() => {});
    if (child.exitCode === null) {
      child.kill("SIGTERM");
      await delay(500);
      if (child.exitCode === null) child.kill("SIGKILL");
    }
    await rm(isolation, { recursive: true, force: true }).catch(() => {});
  }
}

main(process.argv.slice(2)).catch((error) => {
  console.error(error);
  process.exit(1);
});
