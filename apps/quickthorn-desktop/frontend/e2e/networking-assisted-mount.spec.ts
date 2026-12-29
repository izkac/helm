/** Unified manual SFTP and discovered SMB flow in the packaged Tauri webview. */
import { rm } from "node:fs/promises";
import { createSmokeFixture } from "./helpers/fixture.ts";
import {
  startDesktopWithFixture,
  stopDesktop,
  type RunningDesktop,
} from "./helpers/app.ts";
import { expect, test } from "./fixtures.ts";

const ASSISTED_HOST = "assist-nas.local";
const SHARE = "Team Files";
const EXPECTED_URL = "smb://assist-nas.local/Team%20Files";
const MANUAL_ADDRESS = "sftp://e2e-user@manual-e2e.local:2202/incoming";
const MANUAL_NICKNAME = "E2E Manual SFTP";

let desktop: RunningDesktop | undefined;

test.beforeAll(async () => {
  const fixture = await createSmokeFixture();
  desktop = await startDesktopWithFixture(fixture, 45_000, {
    QUICKTHORN_FAKE_CREDENTIALS: "1",
    QUICKTHORN_UI_AUTORUN: "networking",
    QUICKTHORN_NETWORKING_PLAYWRIGHT: "1",
  });
});

test.afterAll(async () => {
  if (desktop) {
    await stopDesktop(desktop.process);
    await rm(desktop.fixture.isolation, { recursive: true, force: true });
    desktop = undefined;
  }
});

test.describe("add network location", () => {
  test.use({ mode: "tauri" });

  test("manual SFTP saves explicitly and discovered SMB offers connection details", async ({
    tauriPage,
  }) => {
    test.setTimeout(120_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start");

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: 60_000 },
    );
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    await page.keyboard.press("Alt+F1");
    const locations = page.locator('[data-testid="locations-overlay"]');
    await expect(locations).toBeVisible();
    // The switcher no longer lists discovered services at all — exploration is
    // the pane's Network route. It shows known places only, under the known
    // groups, and offers the three pinned actions.
    await expect(locations.locator(".locations-menu__section")).not.toContainText("Discovered");
    await expect(locations.locator('[data-row-key^="discovered:"]')).toHaveCount(0);
    await expect(locations.locator('[data-testid="switcher-browse-network"]')).toBeVisible();
    await expect(locations.locator('[data-testid="switcher-manage-saved"]')).toBeVisible();

    await page.locator('[data-testid="add-network-location-action"]').click();
    const manualDialog = page.locator('[data-testid="add-network-location-overlay"]');
    await expect(manualDialog).toBeVisible();
    await expect(page.locator('[data-testid="network-location-type"]')).toHaveValue("");
    await expect(manualDialog.locator('input[type="password"]')).toHaveCount(0);
    await page.locator('[data-testid="network-location-address"]').fill(MANUAL_ADDRESS);
    await page.locator('[data-testid="network-location-save-only"]').click();
    await expect(page.locator('[data-testid="network-location-port"]')).toHaveValue("2202");
    await expect(page.locator('[data-testid="network-location-username"]')).toHaveValue(
      "e2e-user",
    );
    await expect(page.locator('[data-testid="network-location-remote-root"]')).toHaveValue(
      "/incoming",
    );
    await page.locator('[data-testid="network-location-nickname"]').fill(MANUAL_NICKNAME);
    await page.locator('[data-testid="network-location-auto-reconnect"]').check();
    await page.locator('[data-testid="network-location-save-only"]').click();
    let queried: { Connections: Array<Record<string, unknown>> } = { Connections: [] };
    await expect.poll(async () => {
      queried = await page.evaluate(
        'window.__TAURI_INTERNALS__.invoke("run_query", { query: "Connections" })',
      ) as { Connections: Array<Record<string, unknown>> };
      return queried.Connections.length;
    }, { timeout: 15_000 }).toBe(1);
    await expect.poll(() => page.evaluate(`document.querySelector('[data-testid="add-network-location-overlay"]')?.textContent ?? ''`)).toContain("Saved. Not connected.");
    await page.evaluate(`document.querySelector('[data-testid="network-location-close"]').click()`);

    expect(queried.Connections).toHaveLength(1);
    expect(queried.Connections[0]).toMatchObject({
      nickname: MANUAL_NICKNAME,
      kind: "sftp",
      host: "manual-e2e.local",
      port: 2202,
      username: "e2e-user",
      remote_root: "/incoming",
      auto_reconnect: true,
      connected: false,
      credential_present: false,
    });

    await page.keyboard.press("Alt+F1");
    await expect(locations).toBeVisible();

    await page.evaluate(
      'window.__TAURI_INTERNALS__.invoke("release_networking_discovery")',
    );

    // Discovery and share entry moved to the pane's Network/Server routes;
    // the switcher's Browse network is the way in.
    await page.evaluate(`document.querySelector('[data-testid="switcher-browse-network"]').click()`);
    await expect.poll(() => page.evaluate(`document.querySelector('[data-testid="catalogue-left"]') !== null`), { timeout: 20_000 }).toBe(true);
    const assistRow = '[data-testid="catalogue-left"] [data-row-id^="ep:smb:assist-nas.local"]';
    await expect.poll(() => page.evaluate(`document.querySelector('${assistRow}') !== null`), { timeout: 20_000 }).toBe(true);
    await page.evaluate(`document.querySelector('${assistRow}').dispatchEvent(new MouseEvent('click', {bubbles:true}))`);
    await expect.poll(() => page.evaluate(`document.querySelector('[data-testid="catalogue-left"][data-route-kind="server"]') !== null`), { timeout: 20_000 }).toBe(true);
    await page.evaluate(`document.querySelector('[data-testid="catalogue-manual-share"]').click()`);
    await expect.poll(() => page.evaluate(`document.querySelector('[data-testid="network-location-address"]')?.value`)).toContain(ASSISTED_HOST);
    await page.evaluate(`(() => { const share = document.querySelector('[data-testid="network-location-share"]'); share.value = ${JSON.stringify(SHARE)}; share.dispatchEvent(new InputEvent('input', {bubbles:true})); document.querySelector('[data-testid="add-network-location-overlay"] summary').click(); })()`);
    await expect.poll(() => page.evaluate(`document.querySelector('[data-testid="network-location-smb-url"]')?.textContent`)).toBe(EXPECTED_URL);
    expect(await page.evaluate(`document.querySelector('[data-testid="network-location-smb-command"]').textContent.trim().length`)).toBeGreaterThan(0);
    expect(await page.evaluate(`document.querySelectorAll('[data-testid="add-network-location-overlay"] input[type="password"]').length`)).toBe(0);
    await page.evaluate(`document.querySelector('[data-testid="network-location-connect"]').click()`);
    // The fake opener records success but does not create this mount. The actual
    // core must report that it cannot confirm a mount and must not navigate.
    await expect.poll(() => page.evaluate(`document.querySelector('[data-testid="add-network-location-overlay"] [role="alert"]')?.textContent ?? ''`), {timeout: 20_000}).not.toBe("");
    const state = await page.evaluate('window.__TAURI_INTERNALS__.invoke("run_query", {query:"Connections"})') as {Connections: unknown[]};
    expect(state.Connections).toHaveLength(1);
  });
});
