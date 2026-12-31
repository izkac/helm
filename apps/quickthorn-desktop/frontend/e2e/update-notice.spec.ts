/**
 * The update note in the real app, against a local stand-in for GitHub and a
 * stand-in for the web browser.
 */
import { createServer, type Server } from "node:http";
import { chmod, mkdtemp, mkdir, readFile, writeFile } from "node:fs/promises";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { PluginClient, TauriPage } from "@srsholmes/tauri-playwright";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import type { SmokeFixture } from "./helpers/fixture.ts";
import { waitForMainWindow } from "./helpers/operations.ts";
import { QUICKTHORN_PLAYWRIGHT_SOCKET } from "./helpers/socket.ts";

const TIMEOUT_MS = 10_000;
/** The app first looks 10 seconds after startup. */
const FIRST_CHECK_MS = 25_000;

let desktop: RunningDesktop | undefined;
let client: PluginClient | undefined;
let fixture: SmokeFixture;
let github: Server;
let latest = "v999.0.0";
let requests = 0;
let environment: NodeJS.ProcessEnv;
let opened: string;

test.beforeEach(async () => {
  const isolation = await mkdtemp(join(tmpdir(), "quickthorn-pw-updates-"));
  const root = join(isolation, "listing");
  await mkdir(root);
  await writeFile(join(root, "first.txt"), "first\n", "utf8");
  const settingsFile = join(isolation, "settings.toml");
  await writeFile(settingsFile, 'version = 1\n[ui]\ntheme = "dark"\nfirst_run_seen = true\n', "utf8");
  fixture = { root, entryNames: ["first.txt"], isolation, settingsFile };
  // Stands in for the web browser and writes down the address.
  opened = join(isolation, "opened");
  const browser = join(isolation, "bin");
  await mkdir(browser);
  await writeFile(join(browser, "xdg-open"), `#!/bin/sh\nprintf %s "$1" > ${JSON.stringify(opened)}\n`);
  await chmod(join(browser, "xdg-open"), 0o755);
  requests = 0;
  github = createServer((_, reply) => {
    requests++;
    reply.end(JSON.stringify({ tag_name: latest }));
  });
  await new Promise<void>((ready) => github.listen(0, "127.0.0.1", ready));
  environment = {
    WEBKIT_DISABLE_DMABUF_RENDERER: "1",
    PATH: `${browser}:${process.env.PATH}`,
    QUICKTHORN_UPDATE_FEED: `http://127.0.0.1:${(github.address() as AddressInfo).port}/`,
  };
});
test.afterEach(async () => {
  await stop();
  github.close();
});

/** Every start needs a connection of its own, so the shared page is not used. */
async function start(): Promise<TauriPage> {
  desktop = await startDesktopWithFixture(fixture, 60_000, environment);
  client = new PluginClient(QUICKTHORN_PLAYWRIGHT_SOCKET);
  await client.connect();
  return waitForMainWindow(new TauriPage(client));
}
async function stop(): Promise<void> {
  client?.disconnect();
  client = undefined;
  if (desktop) await stopDesktop(desktop.process);
  desktop = undefined;
}

const note = (page: TauriPage) => page.locator('[data-testid="update-notice"]');
async function command(page: TauriPage, title: string) {
  await page.keyboard.press("Control+P");
  await expect(page.locator('dialog[aria-label="Command palette"]')).toBeVisible({ timeout: TIMEOUT_MS });
  await page.keyboard.type(title);
  await expect(page.locator('dialog[aria-label="Command palette"]')).toContainText(title, { timeout: TIMEOUT_MS });
  await page.keyboard.press("Enter");
}

test.describe("update note", () => {
  test.use({ mode: "tauri" });

  test("announces once a day, opens the release page, and can skip a version", async () => {
    test.setTimeout(150_000);
    latest = "v999.0.0";
    let page = await start();
    await expect(note(page)).toContainText("Quickthorn 999.0.0 is available.", { timeout: FIRST_CHECK_MS });
    expect(requests).toBe(1);
    await page.locator('[data-testid="update-open"]').click();
    await expect
      .poll(() => readFile(opened, "utf8").catch(() => ""), { timeout: TIMEOUT_MS })
      .toBe("https://github.com/izkac/quickthorn/releases/tag/v999.0.0");

    // The next start knows it already. Skipping it lasts beyond that start.
    await stop();
    page = await start();
    await expect(note(page)).toBeVisible({ timeout: FIRST_CHECK_MS });
    await page.locator('[data-testid="update-skip"]').click();
    await expect.poll(() => note(page).count(), { timeout: TIMEOUT_MS }).toBe(0);
    await expect
      .poll(() => readFile(join(fixture.isolation, "updates.json"), "utf8"), { timeout: TIMEOUT_MS })
      .toContain('"skipped": "999.0.0"');
    expect(requests, "GitHub was asked only by the first start").toBe(1);

    // Asking for it still answers.
    await command(page, "Check for Updates");
    await expect(note(page)).toContainText("999.0.0 is available", { timeout: TIMEOUT_MS });
    expect(requests).toBe(2);
  });

  test("never asks by itself when switched off, but checks on request", async () => {
    test.setTimeout(120_000);
    latest = "v0.0.1";
    await writeFile(fixture.settingsFile, `${await readFile(fixture.settingsFile, "utf8")}[updates]\ncheck = false\n`);
    const page = await start();
    const started = Date.now();
    await expect.poll(() => Date.now() - started, { timeout: 20_000 }).toBeGreaterThan(14_000);
    expect(requests).toBe(0);
    expect(await note(page).count()).toBe(0);

    await command(page, "Check for Updates");
    await expect(note(page)).toContainText("is up to date.", { timeout: TIMEOUT_MS });
    expect(requests).toBe(1);

    await command(page, "Open Settings");
    await page.locator('[data-testid="settings-section-tab-general"]').click();
    const toggle = page.locator('[data-testid="updates-check"]');
    await expect(toggle).toBeVisible({ timeout: TIMEOUT_MS });
    await toggle.click();
    await expect
      .poll(() => readFile(fixture.settingsFile, "utf8"), { timeout: TIMEOUT_MS })
      .toMatch(/\[updates\]\s+check = true/);
  });
});
