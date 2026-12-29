// Windows, from the checkout:
//   node apps/quickthorn-desktop/frontend/e2e/file-colors-webview2.mjs <quickthorn-desktop.exe> [quickthorn-cli.exe] [--screenshots-dir <dir>]
import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdir, mkdtemp, realpath, writeFile } from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { pathToFileURL } from "node:url";
import { promisify } from "node:util";

const execFileAsync = promisify(execFile);

async function eventually(check, timeout = 15_000) {
  const deadline = Date.now() + timeout;
  for (;;) {
    try {
      return await check();
    } catch (error) {
      if (Date.now() >= deadline) throw error;
      await delay(100);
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

async function setInputValue(page, selector, value) {
  await clickBox(page, selector);
  await page.keyboard.press("Control+a");
  await page.keyboard.press("Backspace");
  if (value) await page.keyboard.type(value);
}

async function pickSlot(page, slot) {
  const selector = `#file-colors-editor-form label.fc-slot-choice:has(input[value="${slot}"])`;
  await clickBox(page, selector);
  await eventually(async () => {
    const checked = await page.evaluate(
      (s) => document.querySelector(`#file-colors-editor-form input[name="file-color-slot"][value="${s}"]`)?.checked ?? false,
      slot,
    );
    assert.equal(checked, true, `Expected colour slot ${slot} to be checked`);
  });
}

async function createFixture() {
  const isolation = await mkdtemp(join(tmpdir(), "quickthorn-file-colors-"));
  const root = await realpath(isolation).then((dir) => join(dir, "listing"));
  await mkdir(join(root, "docs"), { recursive: true });
  await mkdir(join(root, "src"), { recursive: true });

  await writeFile(join(root, "quickthorn-release.zip"), Buffer.alloc(64 * 1024, 0x5a));
  await writeFile(join(root, "assets.7z"), Buffer.alloc(4096, 0x37));
  await writeFile(join(root, "quickthorn.exe"), "MZ-sample");
  await writeFile(join(root, "scratch.tmp"), "temporary");
  await writeFile(join(root, "settings.bak"), "backup");
  await writeFile(join(root, "CHANGELOG.md"), "# Changelog\n");
  await writeFile(join(root, "README.md"), "# Quickthorn\n");

  const settingsFile = join(isolation, "settings.toml");
  const fileColorsStore = join(isolation, "file-colors.toml");
  await writeFile(settingsFile, 'version = 1\n[ui]\nfirst_run_seen = true\ntheme = "light"\n');
  return { isolation, root, settingsFile, fileColorsStore };
}

async function freePort() {
  const server = createServer().listen(0, "127.0.0.1");
  await once(server, "listening");
  const port = server.address().port;
  server.close();
  await once(server, "close");
  return port;
}

function parseArgs(argv) {
  const positional = [];
  let screenshotsDir = null;
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === "--screenshots-dir") {
      screenshotsDir = argv[++i];
    } else {
      positional.push(argv[i]);
    }
  }
  const binary = positional[0];
  const cliBinary = positional[1] ?? (binary ? join(dirname(binary), "quickthorn-cli.exe") : null);
  return { binary, cliBinary, screenshotsDir };
}

async function windowsDrive(argv) {
  assert.equal(process.platform, "win32", "This driver requires Windows WebView2");
  const { binary, cliBinary, screenshotsDir } = parseArgs(argv);
  assert(binary, "Pass the built quickthorn-desktop.exe as the first argument");

  const { chromium } = await import("playwright-core");
  const fixture = await createFixture();
  const port = await freePort();
  if (screenshotsDir) await mkdir(screenshotsDir, { recursive: true });

  const localAppData = join(fixture.isolation, "local-app-data");
  const appData = join(fixture.isolation, "app-data");
  await mkdir(localAppData);
  await mkdir(appData);

  const childEnv = Object.fromEntries(
    Object.entries(process.env).filter(
      ([name]) => !/^(QUICKTHORN_|WEBVIEW2_|APPDATA$|LOCALAPPDATA$)/i.test(name),
    ),
  );

  const child = spawn(await realpath(binary), [fixture.root], {
    env: {
      ...childEnv,
      LOCALAPPDATA: localAppData,
      APPDATA: appData,
      WEBVIEW2_USER_DATA_FOLDER: join(fixture.isolation, "webview"),
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
      QUICKTHORN_SETTINGS_FILE: fixture.settingsFile,
      QUICKTHORN_SESSION_FILE: join(fixture.isolation, "session.toml"),
      QUICKTHORN_QUEUE_DIR: join(fixture.isolation, "queue"),
      QUICKTHORN_FOLDER_SUGGESTIONS_FILE: join(fixture.isolation, "folder-suggestions.toml"),
      QUICKTHORN_KEYMAP_FILE: join(fixture.isolation, "keymap.toml"),
      QUICKTHORN_HOTLIST_FILE: join(fixture.isolation, "hotlist.toml"),
      QUICKTHORN_CONNECTIONS_FILE: join(fixture.isolation, "connections.toml"),
      QUICKTHORN_SAVED_SEARCHES_FILE: join(fixture.isolation, "saved-searches.json"),
      QUICKTHORN_FAKE_CREDENTIALS: "1",
    },
    stdio: "ignore",
  });

  const exited = new Promise((done) => {
    child.once("exit", done);
    child.once("error", done);
  });

  const url = `http://127.0.0.1:${port}`;
  let browser;
  let page;
  let current = "Windows WebView2 launch";
  console.log(`Scratch evidence: ${fixture.isolation}`);
  console.log(`Isolated Quickthorn PID ${child.pid}, CDP port ${port}`);

  async function step(name, fn) {
    current = name;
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

    await step("Wait for fixture listing in left pane", async () => {
      await eventually(async () => {
        const names = await page.evaluate(() =>
          Array.from(document.querySelectorAll('[data-testid="pane-left-rows"] .row')).map((r) =>
            r.getAttribute("aria-label"),
          ),
        );
        assert(names.includes("quickthorn-release.zip"), `Expected fixture rows, got ${JSON.stringify(names)}`);
      });
      return { root: fixture.root };
    });

    await step("Open Settings and search 'highlight'", async () => {
      await page.keyboard.press("Control+p");
      await eventually(async () => {
        const visible = await page.evaluate(() => Boolean(document.querySelector('dialog[open][aria-label="Command palette"]')));
        assert(visible, "Waiting for Command palette dialog[open]");
      });
      await page.keyboard.type("Open Settings");
      await eventually(async () => {
        const text = await page.evaluate(
          () => document.querySelector('dialog[open][aria-label="Command palette"] .shell-overlay__row--active')?.textContent ?? "",
        );
        assert(text.includes("Open Settings"), `Expected Open Settings active, got ${text}`);
      });
      await page.keyboard.press("Enter");
      await eventually(async () => {
        const open = await page.evaluate(() => Boolean(document.querySelector('dialog[open][data-testid="settings-overlay"]')));
        assert(open, "Waiting for Settings dialog[open]");
      });

      await setInputValue(page, '[data-testid="settings-search-input"]', "highlight");
      await clickBox(page, '[data-testid="settings-search-result-file-colors"]');
      await eventually(async () => {
        const mounted = await page.evaluate(() => Boolean(document.querySelector('[data-testid="file-colors-section"]')));
        assert(mounted, "Waiting for File colours section");
      });
      return { search: "highlight", section: "file-colors" };
    });

    await step("Add Archives rule, verify validation on 10s, and add Big archives rule", async () => {
      await clickBox(page, '[data-testid="file-colors-add"]');
      await setInputValue(page, '#file-colors-editor-form input[name="name"]', "Archives");
      await pickSlot(page, "orange");
      await setInputValue(page, '#file-colors-editor-form input[name="extensions"]', "zip, 7z");

      // Check core validation refuses 10s and disables Apply
      await setInputValue(page, '#file-colors-editor-form input[name="newer_than"]', "10s");
      await eventually(async () => {
        const errText = await page.evaluate(
          () => document.querySelector('[data-testid="file-colors-error-newer_than"]')?.textContent ?? "",
        );
        const disabled = await page.evaluate(
          () => document.querySelector('[data-testid="file-colors-apply"]')?.disabled ?? false,
        );
        assert(errText.includes("1 minute"), `Expected 1 minute validation error, got ${errText}`);
        assert.equal(disabled, true, "Apply must be disabled while invalid");
      });

      // Clear invalid age and apply
      await setInputValue(page, '#file-colors-editor-form input[name="newer_than"]', "");
      await eventually(async () => {
        const disabled = await page.evaluate(
          () => document.querySelector('[data-testid="file-colors-apply"]')?.disabled ?? true,
        );
        assert.equal(disabled, false, "Apply should re-enable after fixing input");
      });
      await clickBox(page, '[data-testid="file-colors-apply"]');

      // Add second rule (Big archives) that overlaps quickthorn-release.zip
      await clickBox(page, '[data-testid="file-colors-add"]');
      await setInputValue(page, '#file-colors-editor-form input[name="name"]', "Big archives");
      await pickSlot(page, "purple");
      await setInputValue(page, '#file-colors-editor-form input[name="min_size"]', "32 KiB");
      await eventually(async () => {
        const disabled = await page.evaluate(
          () => document.querySelector('[data-testid="file-colors-apply"]')?.disabled ?? true,
        );
        assert.equal(disabled, false, "Apply should be enabled for Big archives");
      });
      await clickBox(page, '[data-testid="file-colors-apply"]');

      // Also add Programs + Temp rules so listing screenshots show rich multi-slot colours
      await clickBox(page, '[data-testid="file-colors-add"]');
      await setInputValue(page, '#file-colors-editor-form input[name="name"]', "Programs");
      await pickSlot(page, "green");
      await setInputValue(page, '#file-colors-editor-form input[name="extensions"]', "exe");
      await eventually(async () => {
        const disabled = await page.evaluate(
          () => document.querySelector('[data-testid="file-colors-apply"]')?.disabled ?? true,
        );
        assert.equal(disabled, false);
      });
      await clickBox(page, '[data-testid="file-colors-apply"]');

      await clickBox(page, '[data-testid="file-colors-add"]');
      await setInputValue(page, '#file-colors-editor-form input[name="name"]', "Temp files");
      await pickSlot(page, "red");
      await setInputValue(page, '#file-colors-editor-form input[name="extensions"]', "tmp, bak");
      await eventually(async () => {
        const disabled = await page.evaluate(
          () => document.querySelector('[data-testid="file-colors-apply"]')?.disabled ?? true,
        );
        assert.equal(disabled, false);
      });
      await clickBox(page, '[data-testid="file-colors-apply"]');

      const created = await page.evaluate(() =>
        Array.from(document.querySelectorAll('[data-testid="file-colors-rule-list"] li')).map((li) => ({
          id: li.getAttribute("data-rule-id"),
          name: li.querySelector(".fc-rule__name")?.textContent,
          summary: li.querySelector(".fc-rule__summary")?.textContent,
          slot: li.querySelector(".fc-swatch")?.getAttribute("data-file-color"),
        })),
      );
      return { added: ["Archives", "Big archives", "Programs", "Temp files"], created };
    });

    await step("Reorder Big archives above Archives and verify live preview updates before saving", async () => {
      // Before reorder: Archives (orange) wins on quickthorn-release.zip
      await eventually(async () => {
        const slot = await page.evaluate(() => {
          const rows = Array.from(document.querySelectorAll('[data-testid^="file-colors-preview-row-"]'));
          const zip = rows.find((r) => r.textContent?.includes("quickthorn-release.zip"));
          return zip?.getAttribute("data-file-color");
        });
        assert.equal(slot, "orange", `Expected orange before reorder, got ${slot}`);
      });

      // Select Big archives (second rule) and move up
      await clickBox(page, 'li[data-rule-id="big-archives"] .fc-rule__pick');
      await clickBox(page, '[data-testid="file-colors-action-up"]');

      await eventually(async () => {
        const order = await page.evaluate(() =>
          Array.from(document.querySelectorAll('[data-testid="file-colors-rule-list"] .fc-rule__name')).map(
            (el) => el.textContent,
          ),
        );
        assert.equal(order[0], "Big archives");
        assert.equal(order[1], "Archives");
        const preview = await page.evaluate(() => {
          const rows = Array.from(document.querySelectorAll('[data-testid^="file-colors-preview-row-"]'));
          const zip = rows.find((r) => r.textContent?.includes("quickthorn-release.zip"));
          return {
            slot: zip?.getAttribute("data-file-color"),
            rule: zip?.querySelector(".fc-preview__rule")?.textContent,
          };
        });
        assert.deepEqual(preview, { slot: "purple", rule: "Big archives" });
      });

      return { winnerAfterReorder: { file: "quickthorn-release.zip", slot: "purple", rule: "Big archives" } };
    });

    await step("Save rules explicitly and confirm live workspace listing colours", async () => {
      await clickBox(page, '[data-testid="file-colors-save"]');
      await eventually(async () => {
        const status = await page.evaluate(
          () => document.querySelector('[data-testid="file-colors-status"]')?.textContent ?? "",
        );
        assert(status.includes("Rules saved"), `Expected Rules saved, got ${status}`);
      });

      await clickBox(page, '[data-testid="settings-done"]');
      await eventually(async () => {
        const open = await page.evaluate(() => Boolean(document.querySelector('dialog[open][data-testid="settings-overlay"]')));
        assert.equal(open, false, "Settings overlay should close");
      });

      await eventually(async () => {
        const slots = await page.evaluate(() => {
          const map = {};
          for (const row of document.querySelectorAll('[data-testid="pane-left-rows"] .row')) {
            const label = row.getAttribute("aria-label");
            if (label) map[label] = row.getAttribute("data-file-color");
          }
          return map;
        });
        assert.equal(slots["quickthorn-release.zip"], "purple");
        assert.equal(slots["assets.7z"], "orange");
        assert.equal(slots["quickthorn.exe"], "green");
        assert.equal(slots["scratch.tmp"], "red");
        assert.equal(slots[".."], null);
      });

      return {
        slots: {
          "quickthorn-release.zip": "purple",
          "assets.7z": "orange",
          "quickthorn.exe": "green",
          "scratch.tmp": "red",
        },
      };
    });

    if (screenshotsDir) {
      await step("Capture Task 4.1 Daylight and Night Quickthorn listing screenshots", async () => {
        const daylightPath = join(screenshotsDir, "daylight-listing.png");
        await eventually(async () => {
          assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), "light");
        });
        await page.screenshot({ path: daylightPath, timeout: 10_000 });
        console.log(`Screenshot (Daylight): ${daylightPath}`);

        // Switch theme to Night Quickthorn via Settings -> Appearance
        await page.keyboard.press("Control+p");
        await eventually(async () => {
          assert(await page.evaluate(() => Boolean(document.querySelector('dialog[open][aria-label="Command palette"]'))));
        });
        await page.keyboard.type("Open Settings");
        await eventually(async () => {
          const t = await page.evaluate(
            () => document.querySelector('dialog[open][aria-label="Command palette"] .shell-overlay__row--active')?.textContent ?? "",
          );
          assert(t.includes("Open Settings"));
        });
        await page.keyboard.press("Enter");
        await eventually(async () => {
          assert(await page.evaluate(() => Boolean(document.querySelector('dialog[open][data-testid="settings-overlay"]'))));
        });
        await clickBox(page, '[data-testid="appearance-theme-night-quickthorn"]');
        await eventually(async () => {
          assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), "night-quickthorn");
        });
        await clickBox(page, '[data-testid="settings-done"]');
        await eventually(async () => {
          assert.equal(await page.evaluate(() => Boolean(document.querySelector('dialog[open][data-testid="settings-overlay"]'))), false);
        });

        const nightPath = join(screenshotsDir, "night-quickthorn-listing.png");
        await page.screenshot({ path: nightPath, timeout: 10_000 });
        console.log(`Screenshot (Night Quickthorn): ${nightPath}`);
        return { daylightPath, nightPath };
      });
    }

    await step("Verify persisted rules with quickthorn-cli colors list --json", async () => {
      assert(cliBinary, "quickthorn-cli.exe path is required for CLI read-back");
      const { stdout } = await execFileAsync(
        await realpath(cliBinary),
        ["colors", "list", "--file-colors-store", fixture.fileColorsStore, "--json"],
        { env: { ...childEnv, LOCALAPPDATA: localAppData, APPDATA: appData } },
      );
      const parsed = JSON.parse(stdout);
      const summary = parsed.rules.map((r) => ({ id: r.id, name: r.name, color: r.color }));
      assert.deepEqual(summary, [
        { id: "big-archives", name: "Big archives", color: "purple" },
        { id: "archives", name: "Archives", color: "orange" },
        { id: "programs", name: "Programs", color: "green" },
        { id: "temp-files", name: "Temp files", color: "red" },
      ]);
      return { store: fixture.fileColorsStore, rules: summary };
    });
  } catch (error) {
    console.error(`FAIL ${current}`);
    throw error;
  } finally {
    if (child.pid && child.exitCode === null) child.kill();
    await exited;
    await browser?.close().catch(() => undefined);
    await eventually(async () => {
      const listening = await fetch(`${url}/json/version`, { signal: AbortSignal.timeout(500) }).then(
        () => true,
        () => false,
      );
      assert.equal(listening, false, "Isolated WebView2 debug port should close");
    });
    console.log(`Isolated Quickthorn PID ${child.pid} exited and CDP port ${port} closed`);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  await windowsDrive(process.argv.slice(2));
}
