/** Network-location identity and reconnect recovery through the real Tauri webview. */
import { rm, writeFile } from "node:fs/promises";
import { join } from "node:path";

import { createSmokeFixture } from "./helpers/fixture.ts";
import {
  startDesktopWithFixture,
  stopDesktop,
  type RunningDesktop,
} from "./helpers/app.ts";
import { expect, test } from "./fixtures.ts";

const RECONNECT_NICKNAME = "Work Server";
const RECONNECT_REASON = `Saved connection "${RECONNECT_NICKNAME}" could not reconnect`;
const NETWORK_CHILD = "projects";

interface NetworkingFixtureInfo {
  reachableLabel: string;
  reachableRoot: string;
  reachableLocationId: string;
  smbHost: string;
  assistedSmbHost: string;
}

let desktop: RunningDesktop | undefined;

test.beforeAll(async () => {
  const fixture = await createSmokeFixture();
  await writeFile(
    join(fixture.isolation, "connections.toml"),
    [
      "[[connection]]",
      `nickname = "${RECONNECT_NICKNAME}"`,
      'kind = "sftp"',
      'host = "offline.invalid"',
      "port = 22",
      'username = "alice"',
      'remote_root = "/"',
      "auto_reconnect = true",
      "",
    ].join("\n"),
    "utf8",
  );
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

test.describe("network location identity", () => {
  test.use({ mode: "tauri" });

  test("keeps network chrome human, discovery singular, and reconnect recovery explicit", async ({
    tauriPage,
  }) => {
    test.setTimeout(120_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start");

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: 60_000 },
    );
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    const fixture = await page.evaluate(
      'window.__TAURI_INTERNALS__.invoke("networking_autorun_fixture")',
    ) as NetworkingFixtureInfo;
    expect(fixture.reachableLabel).toBe("storage on atheneum.local");

    await test.step("the startup notice opens Connections without retrying", async () => {
      const notice = page.locator(".statusbar__reconnect-notice");
      await expect(notice).toBeVisible();
      await expect(notice).toContainText("1 connection needs credentials");
      await expect(notice).not.toContainText("nickname=");

      await page.evaluate(`(() => {
        window.__networkIdentityInvokes = [];
        const original = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
        window.__TAURI_INTERNALS__.invoke = (...args) => {
          window.__networkIdentityInvokes.push(args);
          return original(...args);
        };
      })()`);

      const openConnections = notice
        .locator("button")
        .filter({ hasText: "Saved connections" });
      await openConnections.click();
      const connections = page.getByTestId("connections-overlay");
      await expect(connections).toBeVisible();
      await expect(page.getByTestId(`connections-row-${RECONNECT_NICKNAME}`)).toHaveAttribute(
        "data-connected",
        "false",
      );

      const calls = await page.evaluate("window.__networkIdentityInvokes") as unknown[][];
      expect(JSON.stringify(calls)).not.toContain("connections.connect");
      await page.getByTestId("connections-close").click();
      await expect(connections).toHaveCount(0);
    });

    await test.step("dismissal lasts for the launch while Settings keeps the reason", async () => {
      const notice = page.locator(".statusbar__reconnect-notice");
      const dismiss = notice.locator("button").filter({ hasText: "Dismiss" });
      await dismiss.click();
      await expect(notice).toHaveCount(0);

      const bar = page.getByTestId("function-key-bar");
      await expect(bar).toBeVisible();
      // The Settings menu relocated from the bar's right end to the toolbar,
      // so it is scoped to the page rather than to `bar`.
      await page.getByTestId("toolbar-menu").click();
      await page.getByTestId("toolbar-menu-ui-settings-open").click();
      const settings = page.getByTestId("settings-overlay");
      await expect(settings).toBeVisible();
      await page.getByTestId("settings-section-tab-general").click();
      await expect(page.getByTestId("general-config-problem-connections")).toContainText(
        RECONNECT_REASON,
      );
      await page.click(
        'dialog[data-testid="settings-overlay"] > .shell-overlay__actions > .shell-overlay__btn',
      );
      await expect(settings).toHaveCount(0);
      await expect(notice).toHaveCount(0);
    });

    await test.step("mounted network chrome starts at the human Location", async () => {
      await page.keyboard.press("Alt+F1");
      const locations = page.getByTestId("locations-overlay");
      await expect(locations).toBeVisible();
      // The switcher lists the mounted share once, as one known place — the
      // expanded in-menu server browser it used to live in is retired.
      const mounted = locations.locator(
        `[data-row-key="ep:smb:atheneum.local/storage"]`,
      );
      await expect(mounted).toHaveCount(1);
      await mounted.locator("[data-location-focus]").click();
      await expect(locations).toHaveCount(0);

      const provider = page.getByTestId("pane-left-provider");
      const breadcrumbs = page.getByTestId("pane-left-breadcrumbs");
      const firstCrumb = breadcrumbs.locator("button").first();
      await expect(provider).toContainText(fixture.reachableLabel);
      await expect(firstCrumb).toHaveText(fixture.reachableLabel);
      await expect(firstCrumb).toHaveAttribute("data-target", fixture.reachableRoot);

      const paneChromeText = await page
        .getByTestId("pane-left")
        .locator(".panel__chrome")
        .innerText();
      expect(paneChromeText).not.toContain("smb-share:");
      expect(paneChromeText).not.toContain("server=");

      const childRow = page
        .getByTestId("pane-left-rows")
        .locator(`.row[aria-label=${JSON.stringify(NETWORK_CHILD)}]`);
      await expect(childRow).toBeVisible();
      await childRow.dblclick();
      const crumbs = breadcrumbs.locator("button");
      await expect(crumbs).toHaveCount(2);
      await expect(crumbs.nth(0)).toHaveText(fixture.reachableLabel);
      await expect(crumbs.nth(0)).toHaveAttribute("data-target", fixture.reachableRoot);
      await expect(crumbs.nth(1)).toHaveText(NETWORK_CHILD);
      await expect(crumbs.nth(1)).toHaveAttribute(
        "data-target",
        join(fixture.reachableRoot, NETWORK_CHILD),
      );
    });

    await test.step("correlated SMB server remains browsable alongside its mounted shortcut", async () => {
      // Exploration lives on the pane's Network route now; the switcher keeps
      // only the known place. Both must still be exactly one row each.
      await page.keyboard.press("Alt+F1");
      const locations = page.getByTestId("locations-overlay");
      await expect(locations).toBeVisible();
      await expect
        .poll(() => page.evaluate(`document.querySelectorAll('[data-row-key="ep:smb:atheneum.local/storage"]').length`))
        .toBe(1);
      await page.getByTestId("switcher-browse-network").click();
      await expect(locations).toHaveCount(0);

      const pane = page.getByTestId("catalogue-left");
      await expect(pane).toBeVisible();
      await page.evaluate(
        'window.__TAURI_INTERNALS__.invoke("release_networking_discovery")',
      );

      await expect.poll(
        () => page.evaluate(`document.querySelector('[data-testid="catalogue-left"] [data-row-id^="ep:smb:assist-nas.local"]') !== null`),
        { timeout: 20_000 },
      ).toBe(true);
      // The mounted share's own server stays a browsable Nearby row, and
      // neither identity is duplicated.
      for (const row of ['[data-row-id^="ep:smb:atheneum.local"]:not([data-row-id*="/"])', '[data-row-id="ep:smb:atheneum.local/storage"]']) {
        expect(await page.evaluate(`document.querySelectorAll('[data-testid="catalogue-left"] ${row}').length`), row).toBe(1);
      }
      await page.keyboard.press("Alt+F1");
      await expect(locations).toBeVisible();
      // The switcher reads its snapshot asynchronously; poll rather than race it.
      await expect
        .poll(() => page.evaluate(`document.querySelectorAll('[data-row-key="ep:smb:atheneum.local/storage"]').length`))
        .toBe(1);
      await page.keyboard.press("Escape");
    });
  });
});
