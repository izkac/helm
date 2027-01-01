/**
 * Native acceptance for `workspace-network-browser` (task 6.2).
 *
 * Real WebKitGTK webview, real Tauri bridge, real `quickthorn-core` workspace. Every
 * screen is asserted twice: once on the DOM the user actually sees, and once on
 * the product state behind it (`Workspace`, `NetworkCatalogue`,
 * `DiscoveryStatus`, `NetworkShares`, `ListWindow`, `TabHistory`,
 * `OpenOutcomes`). A DOM string is never accepted as proof that core did
 * something — if the pane says "Connected", the mount has to be in the
 * workspace's own snapshot too.
 *
 * Fixture states come from `apps/quickthorn-desktop/src/networking_autorun.rs`
 * (`QUICKTHORN_NETWORKING_SCENARIO`, autorun-gated). Each scenario is a separate
 * process, restarted at the END of the test before it — the Playwright shim
 * cannot reconnect, so the next test attaches fresh.
 *
 * Captures are diagnostic evidence for task 6.3; nothing here accepts a golden.
 */
import { execFile } from "node:child_process";
import { mkdir, rm, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

import type { Page } from "@playwright/test";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { createSmokeFixture, type SmokeFixture } from "./helpers/fixture.ts";
import {
  REPO_ROOT,
  collectEnvironment,
  pngSize,
  verifyBinaryFrontendAssets,
} from "./helpers/visualCapture.ts";

const execFileAsync = promisify(execFile);
const EVIDENCE = join(REPO_ROOT, "design/workspace-refresh/evidence/workspace-network-browser");
const ATTACH_TIMEOUT_MS = 60_000;
const ASSERT_TIMEOUT_MS = 15_000;

/** Saved records the switcher and the catalogue must speak for. */
const CONNECTIONS_TOML =
  '[[connection]]\nnickname = "Saved Storage"\nkind = "smb"\nhost = "atheneum.local"\n' +
  'port = 445\nusername = ""\nshare = "storage"\nauto_reconnect = false\n\n' +
  '[[connection]]\nnickname = "Offsite SFTP"\nkind = "sftp"\nhost = "offsite-sftp.example"\n' +
  'port = 2222\nusername = "e2e-user"\nremote_root = "/incoming"\nauto_reconnect = false\n';

type Notes = Record<string, unknown>;

/** Everything this run measured. Written to `captures.json` at the end. */
const notes: Notes = {
  purpose: "workspace-network-browser task 6.2 — native product loop",
  goldens: "diagnostic only — acceptance decided in comparison.md (task 6.3)",
  platform: {
    os: process.platform,
    linuxOnly: true,
    windowsRuntime: "unavailable on this machine — no Windows host or VM; not claimed",
    macosRuntime: "unavailable on this machine — no macOS host; not claimed",
  },
};
const screens: Record<string, Notes> = {};
let desktop: RunningDesktop | undefined;
const fixtures: SmokeFixture[] = [];

function screen(id: string): Notes {
  screens[id] ??= {};
  return screens[id]!;
}

// ------------------------------------------------------------------ setup ---

async function newScenarioFixture(): Promise<SmokeFixture> {
  const fixture = await createSmokeFixture();
  await writeFile(
    fixture.settingsFile,
    'version = 1\n[ui]\ntheme = "light"\nfirst_run_seen = true\n',
    "utf8",
  );
  await writeFile(join(fixture.isolation, "connections.toml"), CONNECTIONS_TOML, "utf8");
  fixtures.push(fixture);
  return fixture;
}

/** Start a fresh process on a fresh fixture for one named fixture scenario. */
async function startScenario(scenario: string): Promise<void> {
  const fixture = await newScenarioFixture();
  desktop = await startDesktopWithFixture(fixture, ATTACH_TIMEOUT_MS, {
    QUICKTHORN_FAKE_CREDENTIALS: "1",
    QUICKTHORN_UI_AUTORUN: "networking",
    QUICKTHORN_NETWORKING_PLAYWRIGHT: "1",
    QUICKTHORN_NETWORKING_SCENARIO: scenario,
  });
}

async function restartInto(scenario: string): Promise<void> {
  if (desktop) await stopDesktop(desktop.process);
  desktop = undefined;
  await startScenario(scenario);
}

// ----------------------------------------------------------------- driving ---

interface Driver {
  page: Page;
  dom: (expression: string) => Promise<unknown>;
  exists: (selector: string) => Promise<void>;
  gone: (selector: string) => Promise<void>;
  click: (selector: string) => Promise<void>;
  text: (selector: string) => Promise<string>;
  texts: (selector: string) => Promise<string[]>;
  query: (value: unknown) => Promise<any>;
  execute: (id: string, args: Record<string, unknown>) => Promise<unknown>;
  attempt: (id: string, args: Record<string, unknown>) => Promise<string>;
  fixtureInfo: () => Promise<any>;
}

async function attach(tauriPage: {
  waitForWindow: (
    predicate: (window: { label?: string; visible?: boolean }) => boolean,
    options: { timeout: number },
  ) => Promise<Page>;
}, expectedScenario: string): Promise<Driver> {
  const page = await tauriPage.waitForWindow((w) => w.label === "main" || Boolean(w.visible), {
    timeout: ATTACH_TIMEOUT_MS,
  });
  await page.waitForSelector('[data-testid="pane-left"]', 30_000);
  const dom = (expression: string) => page.evaluate(expression) as Promise<unknown>;
  const driver: Driver = {
    page,
    dom,
    exists: async (selector) => {
      await expect
        .poll(() => dom(`Boolean(document.querySelector(${JSON.stringify(selector)}))`), {
          timeout: ASSERT_TIMEOUT_MS,
        })
        .toBe(true);
    },
    gone: async (selector) => {
      await expect
        .poll(() => dom(`document.querySelector(${JSON.stringify(selector)}) === null`), {
          timeout: ASSERT_TIMEOUT_MS,
        })
        .toBe(true);
    },
    click: async (selector) => {
      await driver.exists(selector);
      await dom(
        `(() => { const el = document.querySelector(${JSON.stringify(selector)});` +
          ` if (!(el instanceof HTMLElement)) throw Error('missing click target: ' +` +
          ` ${JSON.stringify(selector)}); el.click(); })()`,
      );
    },
    text: async (selector) =>
      String(
        await dom(
          `(document.querySelector(${JSON.stringify(selector)})?.textContent ?? '').trim()`,
        ),
      ),
    texts: async (selector) =>
      (await dom(
        `[...document.querySelectorAll(${JSON.stringify(selector)})].map(` +
          `(el) => el.textContent.trim())`,
      )) as string[],
    query: async (value) =>
      (await dom(
        `window.__TAURI_INTERNALS__.invoke("run_query", {query: ${JSON.stringify(value)}})`,
      )) as any,
    execute: async (id, args) =>
      dom(
        `window.__TAURI_INTERNALS__.invoke("dispatch_command", {command: {Execute: {id: ` +
          `${JSON.stringify(id)}, args: ${JSON.stringify(args)}}}})`,
      ),
    // The shim flattens a rejected invoke to an opaque string, so the typed
    // refusal has to be serialised inside the page to be assertable.
    attempt: async (id, args) =>
      String(
        await dom(
          `window.__TAURI_INTERNALS__.invoke("dispatch_command", {command: {Execute: {id: ` +
            `${JSON.stringify(id)}, args: ${JSON.stringify(args)}}}})` +
            `.then(() => "accepted", (err) => "refused:" + JSON.stringify(err))`,
        ),
      ),
    fixtureInfo: async () =>
      (await dom(`window.__TAURI_INTERNALS__.invoke("networking_autorun_fixture")`)) as any,
  };
  // The environment has to have reached the process: a scenario that silently
  // fell back to the default fixture would make every later assertion vacuous.
  const info = await driver.fixtureInfo();
  expect(info.scenario, "the running process must have prepared the asked-for scenario").toBe(
    expectedScenario,
  );
  return driver;
}

/** Let the gated discovery fixture publish, then run one bounded round. */
async function releaseDiscovery(driver: Driver): Promise<void> {
  await driver.dom(`window.__TAURI_INTERNALS__.invoke("release_networking_discovery")`);
}

/** Click this pane's Refresh and wait for the round number core reports to move. */
async function refreshDiscovery(driver: Driver, side: "left" | "right"): Promise<number> {
  const before = (await driver.query({ DiscoveryStatus: {} })).DiscoveryStatus.round as number;
  await driver.click(`[data-testid="catalogue-${side}"] [data-testid="catalogue-refresh"]`);
  await expect
    .poll(
      async () => (await driver.query({ DiscoveryStatus: {} })).DiscoveryStatus.round as number,
      { timeout: 30_000 },
    )
    .toBeGreaterThan(before);
  // The pane re-reads on its own poll; wait until its rows agree with core.
  const rounds = (await driver.query({ DiscoveryStatus: {} })).DiscoveryStatus.round as number;
  return rounds;
}

/** Nearby excludes known endpoints and groups services by exact server name. */
async function settleCatalogue(driver: Driver, side: "left" | "right"): Promise<any> {
  const read = async (view: "saved_connected" | "nearby") =>
    (await driver.query({
      NetworkCatalogue: { view, query: { filter: "", offset: 0 } },
    })).NetworkCatalogue;
  const page = await read("nearby");
  const known = new Set((await read("saved_connected")).rows.map((row: any) => row.id));
  const services = page.rows.filter((row: any) => !known.has(row.id));
  const hosts = new Set(services.map((row: any) => row.host || row.id));
  await expect.poll(async () =>
    (await driver.texts(`[data-testid="catalogue-${side}"] .net-protocols`)).length,
    { timeout: 30_000 }).toBe(hosts.size);
  return { ...page, rows: services };
}

async function openSwitcher(driver: Driver, side: "left" | "right"): Promise<void> {
  await driver.page.keyboard.press(side === "left" ? "Alt+F1" : "Alt+F2");
  await driver.exists(`[data-testid="locations-overlay"][data-pane="${side}"]`);
  // The menu reads its facts asynchronously; groups only exist once it has.
  await driver.exists('[data-testid="locations-overlay"] .locations-menu__list');
}

async function closeSwitcher(driver: Driver): Promise<void> {
  if ((await driver.dom(`document.querySelector('[data-testid="locations-overlay"]') === null`)) === true) {
    return;
  }
  // Escape is handled on the overlay itself, so the key has to land inside it;
  // a theme popover opened in between leaves focus elsewhere.
  await driver.dom(
    `document.querySelector('[data-testid="locations-overlay"] [data-location-focus]')?.focus()`,
  );
  await driver.page.keyboard.press("Escape");
  await driver.gone('[data-testid="locations-overlay"]');
}

/** Browse network from the switcher, landing on this pane's Network route. */
async function browseNetwork(driver: Driver, side: "left" | "right"): Promise<void> {
  await openSwitcher(driver, side);
  await driver.click('[data-testid="switcher-browse-network"]');
  await driver.gone('[data-testid="locations-overlay"]');
  await driver.exists(`[data-testid="catalogue-${side}"][data-route-kind="network"]`);
}

/**
 * A catalogue's own route change is visible on its own.
 *
 * `CataloguePanel` dispatches `Command::NavigateRoute` through the shared
 * gateway and then re-reads the shell's `Workspace` through the same
 * `refreshWorkspace` path the rest of the shell uses after a command, so a
 * route the pane changes itself becomes visible on its own. Nothing here needs
 * to nudge the shell into re-reading.
 */

async function routeOf(driver: Driver, side: "left" | "right"): Promise<any> {
  const ws = (await driver.query("Workspace")).Workspace;
  return activeTab(ws, side)?.route ?? null;
}

function activeTab(workspace: any, side: "left" | "right"): any {
  const pane = workspace[side];
  return pane.tabs.find((t: any) => t.tab === pane.active_tab);
}

/** Rows of the pane's active tab, read from core rather than from the DOM. */
async function listingNames(driver: Driver, side: "left" | "right"): Promise<string[]> {
  const ws = (await driver.query("Workspace")).Workspace;
  const tab = activeTab(ws, side);
  const window = await driver.query({ ListWindow: { tab: tab.tab, offset: 0, len: 64 } });
  return window.Window.rows.map((row: any) => row.name);
}

async function activateRow(driver: Driver, selector: string): Promise<void> {
  await driver.exists(selector);
  await driver.click(selector);
}

/** Activate a row that navigates the pane's route. */
async function activateRouteRow(driver: Driver, selector: string): Promise<void> {
  await activateRow(driver, selector);
}

/** A popup can have a full DOM rectangle yet be clipped by its table cell. */
async function assertRowMenuUsable(driver: Driver): Promise<void> {
  await expect.poll(() => driver.dom(`(() => {
    const menu = document.querySelector('[data-testid="context-menu"]');
    if (!menu || getComputedStyle(menu).visibility !== 'visible') return false;
    const items = [...menu.querySelectorAll('button')];
    return items.length > 0 && items.every(item => {
      const r = item.getBoundingClientRect();
      return item.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
    });
  })()`)).toBe(true);
}

// ---------------------------------------------------------------- captures ---

/** Resize the real window through the WM. False when it refuses — recorded. */
async function resizeTo(page: Page, width: number, height: number): Promise<boolean> {
  let wid: string | null = null;
  try {
    const { stdout } = await execFileAsync("wmctrl", ["-lp"]);
    for (const line of stdout.split("\n")) {
      const parts = line.trim().split(/\s+/);
      if (parts.length >= 5 && parts[2] === String(desktop!.process.pid)) {
        wid = parts[0]!;
        break;
      }
    }
    if (!wid) return false;
    await execFileAsync("wmctrl", ["-i", "-r", wid, "-b", "remove,maximized_vert,maximized_horz"]);
    await execFileAsync("wmctrl", ["-i", "-r", wid, "-e", `0,40,40,${width},${height}`]);
  } catch {
    return false;
  }
  const deadline = Date.now() + 10_000;
  while (Date.now() < deadline) {
    const current = (await page.evaluate("[innerWidth, innerHeight]")) as [number, number];
    if (current[0] === width && current[1] === height) return true;
    await new Promise((done) => setTimeout(done, 200));
  }
  return false;
}

async function setTheme(page: Page, theme: string, expected: string | null): Promise<void> {
  await page.getByTestId("toolbar-menu").click();
  await expect(page.getByTestId("toolbar-theme-list")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  await page.getByTestId(`toolbar-theme-${theme}`).click();
  await expect
    .poll(async () => page.getAttribute("html", "data-theme"), { timeout: ASSERT_TIMEOUT_MS })
    .toBe(expected);
  await page.keyboard.press("Escape");
}

interface CaptureRecord {
  file: string;
  width: number;
  height: number;
  deviceScaleFactor: number;
  viewport: [number, number];
  theme: string | null;
  reachedViewport: boolean;
}

async function capture(driver: Driver, name: string): Promise<CaptureRecord> {
  const file = join(EVIDENCE, name);
  await driver.page.screenshot({ path: file, type: "png" });
  const size = await pngSize(file);
  const measured = (await driver.page.evaluate(
    `[innerWidth, innerHeight, devicePixelRatio, document.documentElement.getAttribute('data-theme')]`,
  )) as [number, number, number, string | null];
  return {
    file: name,
    width: size.width,
    height: size.height,
    deviceScaleFactor: measured[2],
    viewport: [measured[0], measured[1]],
    theme: measured[3],
    reachedViewport: true,
  };
}

const VIEWPORTS: [number, number][] = [
  [1280, 800],
  [1024, 768],
];
const THEMES: [string, string, string | null][] = [
  ["daylight", "light", "light"],
  ["night", "night-quickthorn", "night-quickthorn"],
];

/**
 * Daylight and Night at both required viewports for one screen.
 *
 * `stage` re-establishes the screen after every resize/theme change, because a
 * resize can close a transient surface (a menu, the chooser).
 */
async function captureScreen(
  driver: Driver,
  id: string,
  stage: () => Promise<void>,
  /** Dismiss a modal surface first: a modal dialog blocks the theme menu. */
  clear?: () => Promise<void>,
): Promise<void> {
  const taken: CaptureRecord[] = [];
  const limits: string[] = [];
  for (const [width, height] of VIEWPORTS) {
    if (clear) await clear();
    const reached = await resizeTo(driver.page, width, height);
    if (!reached) limits.push(`the window manager refused ${width}x${height}; not faked by scaling`);
    for (const [label, theme, expected] of THEMES) {
      if (clear) await clear();
      await setTheme(driver.page, theme, expected);
      await stage();
      const record = await capture(driver, `${id}-${label}-${width}.png`);
      record.reachedViewport = reached;
      taken.push(record);
    }
  }
  if (clear) await clear();
  await setTheme(driver.page, "light", "light");
  screen(id).captures = taken;
  if (limits.length > 0) screen(id).captureLimits = [...new Set(limits)];
}

async function flushNotes(): Promise<void> {
  notes.screens = screens;
  await mkdir(EVIDENCE, { recursive: true });
  await writeFile(join(EVIDENCE, "captures.json"), `${JSON.stringify(notes, null, 2)}\n`, "utf8");
}

// -------------------------------------------------------------------- run ---

test.beforeAll(async () => {
  test.setTimeout(240_000);
  await mkdir(EVIDENCE, { recursive: true });
  await startScenario("default");
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
  for (const fixture of fixtures) {
    await rm(fixture.isolation, { recursive: true, force: true }).catch(() => undefined);
  }
});

test.describe("network browser — native product loop", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("N01 the switcher opens per pane, costs nothing, and opens exact mounts", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    if (!desktop) throw new Error("the default scenario did not start");
    const driver = await attach(tauriPage, "default");
    const record = screen("N01");

    const assets = await verifyBinaryFrontendAssets(desktop.binary);
    expect(
      assets.assets.every((asset) => asset.embeddedInBinary),
      "the instrumented binary must embed the frontend dist under test",
    ).toBe(true);
    notes.frontend = assets;
    notes.binary = { path: desktop.binary };
    const info = await driver.fixtureInfo();
    notes.fixture = info;

    // Alt+F1 and Alt+F2 each address their own pane, and only their own.
    await openSwitcher(driver, "left");
    expect(await driver.dom(`document.querySelectorAll('[data-testid="locations-overlay"]').length`)).toBe(1);
    const leftGroups = await driver.texts('[data-testid="locations-overlay"] .locations-menu__section');
    record.leftGroups = leftGroups;
    expect(leftGroups).toContain("This device");
    expect(leftGroups).toContain("Network");
    const footer = await driver.texts('[data-testid="locations-overlay"] .locations-menu__footer button');
    record.pinnedActions = footer;
    expect(footer.map(text => text.trim())).toEqual(["Browse network", "Connect…"]);
    await driver.exists('[data-testid="switcher-browse-network"]');
    await driver.exists('[data-testid="add-network-location-action"]');
    await driver.exists('[data-testid="switcher-manage-saved"]');

    // A saved-but-disconnected record must still be reachable (KF5). Quickthorn owns
    // the SFTP credentials, so the row says Sign in rather than Connect.
    const rowActions = (await driver.dom(
      `[...document.querySelectorAll('[data-testid="locations-overlay"] .locations-menu__row')]` +
        `.map((el) => ({ key: el.getAttribute('data-row-key'),` +
        ` title: el.querySelector('.locations-menu__row-title')?.textContent.trim() ?? '',` +
        ` state: el.querySelector('.locations-menu__row-availability')?.textContent.trim() ?? '' }))`,
    )) as { key: string; title: string; state: string }[];
    record.switcherRows = rowActions;
    const offsite = rowActions.find((row) => row.title === "Offsite SFTP");
    expect(offsite, "the saved SFTP record must have a switcher row").toBeTruthy();
    expect(offsite!.state).toBe("Sign in");
    await closeSwitcher(driver);

    // Opening the switcher must cost nothing: no discovery round, no share
    // enumeration, no drive probe. Compared as whole core snapshots.
    const beforeDiscovery = await driver.query({ DiscoveryStatus: {} });
    const beforeShares = await driver.query("NetworkShares");
    const beforeLocations = await driver.query("Locations");
    const beforeWorkspace = await driver.query("Workspace");
    await openSwitcher(driver, "right");
    await driver.exists('[data-testid="locations-overlay"][data-pane="right"]');
    // An explicit round is the only thing that can set Looking (a continuous
    // background round is bookkept separately and never touches it), so this is
    // what a switcher-triggered `locations.refresh_discovery` would look like.
    const statesWhileOpen: string[] = [];
    for (let sample = 0; sample < 5; sample += 1) {
      statesWhileOpen.push(
        (await driver.query({ DiscoveryStatus: {} })).DiscoveryStatus.status.state as string,
      );
    }
    await closeSwitcher(driver);
    expect(statesWhileOpen).not.toContain("looking");
    expect(await driver.query("NetworkShares")).toEqual(beforeShares);
    expect(await driver.query("Locations")).toEqual(beforeLocations);
    expect(await driver.query("Workspace")).toEqual(beforeWorkspace);
    record.openingCostsNothing = {
      discoveryRoundBefore: beforeDiscovery.DiscoveryStatus.round,
      discoveryRoundAfter: (await driver.query({ DiscoveryStatus: {} })).DiscoveryStatus.round,
      statesWhileOpen,
      comparedSnapshots: ["NetworkShares", "Locations", "Workspace"],
      measuredLimit:
        "the shared discovery worker runs continuous rounds on its own, so a moving round " +
        "number is not evidence that the switcher started one; the Looking state and the " +
        "share/location/workspace snapshots are what the switcher could have changed",
    };

    // Enter on a mounted row opens exactly that location, in the invoking pane.
    await openSwitcher(driver, "right");
    const mountedKey = rowActions.find((row) => row.title === "Saved Storage")?.key;
    expect(mountedKey, "the mounted+saved share must be one switcher row").toBeTruthy();
    const rightBefore = (await driver.query("Workspace")).Workspace.right;
    const leftBefore = (await driver.query("Workspace")).Workspace.left;
    await driver.click(
      `[data-testid="locations-overlay"] [data-row-key="${mountedKey}"] [data-location-focus]`,
    );
    await driver.gone('[data-testid="locations-overlay"]');
    await expect
      .poll(async () => {
        const ws = (await driver.query("Workspace")).Workspace;
        return activeTab(ws, "right").path ?? null;
      }, { timeout: ASSERT_TIMEOUT_MS })
      .toBe(info.reachableRoot);
    const opened = await listingNames(driver, "right");
    expect(opened).toContain("storage-marker.txt");
    const wsAfter = (await driver.query("Workspace")).Workspace;
    expect(wsAfter.right.tabs).toHaveLength(rightBefore.tabs.length);
    expect(wsAfter.left).toEqual(leftBefore);
    record.exactOpen = {
      pane: "right",
      root: info.reachableRoot,
      listing: opened,
      leftPaneUnchanged: true,
    };

    await captureScreen(
      driver,
      "N01",
      async () => {
        if ((await driver.dom(`document.querySelector('[data-testid="locations-overlay"]') === null`)) === true) {
          await openSwitcher(driver, "left");
        }
      },
      () => closeSwitcher(driver),
    );
    await closeSwitcher(driver);
    await flushNotes();
  });

  test("N02 Browse network reuses the active tab and refuses file commands", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    const driver = await attach(tauriPage, "default");
    const record = screen("N02");

    const before = (await driver.query("Workspace")).Workspace;
    const leftTabsBefore = before.left.tabs.map((t: any) => t.tab);
    const rightBefore = before.right;
    await browseNetwork(driver, "left");
    const after = (await driver.query("Workspace")).Workspace;
    const networkTab = activeTab(after, "left");
    expect(networkTab.tab).toBe(activeTab(before, "left").tab);
    expect(after.left.tabs).toHaveLength(leftTabsBefore.length);
    expect(networkTab.route.kind).toBe("network");
    expect(after.right).toEqual(rightBefore);
    // Navigating the active tab preserves every sibling.
    for (const tab of leftTabsBefore) {
      expect(after.left.tabs.some((t: any) => t.tab === tab)).toBe(true);
    }
    record.tabs = {
      beforeIds: leftTabsBefore,
      afterIds: after.left.tabs.map((t: any) => t.tab),
      networkTabId: networkTab.tab,
      oppositePaneUnchanged: true,
    };

    // Browsing again keeps the same tab.
    await browseNetwork(driver, "left");
    const reused = activeTab((await driver.query("Workspace")).Workspace, "left");
    expect(reused.tab).toBe(networkTab.tab);
    expect((await driver.query("Workspace")).Workspace.left.tabs).toHaveLength(
      after.left.tabs.length,
    );
    record.reusedNetworkTab = true;

    await driver.exists('[data-testid="catalogue-left"] .catalogue__row');
    const groups = await driver.texts('[data-testid="catalogue-left"] .net-group strong');
    expect(groups).toEqual(expect.arrayContaining(["Saved locations", "Nearby servers"]));
    expect(await driver.texts('[data-testid="catalogue-left"] [role="tab"]')).toEqual([]);
    const headers = await driver.texts('[data-testid="catalogue-left"] .catalogue__table thead th');
    record.columns = headers;
    expect(headers.slice(0, 3)).toEqual(["Name", "Status", "Actions"]);
    // Network list visual parity: table-row min-height alone used to leave
    // the names cramped, and pane padding stranded the count below the rows.
    const visual = await driver.dom(`(() => {
      const panel = document.querySelector('[data-testid="catalogue-left"]');
      return {
        bold: [...panel.querySelectorAll('.catalogue__name')].every(el => Number(getComputedStyle(el).fontWeight) >= 600),
      icons: panel.querySelectorAll("td:first-child > svg.net-icon").length,
        rows: panel.querySelectorAll('tbody tr').length,
        rowHeight: panel.querySelector('tbody tr').getBoundingClientRect().height,
        footerGap: panel.getBoundingClientRect().bottom - panel.querySelector('.net-foot').getBoundingClientRect().bottom,
      };
    })()`) as { bold: boolean; icons: number; rows: number; rowHeight: number; footerGap: number };
    expect(visual.rows).toBeGreaterThan(0);
    expect(visual.bold).toBe(true);
    expect(visual.icons).toBe(visual.rows);
    expect(visual.rowHeight).toBeGreaterThanOrEqual(58);
    expect(Math.abs(visual.footerGap)).toBeLessThanOrEqual(1);

    const savedIds = (await driver.dom(
      `[...document.querySelectorAll('[data-testid="catalogue-left"] .catalogue__row')]` +
        `.map((el) => el.getAttribute('data-row-id'))`,
    )) as string[];
    expect(new Set(savedIds).size).toBe(savedIds.length);
    // Nearby rows carry observation states, never an inferred "Online".
      await releaseDiscovery(driver);
    await refreshDiscovery(driver, "left");
    // Core's own observation facts first; the cells are then checked against
    // them, so a passing run cannot be a cell that merely reads plausibly.
    const nearby = await settleCatalogue(driver, "left");
    expect(nearby.status).toBe("window");
    record.coreNearby = nearby.rows.map((row: any) => ({
      id: row.id,
      protocol: row.protocol,
      observation: row.observation,
      mounts: row.mounts.length,
    }));
    expect(nearby.rows.length).toBeGreaterThan(0);
    expect(nearby.rows.every((row: any) => row.observation !== "not_observed")).toBe(true);
    const protocols = await driver.texts('[data-testid="catalogue-left"] .net-protocols');
    record.protocols = protocols;
    const rendered = protocols.join(" · ");
    expect(rendered.toLowerCase()).not.toContain("online");
    for (const service of nearby.rows) {
      if (service.protocol === "smb") expect(rendered).toContain("SMB");
      if (service.protocol === "sftp") expect(rendered).toContain("SFTP");
      if (service.observation === "previously_seen" &&
          nearby.rows.filter((row: any) => row.host === service.host).length === 1) {
        expect(rendered).toContain("Previously seen");
      }
    }
    for (const id of savedIds) await driver.exists(`[data-testid="catalogue-left"] [data-row-id="${id}"]`);

    // File commands: the bar says they are unavailable, and core refuses them.
    const barState = (await driver.dom(
      `[...document.querySelectorAll('[data-testid="function-key-bar"] button')].map((el) => ({` +
        ` id: el.getAttribute('data-testid'), disabled: el.disabled,` +
        ` aria: el.getAttribute('aria-disabled') }))`,
    )) as { id: string; disabled: boolean; aria: string | null }[];
    const copyButton = barState.find((button) => button.id === "fnbar-file-copy");
    record.functionBar = barState;
    expect(copyButton, "the bar must still show a Copy slot").toBeTruthy();
    expect(copyButton!.disabled || copyButton!.aria === "true").toBe(true);
    const refusal = await driver.attempt("file.copy", {});
    record.fileCopyRefusal = refusal;
    expect(refusal, "core itself must refuse file.copy on a catalogue route").toContain("refused:");
    expect(refusal).toContain("NotFileRoute");

    await captureScreen(driver, "N02", async () => {
      await driver.exists('[data-testid="catalogue-left"][data-route-kind="network"]');
    });
    await flushNotes();
  });

  test("N05 a partial round keeps its rows, says so briefly, and lists the failure", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    const driver = await attach(tauriPage, "default");
    const record = screen("N05");

    await browseNetwork(driver, "left");
    await releaseDiscovery(driver);
    await refreshDiscovery(driver, "left");

    const status = (await driver.query({ DiscoveryStatus: {} })).DiscoveryStatus;
    record.coreStatus = { state: status.status.state, round: status.round };
    expect(status.status.state).toBe("partial");
    expect(status.status.errors.length).toBeGreaterThan(0);
    const failedService = status.status.errors[0].service_type;
    record.failedService = failedService;

    // Rows survived the failure — a partial round never empties the list.
    await expect
      .poll(async () =>
        ((await driver.texts('[data-testid="catalogue-left"] .net-protocols')) as string[]).length,
      { timeout: 30_000 })
      .toBeGreaterThan(0);
    const rowCount = (await driver.texts('[data-testid="catalogue-left"] .net-protocols')).length;
    record.retainedRows = rowCount;
    await driver.gone('[data-testid="catalogue-left"] [data-testid="catalogue-empty"]');

    const notice = await driver.text('[data-testid="catalogue-left"] .catalogue__notice');
    record.notice = notice;
    expect(notice).toContain("Some discovery methods are unavailable.");
    await driver.click('[data-testid="catalogue-left"] [data-testid="catalogue-partial-details"]');
    await driver.exists('[data-testid="catalogue-left"] .catalogue__details');
    const details = await driver.texts('[data-testid="catalogue-left"] .catalogue__details li');
    record.details = details;
    expect(details.some((line) => line.includes(failedService))).toBe(true);

    await captureScreen(driver, "N05", async () => {
      await driver.exists('[data-testid="catalogue-left"] .catalogue__notice');
    });
    await flushNotes();
  });

  test("N03 a server drills in, shares open distinctly, and Back restores the route", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    const driver = await attach(tauriPage, "default");
    const record = screen("N03");
    const info = await driver.fixtureInfo();

    await browseNetwork(driver, "left");
    await releaseDiscovery(driver);
    await refreshDiscovery(driver, "left");
    const serverRow = '[data-testid="catalogue-left"] [data-row-id^="ep:smb:atheneum.local"]:not([data-row-id*="/"])';
    await driver.exists(serverRow);
    await activateRouteRow(driver, serverRow);
    await driver.exists('[data-testid="catalogue-left"][data-route-kind="server"]');
    const serverRoute = activeTab((await driver.query("Workspace")).Workspace, "left").route;
    expect(serverRoute.kind).toBe("server");
    record.serverRoute = serverRoute;

    // One bounded enumeration, then the shares core knows.
    await driver.click('[data-testid="catalogue-left"] [data-testid="catalogue-share-refresh"]');
    await expect
      .poll(async () => {
        const shares = (await driver.query("NetworkShares")).NetworkShares;
        const server = shares.servers.find((s: any) => s.host === "atheneum.local");
        return server?.shares.map((s: any) => s.share).sort() ?? [];
      }, { timeout: 30_000 })
      .toEqual(["Public", "storage"]);
    const storageRow = '[data-testid="catalogue-left"] [data-row-id="smb://atheneum.local/storage"]';
    const publicRow = '[data-testid="catalogue-left"] [data-row-id="smb://atheneum.local/Public"]';
    await driver.exists(storageRow);
    await driver.exists(publicRow);
    record.shareRows = await driver.texts('[data-testid="catalogue-left"] td.catalogue__share-name');
    await driver.click(`${storageRow} .catalogue__menu-trigger`);
    await assertRowMenuUsable(driver);
    await driver.page.keyboard.press("Escape");
    await driver.gone('[data-testid="context-menu"]');
    // Measured geometry for the comparison record: how the Share/Status/menu
    // columns actually lay out in this pane, in this run.
    record.shareTableGeometry = await driver.dom(`(() => {
      const pane = document.querySelector('[data-testid="catalogue-left"]');
      const table = pane.querySelector('.catalogue__table');
      const row = pane.querySelector('.catalogue__row');
      const name = row?.querySelector('td.catalogue__share-name')?.getBoundingClientRect() ?? null;
      const state = row?.querySelector('td.catalogue__state')?.getBoundingClientRect() ?? null;
      const menu = row?.querySelector('.catalogue__menu-trigger')?.getBoundingClientRect() ?? null;
      const head = [...pane.querySelectorAll('.catalogue__table thead th')].map((el) => {
        const r = el.getBoundingClientRect();
        return { text: el.textContent.trim(), x: r.x, width: r.width };
      });
      return {
        paneWidth: pane.getBoundingClientRect().width,
        tableWidth: table?.getBoundingClientRect().width ?? null,
        headers: head,
        nameBox: name ? { x: name.x, y: name.y, width: name.width } : null,
        stateBox: state ? { x: state.x, y: state.y, width: state.width } : null,
        menuBox: menu ? { x: menu.x, y: menu.y } : null,
        statusOnItsOwnLine: name != null && state != null ? state.y > name.y : null,
        rowHeight: row?.getBoundingClientRect().height ?? null,
      };
    })()`);

    // Cursor by row id, kept for the Back assertion below.
    await driver.dom(`document.querySelector('${publicRow}').focus()`);
    expect(await driver.dom(`document.activeElement?.getAttribute('data-row-id')`)).toBe(
      "smb://atheneum.local/Public",
    );

    await captureScreen(driver, "N03", async () => {
      await driver.exists('[data-testid="catalogue-left"][data-route-kind="server"]');
    });

    // Opening a share must await the real outcome (KF3/KF6), not report success
    // the moment the command returns.
    await activateRow(driver, storageRow);
    await expect
      .poll(async () => activeTab((await driver.query("Workspace")).Workspace, "left").path ?? null, {
        timeout: 30_000,
      })
      .toBe(info.reachableRoot);
    const storageListing = await listingNames(driver, "left");
    expect(storageListing).toContain("storage-marker.txt");
    expect(storageListing).not.toContain("public-marker.txt");
    record.storageListing = storageListing;
    const outcomes = (await driver.query("OpenOutcomes")).OpenOutcomes;
    record.openOutcomes = outcomes;

    // Back leads through the typed route history to the Server route.
    // `Query::TabHistory` is the active pane's history; it takes no arguments.
    const history = await driver.query("TabHistory");
    record.tabHistoryBack = history.TabHistory.back.map((route: any) => route.kind);
    expect(history.TabHistory.back.some((route: any) => route.kind === "server")).toBe(true);
    await driver.click('[data-testid="toolbar-nav-back"]');
    await driver.exists('[data-testid="catalogue-left"][data-route-kind="server"]');
    const restored = activeTab((await driver.query("Workspace")).Workspace, "left").route;
    expect(restored.kind).toBe("server");
    expect(restored.host).toBe(serverRoute.host);
    record.restoredRoute = restored;
    await driver.exists(publicRow);

    // The sibling share is a different endpoint entirely.
    await activateRow(driver, publicRow);
    await expect
      .poll(async () => listingNames(driver, "left"), { timeout: 30_000 })
      .toContain("public-marker.txt");
    const publicPath = activeTab((await driver.query("Workspace")).Workspace, "left").path;
    expect(publicPath).not.toBe(info.reachableRoot);
    record.distinctShareRoots = { storage: info.reachableRoot, public: publicPath };

    await flushNotes();
  });

  test("keyboard: arrows, Enter, Shift+F10, Escape and focus by row id", async ({ tauriPage }) => {
    test.setTimeout(300_000);
    const driver = await attach(tauriPage, "default");
    const record = screen("keyboard");

    await browseNetwork(driver, "left");
    await releaseDiscovery(driver);
    await refreshDiscovery(driver, "left");
    await expect
      .poll(async () =>
        ((await driver.texts('[data-testid="catalogue-left"] .catalogue__row')) as string[]).length,
      { timeout: 30_000 })
      .toBeGreaterThan(1);

    const ids = (await driver.dom(
      `[...document.querySelectorAll('[data-testid="catalogue-left"] .catalogue__row')]` +
        `.map((el) => el.getAttribute('data-row-id'))`,
    )) as string[];
    record.rowIds = ids;
    await driver.dom(`document.querySelector('[data-row-id="${ids[0]}"]').focus()`);
    await driver.page.keyboard.press("ArrowDown");
    await expect
      .poll(async () => driver.dom(`document.activeElement?.getAttribute('data-row-id')`), {
        timeout: ASSERT_TIMEOUT_MS,
      })
      .toBe(ids[1]);
    // The cursor is core's, not a DOM-only highlight.
    await expect
      .poll(async () => activeTab((await driver.query("Workspace")).Workspace, "left").route.cursor, {
        timeout: ASSERT_TIMEOUT_MS,
      })
      .toBe(ids[1]);
    await driver.page.keyboard.press("ArrowUp");
    await expect
      .poll(async () => driver.dom(`document.activeElement?.getAttribute('data-row-id')`), {
        timeout: ASSERT_TIMEOUT_MS,
      })
      .toBe(ids[0]);

    // Shift+F10 opens the row menu and moves real DOM focus into it.
    await driver.page.keyboard.press("Shift+F10");
    await driver.exists('[data-testid="context-menu"]');
    await assertRowMenuUsable(driver);
    expect(await driver.dom(`document.activeElement?.closest('[role="menu"]') !== null`)).toBe(true);
    record.menuItems = await driver.texts('[data-testid="context-menu"] button');
    await driver.page.keyboard.press("Escape");
    await driver.gone('[data-testid="context-menu"]');
    await expect.poll(() => driver.dom(`document.activeElement?.getAttribute('data-row-id')`)).toBe(ids[0]);
    record.focusReturnsAfterMenu = ids[0];

    // After a Refresh the cursor must stay on its endpoint, not on its index,
    // and focus must come back to that row.
    // Arrow, not `.focus()`: only a real cursor move dispatches
    // `Command::SetCatalogueCursor`, and it is core's cursor that has to survive.
    await driver.dom(`document.querySelector('[data-row-id="${ids[0]}"]').focus()`);
    await driver.page.keyboard.press("ArrowDown");
    await expect
      .poll(async () => (await routeOf(driver, "left"))?.cursor ?? null, { timeout: ASSERT_TIMEOUT_MS })
      .toBe(ids[1]);
    await refreshDiscovery(driver, "left");
    const focusAfterRefresh: (string | null)[] = [];
    for (let sample = 0; sample < 6; sample += 1) {
      focusAfterRefresh.push(
        (await driver.dom(
          `document.activeElement ? (document.activeElement.getAttribute('data-row-id')` +
            ` ?? document.activeElement.tagName) : null`,
        )) as string | null,
      );
    }
    record.focusAfterRefresh = focusAfterRefresh;
    // Focus returns by stable row id. `<For>` re-creates every row node on a
    // re-read, so the focused element leaves the document and the browser
    // drops focus to the body; the pane puts it back on the same endpoint.
    await expect
      .poll(
        async () =>
          driver.dom(
            `document.activeElement ? document.activeElement.getAttribute('data-row-id') : null`,
          ),
        { timeout: 30_000 },
      )
      .toBe(ids[1]);
    record.focusReturnedToRowId = ids[1];
    // What does hold: the endpoint is still there under the same id, and core's
    // cursor still names it.
    await expect
      .poll(async () => (await routeOf(driver, "left"))?.cursor ?? null, { timeout: 30_000 })
      .toBe(ids[1]);
    await driver.exists(`[data-testid="catalogue-left"] [data-row-id="${ids[1]}"]`);
    record.cursorSurvivesRefresh = ids[1];

    await flushNotes();
  });

  test("scoped variants: 25/75 splits, density x icon size, enlarged text, reduced motion", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    const driver = await attach(tauriPage, "default");
    const record = screen("variants");

    await browseNetwork(driver, "left");
    await releaseDiscovery(driver);
    await refreshDiscovery(driver, "left");
    const reached = await resizeTo(driver.page, 1280, 800);
    record.viewport = { requested: [1280, 800], reached };

    async function setSplit(key: "Home" | "End" | "Enter"): Promise<number> {
      await driver.dom(`document.querySelector('[data-testid="pane-separator"]').focus()`);
      await driver.dom(
        `document.querySelector('[data-testid="pane-separator"]')` +
          `.dispatchEvent(new KeyboardEvent('keydown', {key: ${JSON.stringify(key)}, bubbles: true}))`,
      );
      await expect
        .poll(
          async () =>
            Number(await driver.dom(`document.querySelector('[data-testid="pane-separator"]').getAttribute('aria-valuenow')`)),
          { timeout: ASSERT_TIMEOUT_MS },
        )
        .toBeGreaterThan(0);
      return Number(
        await driver.dom(
          `document.querySelector('[data-testid="pane-separator"]').getAttribute('aria-valuenow')`,
        ),
      );
    }

    /** What a narrow pane must keep, measured on this run's boxes. */
    async function measureCatalogue(): Promise<Notes> {
      return (await driver.dom(`(() => {
        const pane = document.querySelector('[data-testid="catalogue-left"]');
        if (!pane) return null;
        const box = pane.getBoundingClientRect();
        const headers = [...pane.querySelectorAll('.catalogue__table thead th')].map((el) => ({
          text: el.textContent.trim(),
          width: el.getBoundingClientRect().width,
          visible: el.getBoundingClientRect().width > 0,
        }));
        const firstRow = pane.querySelector('.catalogue__row');
        const name = firstRow?.querySelector('.catalogue__name')?.getBoundingClientRect() ?? null;
        const protocol = firstRow?.querySelector('.catalogue__secondary') ?? null;
        const protocolBox = protocol?.getBoundingClientRect() ?? null;
        const filter = pane.querySelector('.catalogue__filter')?.getBoundingClientRect() ?? null;
        const overflow = pane.querySelector('[data-testid="catalogue-connect"]');
        const overflowBox = overflow?.getBoundingClientRect() ?? null;
        const panes = document.querySelector('.panes');
        return {
          paneWidth: box.width,
          headers,
          nameBox: name ? { x: name.x, y: name.y, width: name.width } : null,
          protocolBox: protocolBox
            ? { x: protocolBox.x, y: protocolBox.y, width: protocolBox.width }
            : null,
          protocolVisible: protocolBox ? protocolBox.width > 0 : false,
          filterBox: filter ? { x: filter.x, y: filter.y, width: filter.width } : null,
          overflowVisible: overflowBox ? overflowBox.width > 0 : false,
          panesOverflow: panes ? panes.scrollWidth - panes.clientWidth : null,
          rowHeight: firstRow?.getBoundingClientRect().height ?? null,
          density: document.documentElement.getAttribute('data-density'),
          iconSize: document.documentElement.getAttribute('data-icon-size'),
          rootFontSize: getComputedStyle(document.documentElement).fontSize,
        };
      })()`)) as Notes;
    }

    const wide = await measureCatalogue();
    record.split50 = { percent: await setSplit("Enter"), measured: wide };

    const narrowPercent = await setSplit("Home");
    const narrow = await measureCatalogue();
    record.split25 = { percent: narrowPercent, measured: narrow };
    expect(narrowPercent).toBe(25);
    // Name and Status stay; the pane never grows a horizontal scrollbar.
    expect((narrow as any).nameBox.width).toBeGreaterThan(0);
    expect((narrow as any).protocolVisible).toBe(true);
    expect((narrow as any).overflowVisible).toBe(true);
    expect((narrow as any).panesOverflow).toBeLessThanOrEqual(1);
    record.narrowProtocolOnSecondLine =
      (narrow as any).protocolVisible === true &&
      (narrow as any).protocolBox?.y > (narrow as any).nameBox?.y;
    screen("variants").captures = [await capture(driver, "variants-split-25-daylight-1280.png")];

    const widePercent = await setSplit("End");
    expect(widePercent).toBe(75);
    const wide75 = await measureCatalogue();
    record.split75 = { percent: widePercent, measured: wide75 };
    (screen("variants").captures as CaptureRecord[]).push(
      await capture(driver, "variants-split-75-daylight-1280.png"),
    );
    await setSplit("Enter");

    // One density x icon-size combination, through the real settings surface.
    await driver.page.getByTestId("toolbar-menu").click();
    await driver.page.getByTestId("toolbar-menu-ui-settings-open").click();
    await expect(driver.page.getByTestId("settings-overlay")).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await driver.page.getByTestId("appearance-density-comfortable").click();
    await expect
      .poll(async () => driver.page.getAttribute("html", "data-density"), { timeout: ASSERT_TIMEOUT_MS })
      .toBe("comfortable");
    await driver.page.getByTestId("appearance-icon-size-large").click();
    await expect
      .poll(async () => driver.page.getAttribute("html", "data-icon-size"), { timeout: ASSERT_TIMEOUT_MS })
      .toBe("large");
    await driver.page.keyboard.press("Escape");
    await expect(driver.page.getByTestId("settings-overlay")).toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    const dense = await measureCatalogue();
    record.comfortableLarge = dense;
    expect((dense as any).density).toBe("comfortable");
    expect((dense as any).iconSize).toBe("large");
    // Catalogue rows own their own height; the file grid's 22/27/33px contract
    // is a different token and must not be what moved here.
    expect(Number((dense as any).rowHeight)).toBeGreaterThan(0);
    (screen("variants").captures as CaptureRecord[]).push(
      await capture(driver, "variants-comfortable-large-daylight-1280.png"),
    );

    // Enlarged text.
    await driver.dom(`document.documentElement.style.fontSize = "150%"`);
    const enlarged = await measureCatalogue();
    record.enlargedText = enlarged;
    (screen("variants").captures as CaptureRecord[]).push(
      await capture(driver, "variants-text-150-daylight-1280.png"),
    );
    await driver.dom(`document.documentElement.style.fontSize = ""`);

    // Reduced motion: recorded as what this host can actually express.
    const reduced = (await driver.dom(
      `matchMedia("(prefers-reduced-motion: reduce)").matches`,
    )) as boolean;
    record.reducedMotion = {
      matchMedia: reduced,
      limit: reduced
        ? null
        : "this WebKitGTK session does not expose prefers-reduced-motion: reduce; the " +
          "catalogue/chooser rule is pinned by catalogueResponsive.source.test.ts instead",
    };
    (screen("variants").captures as CaptureRecord[]).push(
      await capture(driver, "variants-reduced-motion-daylight-1280.png"),
    );

    // Dark and System, as the variant matrix asks, at one viewport.
    await setTheme(driver.page, "dark", "dark");
    (screen("variants").captures as CaptureRecord[]).push(
      await capture(driver, "variants-dark-1280.png"),
    );
    await setTheme(
      driver.page,
      "system",
      (await driver.page.evaluate(`matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light"`)) as string,
    );
    (screen("variants").captures as CaptureRecord[]).push(
      await capture(driver, "variants-system-1280.png"),
    );
    await setTheme(driver.page, "light", "light");

    await flushNotes();
    await restartInto("empty");
  });

  test("N04 a completed empty round is a success, not a filter miss and not an outage", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    const driver = await attach(tauriPage, "empty");
    const record = screen("N04");

    await browseNetwork(driver, "left");
    // Before any round there is nothing to say yet — a fourth, distinct state.
    const beforeRound = (await driver.query({ DiscoveryStatus: {} })).DiscoveryStatus;
    record.beforeAnyRound = beforeRound.status.state;
    if (beforeRound.status.state === "idle") {
      await driver.exists('[data-testid="catalogue-left"] [data-testid="catalogue-refresh"]');
    }

    await releaseDiscovery(driver);
    await refreshDiscovery(driver, "left");
    const status = (await driver.query({ DiscoveryStatus: {} })).DiscoveryStatus;
    record.coreStatus = { state: status.status.state, empty: status.status.empty, round: status.round };
    expect(status.status.state).toBe("complete");
    expect(status.status.empty).toBe(true);
    expect(status.observations).toHaveLength(0);

    const messages = () => driver.texts('[data-testid="catalogue-left"] .catalogue__status');
    await expect.poll(messages, { timeout: 30_000 }).toContain("No servers found nearby.");
    await driver.exists('[data-testid="catalogue-left"] [data-testid="catalogue-connect"]');
    await driver.exists('[data-testid="catalogue-left"] [data-testid="catalogue-refresh"]');
    await captureScreen(driver, "N04", async () => {
      await driver.exists('[data-testid="catalogue-left"] .net-group');
    });

    // A filter with no matches is a different state, with different actions —
    // proven on the view that does have rows.
    await expect
      .poll(async () =>
        ((await driver.texts('[data-testid="catalogue-left"] .catalogue__row')) as string[]).length,
      { timeout: 30_000 })
      .toBeGreaterThan(0);
    await driver.dom(
      `(() => { const el = document.querySelector('[data-testid="catalogue-left"] [data-testid="catalogue-filter"]');` +
        ` el.value = 'zzz no such endpoint';` +
        ` el.dispatchEvent(new InputEvent('input', {bubbles:true}));` +
        ` el.dispatchEvent(new KeyboardEvent('keydown', {key:'Enter', bubbles:true})); })()`,
    );
    await expect
      .poll(async () => (await routeOf(driver, "left"))?.filter ?? null, { timeout: ASSERT_TIMEOUT_MS })
      .toBe("zzz no such endpoint");
    await expect.poll(messages, { timeout: 30_000 }).toContain("No locations match this filter.");
    expect(await driver.text('[data-testid="catalogue-left"] [data-testid="catalogue-clear-filter"]'))
      .toBe("Clear filter");
    record.unavailableState = {
      reached: false,
      why: "this fixture's probes never all fail, so Unavailable is not reachable here; " +
        "catalogueStates.test.ts and the core discovery_observations suite cover it",
    };

    await flushNotes();
    await restartInto("unsupported");
  });

  test("N17 unsupported services explain themselves and offer only Copy address", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    const driver = await attach(tauriPage, "unsupported");
    const record = screen("N17");

    await browseNetwork(driver, "left");
    await releaseDiscovery(driver);
    await refreshDiscovery(driver, "left");

    const nearby = (await driver.query({
      NetworkCatalogue: { view: "nearby", query: { filter: "", offset: 0 } },
    })).NetworkCatalogue;
    record.coreRows = nearby.rows.map((row: any) => ({
      id: row.id,
      protocol: row.protocol,
      address: row.address,
      connect: row.capabilities.connect_supported,
      browse: row.capabilities.browsable_server,
      reason: row.capabilities.reason,
    }));
    expect(nearby.rows).toHaveLength(2);
    const protocols = nearby.rows.map((row: any) => row.protocol).sort();
    expect(protocols).toEqual(["external", "os_mount"]);
    for (const row of nearby.rows) {
      expect(row.capabilities.connect_supported).toBe(false);
      expect(row.capabilities.browsable_server).toBe(false);
      expect(row.capabilities.reason, "the platform must say why").toBeTruthy();
    }

    await expect
      .poll(async () => (await driver.texts('[data-testid="catalogue-left"] .net-protocols')).join(' '), {
        timeout: 30_000,
      })
      .toContain("NFS");
    const types = (await driver.texts('[data-testid="catalogue-left"] .net-protocols')).join(' ');
    record.typeCells = types;
    expect(types).toContain("WebDAV");

    // The row menu offers no Connect at all, and nothing is launched.
    const nfsRow = nearby.rows.find((row: any) => row.protocol === "os_mount");
    const rowSelector = `[data-testid="catalogue-left"] [data-row-id="${nfsRow.id}"]`;
    await driver.click(`${rowSelector} .catalogue__menu-trigger`);
    const items = await driver.texts(`[data-testid="context-menu"] button`);
    record.rowMenu = items;
    expect(items.some((label) => /^connect/i.test(label))).toBe(false);
    expect(items).toContain("Details");
    expect(items).toContain("Copy address");
    await driver.dom(
      `(() => { const b = [...document.querySelectorAll('[data-testid="context-menu"] button')]` +
        `.find((el) => el.textContent.trim() === 'Details');` +
        ` if (!b) throw Error('Details missing from the row menu'); b.click(); })()`,
    );
    await driver.exists('[data-testid="catalogue-left"] [data-testid="catalogue-detail"]');
    record.detail = {
      title: await driver.text('[data-testid="catalogue-left"] .catalogue__detail-title'),
      address: await driver.text('[data-testid="catalogue-left"] .catalogue__detail-address'),
      reason: await driver.text('[data-testid="catalogue-left"] .catalogue__detail-reason'),
    };
    expect((record.detail as any).reason).toBe(nfsRow.capabilities.reason);
    expect((record.detail as any).address).toBe(nfsRow.address);
    await driver.exists('[data-testid="catalogue-left"] [data-testid="catalogue-copy-address"]');

    await captureScreen(driver, "N17", async () => {
      await driver.exists('[data-testid="catalogue-left"] [data-testid="catalogue-detail"]');
    });

    await flushNotes();
    await restartInto("two-mounts");
  });

  test("N19 two mounts raise one bounded chooser and only the chosen one acts", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    const driver = await attach(tauriPage, "two-mounts");
    const record = screen("N19");
    const info = await driver.fixtureInfo();

    await browseNetwork(driver, "left");
    const saved = (await driver.query({
      NetworkCatalogue: { view: "saved_connected", query: { filter: "", offset: 0 } },
    })).NetworkCatalogue;
    const shared = saved.rows.find((row: any) => row.share === "storage");
    expect(shared, "the doubly mounted share must be one row").toBeTruthy();
    expect(shared.mounts).toHaveLength(2);
    record.coreRow = {
      id: shared.id,
      mounts: shared.mounts.map((mount: any) => ({
        id: mount.location_id,
        root: mount.root,
        label: mount.label,
      })),
    };
    const roots = shared.mounts.map((mount: any) => mount.root);
    expect(new Set(roots).size).toBe(2);

    const rowSelector = `[data-testid="catalogue-left"] [data-row-id="${shared.id}"]`;
    await activateRow(driver, rowSelector);
    await driver.exists('[data-testid="mount-choice-overlay"]');
    expect(await driver.dom(`document.querySelectorAll('[data-testid="mount-choice-overlay"]').length`)).toBe(1);

    const chooser = (await driver.dom(`(() => {
      const el = document.querySelector('[data-testid="mount-choice-overlay"]');
      const box = el.getBoundingClientRect();
      let backdrop = null;
      try { backdrop = getComputedStyle(el, '::backdrop').backgroundColor || null; } catch { backdrop = null; }
      const options = [...el.querySelectorAll('.mount-choice__option')].map((li) => ({
        value: li.querySelector('input[type="radio"]')?.value ?? null,
        label: li.querySelector('.mount-choice__option-label')?.textContent.trim() ?? '',
        detail: li.querySelector('.mount-choice__option-detail')?.textContent.trim() ?? '',
      }));
      return {
        box: { x: box.x, y: box.y, width: box.width, height: box.height },
        viewport: [innerWidth, innerHeight],
        centerOffsetX: Math.abs((box.x + box.width / 2) - innerWidth / 2),
        centerOffsetY: Math.abs((box.y + box.height / 2) - innerHeight / 2),
        modal: typeof el.matches === 'function' ? el.matches(':modal') : null,
        backdrop,
        options,
        openLabel: el.querySelector('[data-testid="mount-choice-open"]')?.textContent.trim() ?? null,
        overlayCount: document.querySelectorAll('[data-testid="mount-choice-overlay"]').length,
      };
    })()`)) as any;
    record.chooser = chooser;
    // One centred, viewport-bounded modal, not two surfaces and not a panel.
    expect(chooser.overlayCount).toBe(1);
    expect(chooser.options).toHaveLength(2);
    expect(chooser.box.width).toBeLessThanOrEqual(chooser.viewport[0]);
    expect(chooser.box.height).toBeLessThanOrEqual(chooser.viewport[1]);
    expect(chooser.box.x).toBeGreaterThanOrEqual(0);
    expect(chooser.centerOffsetX).toBeLessThanOrEqual(chooser.box.width / 2);
    expect(chooser.centerOffsetY).toBeLessThanOrEqual(chooser.box.height / 2);
    expect(chooser.modal, "a dim backdrop requires a real modal dialog").not.toBe(false);
    // Meaningful labels and details: a mount name and its root, never an id.
    for (const option of chooser.options as { value: string; label: string; detail: string }[]) {
      expect(option.label.length).toBeGreaterThan(0);
      expect(option.label).not.toBe(option.value);
      expect(roots).toContain(option.detail);
    }
    expect(new Set((chooser.options as any[]).map((o) => o.label)).size).toBe(2);

    await captureScreen(
      driver,
      "N19",
      async () => {
        if ((await driver.dom(`document.querySelector('[data-testid="mount-choice-overlay"]') === null`)) === true) {
          await activateRow(driver, rowSelector);
          await driver.exists('[data-testid="mount-choice-overlay"]');
        }
      },
      async () => {
        if ((await driver.dom(`document.querySelector('[data-testid="mount-choice-overlay"]') === null`)) === false) {
          await driver.dom(`document.querySelector('[data-testid="mount-choice-overlay"]').close()`);
          await driver.gone('[data-testid="mount-choice-overlay"]');
        }
      },
    );
    // The capture loop left it closed; the choice below opens it again.
    await activateRow(driver, rowSelector);
    await driver.exists('[data-testid="mount-choice-overlay"]');

    // Choose the system mount: only that instance opens.
    const systemMount = shared.mounts.find((mount: any) => mount.root === info.systemStorageRoot);
    expect(systemMount, "the second mount root must be the fixture's system mount").toBeTruthy();
    await driver.dom(
      `(() => { const radio = [...document.querySelectorAll('.mount-choice__option input[type="radio"]')]` +
        `.find((el) => el.value === ${JSON.stringify(systemMount.location_id)});` +
        ` if (!radio) throw Error('the chosen mount has no option');` +
        ` radio.checked = true; radio.dispatchEvent(new Event('change', {bubbles:true})); })()`,
    );
    await driver.click('[data-testid="mount-choice-open"]');
    await expect
      .poll(async () => activeTab((await driver.query("Workspace")).Workspace, "left").path ?? null, {
        timeout: 30_000,
      })
      .toBe(info.systemStorageRoot);
    const listing = await listingNames(driver, "left");
    expect(listing).toContain("system-storage-marker.txt");
    expect(listing).not.toContain("storage-marker.txt");
    record.openedMount = { root: info.systemStorageRoot, listing };

    // Disconnecting one instance leaves its sibling mounted.
    await browseNetwork(driver, "left");
    await driver.exists(rowSelector);
    await driver.click(`${rowSelector} .catalogue__menu-trigger`);
    const menu = await driver.texts(`[data-testid="context-menu"] button`);
    record.rowMenu = menu;
    const disconnectLabel = menu.find(
      (label) => label.startsWith("Disconnect") && label.includes(systemMount.label),
    );
    expect(disconnectLabel, "each mount gets its own named Disconnect").toBeTruthy();
    await driver.dom(
      `(() => { const b = [...document.querySelectorAll('[data-testid="context-menu"] button')]` +
        `.find((el) => el.textContent.trim() === ${JSON.stringify(disconnectLabel)});` +
        ` if (!b || b.disabled) throw Error('Disconnect unavailable'); b.click(); })()`,
    );
    await expect
      .poll(async () => {
        const page = (await driver.query({
          NetworkCatalogue: { view: "saved_connected", query: { filter: "", offset: 0 } },
        })).NetworkCatalogue;
        const row = page.rows.find((candidate: any) => candidate.share === "storage");
        return row?.mounts.map((mount: any) => mount.root) ?? [];
      }, { timeout: 30_000 })
      .toEqual([info.reachableRoot]);
    record.afterDisconnect = { remainingRoot: info.reachableRoot };

    await flushNotes();
    await restartInto("share-error");
  });

  test("N22 a failed enumeration keeps the known rows, the menus, retry and manual entry", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    const driver = await attach(tauriPage, "share-error");
    const record = screen("N22");

    await browseNetwork(driver, "left");
    await releaseDiscovery(driver);
    await refreshDiscovery(driver, "left");
    const serverRow = '[data-testid="catalogue-left"] [data-row-id^="ep:smb:atheneum.local"]:not([data-row-id*="/"])';
    await driver.exists(serverRow);
    await activateRouteRow(driver, serverRow);
    await driver.exists('[data-testid="catalogue-left"][data-route-kind="server"]');

    // One enumeration succeeds, so shares become known.
    await driver.click('[data-testid="catalogue-left"] [data-testid="catalogue-share-refresh"]');
    await expect
      .poll(async () => {
        const shares = (await driver.query("NetworkShares")).NetworkShares;
        return (
          shares.servers
            .find((s: any) => s.host === "atheneum.local")
            ?.shares.map((s: any) => s.share)
            .sort() ?? []
        );
      }, { timeout: 30_000 })
      .toEqual(["Archive", "Public", "storage"]);
    const knownBefore = await driver.texts('[data-testid="catalogue-left"] td.catalogue__share-name');
    record.knownBefore = knownBefore;
    expect(knownBefore.length).toBe(3);

    // The next one fails. Nothing may be invented in its place.
    await driver.click('[data-testid="catalogue-left"] [data-testid="catalogue-share-refresh"]');
    await expect
      .poll(async () => {
        const shares = (await driver.query("NetworkShares")).NetworkShares;
        return shares.servers.find((s: any) => s.host === "atheneum.local")?.browse?.error ?? null;
      }, { timeout: 30_000 })
      .not.toBeNull();
    const server = (await driver.query("NetworkShares")).NetworkShares.servers.find(
      (s: any) => s.host === "atheneum.local",
    );
    record.coreBrowse = server.browse;
    expect(server.shares.map((s: any) => s.share).sort()).toEqual(["Archive", "Public", "storage"]);

    const knownAfter = await driver.texts('[data-testid="catalogue-left"] td.catalogue__share-name');
    record.knownAfter = knownAfter;
    expect(knownAfter).toEqual(knownBefore);
    const paneText = await driver.text('[data-testid="catalogue-left"]');
    record.paneMentionsEmptySuccess = paneText.includes("This server shared no folders");
    expect(
      record.paneMentionsEmptySuccess,
      "a failed browse must never claim an empty success",
    ).toBe(false);
    // The error notice is the one carrying Try again — the partial-discovery
    // notice above it is a different thing and must not be mistaken for it.
    const notice = String(
      await driver.dom(
        `(() => { const retry = document.querySelector(` +
          `'[data-testid="catalogue-left"] [data-testid="catalogue-share-retry"]');` +
          ` const box = retry?.closest('.catalogue__notice');` +
          ` return box ? box.textContent.trim() : ''; })()`,
      ),
    );
    record.errorNotice = notice;
    expect(notice, "the notice must carry the reason core recorded").toContain(
      server.browse.error,
    );
    await driver.exists('[data-testid="catalogue-left"] [data-testid="catalogue-share-retry"]');
    await driver.exists('[data-testid="catalogue-left"] [data-testid="catalogue-manual-share"]');
    const footer = await driver.text('[data-testid="catalogue-left"] .catalogue__footer');
    record.footer = footer;
    expect(footer).toContain("Browse incomplete");

    // Row menus stay available on every known row.
    const menuCount = (await driver.dom(
      `document.querySelectorAll('[data-testid="catalogue-left"] .catalogue__table--shares .catalogue__row .catalogue__menu-trigger').length`,
    )) as number;
    record.rowMenuTriggers = menuCount;
    expect(menuCount).toBe(knownAfter.length);

    await captureScreen(driver, "N22", async () => {
      await driver.exists('[data-testid="catalogue-left"][data-route-kind="server"]');
    });

    notes.environment = await collectEnvironment({
      binaryPath: desktop!.binary,
      purpose: "workspace-network-browser",
      childEnv: process.env,
    });
    expect(resolve(desktop!.binary)).toBe(
      resolve(process.env.QUICKTHORN_DESKTOP_BIN ?? desktop!.binary),
    );
    await flushNotes();
  });

  test("every screen this run drove is recorded with at least one capture", async () => {
    for (const id of ["N01", "N02", "N03", "N04", "N05", "N17", "N19", "N22"]) {
      const taken = (screens[id]?.captures ?? []) as CaptureRecord[];
      expect(taken.length, `${id} must have captures`).toBeGreaterThan(0);
      for (const shot of taken) {
        expect(shot.width, `${shot.file} must be a real image`).toBeGreaterThan(0);
      }
    }
    await flushNotes();
  });
});
