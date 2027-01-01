/** Real WebKit DOM and native workspace checks; never trust shim locator assertions. */
import { readFile, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { createSmokeFixture } from "./helpers/fixture.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { expect, test } from "./fixtures.ts";
let desktop: RunningDesktop | undefined;
test.beforeAll(async () => {
  const fixture = await createSmokeFixture();
  await writeFile(fixture.settingsFile, 'version = 1\n[ui]\ntheme = "light"\nfirst_run_seen = true\n');
  await writeFile(join(fixture.isolation, "connections.toml"), '[[connection]]\nnickname = "Saved Storage"\nkind = "smb"\nhost = "atheneum.local"\nport = 445\nusername = ""\nshare = "storage"\nauto_reconnect = false\n');
  desktop = await startDesktopWithFixture(fixture, 45_000, {
    QUICKTHORN_FAKE_CREDENTIALS: "1", QUICKTHORN_UI_AUTORUN: "networking", QUICKTHORN_NETWORKING_PLAYWRIGHT: "1",
  });
});
test.afterAll(async () => {
  if (desktop) { await stopDesktop(desktop.process); await rm(desktop.fixture.isolation, { recursive: true, force: true }); }
});
test.describe("network share controls", () => {
  test.use({ mode: "tauri" });
  test("browse, connect sibling, open directly, and disconnect one saved share", async ({ tauriPage }, testInfo) => {
    test.setTimeout(180_000);
    const page = await tauriPage.waitForWindow(w => w.label === "main" || w.visible, { timeout: 60_000 });
    const dom = (expression: string) => page.evaluate(expression);
    const exists = async (selector: string) => expect.poll(() => dom(`Boolean(document.querySelector(${JSON.stringify(selector)}))`)).toBe(true);
    const click = async (selector: string) => {
      await exists(selector);
      await dom(`(() => { const el = document.querySelector(${JSON.stringify(selector)}); if (!(el instanceof HTMLElement)) throw Error('missing click target'); el.click(); })()`);
    };
    const query = (name: string) => dom(`window.__TAURI_INTERNALS__.invoke("run_query", {query: ${JSON.stringify(name)}})`) as Promise<any>;
    const fill = async (id: string, value: string) => {
      await exists(`[data-testid="${id}"]`);
      await dom(`(() => { const el = document.querySelector('[data-testid="${id}"]'); el.value = ${JSON.stringify(value)}; el.dispatchEvent(new InputEvent('input', {bubbles:true})); })()`);
    };
    // Share rows live on the pane's Server route now (task 5.1 retired the
    // expanded in-menu browser); the switcher only opens known places.
    const storage = '[data-row-id="smb://atheneum.local/storage"]';
    const publicShare = '[data-row-id="smb://atheneum.local/Public"]';
    const openSwitcher = async (side: "left" | "right") => {
      await page.keyboard.press(side === "left" ? "Alt+F1" : "Alt+F2");
      await exists('[data-testid="locations-overlay"]');
    };
    const browseServer = async (side: "left" | "right") => {
      await openSwitcher(side);
      await click('[data-testid="switcher-browse-network"]');
      await expect.poll(() => dom(`document.querySelector('[data-testid="locations-overlay"]') === null`)).toBe(true);
      await exists(`[data-testid="catalogue-${side}"]`);
      // Browse server must remain available on a mounted share before discovery.
      const savedRow = `[data-testid="catalogue-${side}"] [data-row-id="ep:smb:atheneum.local/storage"]`;
      await exists(savedRow);
      await click(`${savedRow} [data-testid="catalogue-row-menu-ep:smb:atheneum.local/storage"]`);
      await expect
        .poll(
          () =>
            dom(
              `(() => { const b = [...document.querySelectorAll('[data-testid="context-menu"] button')]` +
                `.find(b => b.textContent.trim() === 'Browse server'); b?.click(); return Boolean(b); })()`,
            ),
          { message: "Browse server missing" },
        )
        .toBe(true);
      await exists(`[data-testid="catalogue-${side}"][data-route-kind="server"]`);
      // The Server route opens on the shares core already knows; Refresh is
      // the explicit bounded enumeration that finds the rest.
      await click(`[data-testid="catalogue-${side}"] [data-testid="catalogue-share-refresh"]`);
    };
    const paneMarker = async (side: string, marker: string) => {
      await exists(`[data-testid="pane-${side}-rows"] .row[aria-label="${marker}"]`);
      const workspace = (await query("Workspace")).Workspace;
      const pane = workspace[side];
      const tab = pane.tabs.find((t: any) => t.tab === pane.active_tab);
      const listing = await dom(`window.__TAURI_INTERNALS__.invoke('run_query', {query:{ListWindow:{tab:${tab.tab},offset:0,len:32}}})`) as any;
      expect(listing.Window.rows.map((r: any) => r.name)).toContain(marker);
      return tab.path;
    };
    await exists('[data-testid="pane-left"]');
    expect(await dom("document.documentElement.getAttribute('data-theme')")).toBe("light");
    const before = (await query("Connections")).Connections;
    const savedFile = join(desktop!.fixture.isolation, "connections.toml");
    const savedBytes = await readFile(savedFile, "utf8");

    // Opening the switcher must cost nothing: no discover, no browse, no
    // capacity probe — only the cached facts core already holds.
    await openSwitcher("left");
    await exists('[data-testid="switcher-browse-network"]');
    await exists('[data-testid="switcher-manage-saved"]');
    await page.screenshot({ path: testInfo.outputPath("locations-switcher.png") });
    await page.keyboard.press("Escape");
    await expect.poll(() => dom(`document.querySelector('[data-testid="locations-overlay"]') === null`)).toBe(true);

    // Left pane: connect the saved share from the Server route.
    await browseServer("left");
    await exists(storage);
    await dom(`document.querySelector('${storage}').focus()`);
    await page.keyboard.press("Enter");
    const storagePath = await paneMarker("left", process.env.QUICKTHORN_NETWORK_EXPECTED_MARKER ?? "storage-marker.txt");

    // Right pane: its sibling share opens a different endpoint entirely.
    await browseServer("right");
    await exists(publicShare);
    await page.screenshot({ path: testInfo.outputPath("network-shares.png") });
    // Keyboard handlers must change the actual DOM focus and menu state.
    await dom(`document.querySelector('${publicShare}').focus()`);
    await page.keyboard.press("Shift+F10");
    await exists(`[data-testid="context-menu"][role="menu"]`);
    await expect.poll(() => dom(`document.activeElement?.closest('[role="menu"]') !== null`)).toBe(true);
    await page.keyboard.press("Escape");
    await expect.poll(() => dom(`document.querySelector('[data-testid="context-menu"][role="menu"]') === null`)).toBe(true);
    await expect.poll(() => dom(`document.activeElement?.getAttribute('data-row-id')`)).toBe("smb://atheneum.local/Public");
    // The bridge dispatches untrusted keys, so a browser-default Enter cannot
    // be exercised here. Activate the focused row explicitly.
    await dom(`document.querySelector('${publicShare}').dispatchEvent(new MouseEvent('click', {bubbles:true}))`);
    const publicPath = await paneMarker("right", "public-marker.txt");
    expect(publicPath).not.toBe(storagePath);
    expect((await query("Connections")).Connections).toEqual(before);

    // Disconnect exactly one saved share, from its own row menu.
    await browseServer("left");
    await exists('[data-testid="catalogue-back"]');
    await click(`${storage} [data-testid="catalogue-row-menu-smb://atheneum.local/storage"]`);
    await dom(`(() => { const b = [...document.querySelectorAll('[data-testid="context-menu"] button')].find(b => b.textContent.trim() === 'Disconnect'); if (!b || b.disabled) throw Error('Disconnect unavailable'); b.click(); })()`);
    await expect.poll(async () => {
      const snapshot = (await query("NetworkShares")).NetworkShares;
      return snapshot.servers.find((s: any) => s.host === "atheneum.local")?.shares.find((s: any) => s.share === "storage")?.mounts.length;
    }).toBe(0);
    await expect.poll(() => dom(`document.querySelector('${storage}')?.getAttribute('aria-label') ?? ''`)).toContain("Not connected · Saved");
    // The failure-free path must not have touched the saved record on disk.
    expect(await readFile(savedFile, "utf8")).toBe(savedBytes);
    const savedAfter = (await query("Connections")).Connections;
    expect(savedAfter).toHaveLength(1);
    expect(savedAfter[0]).toMatchObject({nickname:"Saved Storage", host:"atheneum.local", share:"storage", auto_reconnect:false});
    // Disconnecting one share leaves the other pane's mount and tab alone.
    const workspace = (await query("Workspace")).Workspace;
    expect(workspace.left.tabs.find((t: any) => t.tab === workspace.left.active_tab).path).not.toBe(storagePath);
    expect(await paneMarker("right", "public-marker.txt")).toBe(publicPath);
    // Back leads through the typed route history, not a local stack.
    await click('[data-testid="catalogue-back"]');
    await exists('[data-testid="catalogue-left"][data-route-kind="network"]');

    await openSwitcher("left");
    await click('[data-testid="add-network-location-action"]');
    await fill("network-location-address", "sftp://e2e-user@manual-e2e.local:2202/incoming");
    expect(await dom(`document.querySelector('[data-testid="network-location-username"]').value`)).toBe("e2e-user");
    expect(await dom(`document.querySelector('[data-testid="network-location-port"]').value`)).toBe("2202");
    expect(await dom(`document.querySelector('[data-testid="network-location-auto-reconnect"]') === null`)).toBe(true);
    await click('[data-testid="network-location-save-only"]');
    await fill("network-location-nickname", "Acceptance SFTP");
    await click('[data-testid="network-location-auto-reconnect"]');
    await page.screenshot({ path: testInfo.outputPath("connect-dialog.png") });
    const beforeSave = (await query("Workspace")).Workspace;
    await click('[data-testid="network-location-save-only"]');
    await expect.poll(async () => (await query("Connections")).Connections.length).toBe(2);
    expect((await query("Connections")).Connections.find((c: any) => c.nickname === "Acceptance SFTP")).toMatchObject({host:"manual-e2e.local", port:2202, username:"e2e-user", remote_root:"/incoming", auto_reconnect:true, connected:false});
    expect((await query("Workspace")).Workspace).toEqual(beforeSave);
    await expect.poll(() => dom(`document.querySelector('[data-testid="add-network-location-overlay"]')?.textContent ?? ''`)).toContain("Saved. Not connected.");
    await click('[data-testid="network-location-close"]');
  });
});
