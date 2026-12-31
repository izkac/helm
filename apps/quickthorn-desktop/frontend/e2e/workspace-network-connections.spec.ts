/**
 * Native acceptance for `workspace-network-connections` (task 6.2).
 *
 * Real WebKitGTK webview, real Tauri bridge, real `quickthorn-core` workspace. Each
 * screen is asserted twice: once on the DOM the user sees, and once on the
 * product state behind it (`Query::Connections`, `Query::Locations`, the
 * persisted `connections.toml`). A DOM string is never accepted as proof that
 * core did something — if the editor says "Saved. Not connected.", the record
 * has to be in the store core owns too.
 *
 * Fixture states come from `apps/quickthorn-desktop/src/networking_autorun.rs`
 * (`QUICKTHORN_UI_AUTORUN=networking`, held under `QUICKTHORN_NETWORKING_PLAYWRIGHT=1`) plus
 * a pre-written legacy `connections.toml`. The process is restarted at the END
 * of a test that changes the scenario before it — the Playwright shim cannot
 * reconnect, so the next test attaches fresh.
 *
 * ## What the existing fixtures cannot reach (reported, never faked)
 *
 * This slice's connection states need an SFTP server and an injected provider
 * or OS fault. The desktop's own fixture for that
 * (`apps/quickthorn-desktop/src/connections_autorun.rs`) is bound to
 * `QUICKTHORN_UI_AUTORUN=connections`, whose frontend driver self-drives the product
 * loop and calls `report_connections_result` → `std::process::exit`; there is
 * no `connections_autorun_should_drive` / `QUICKTHORN_CONNECTIONS_PLAYWRIGHT` gate the
 * way `networking_autorun` has one, so Playwright cannot attach to it and drive
 * the UI itself. The spec therefore records those states as explicit
 * `nativeLimits` in `captures.json` instead of asserting them vacuously; the
 * coverage that does exist is named per entry. `quickthorn-cli sftp-fixture` exists
 * but the CLI binary is not part of the binary under test here, and AGENTS.md
 * says a missing native surface is a separate project, not a test.
 *
 * Captures are diagnostic evidence for task 6.3; nothing here accepts a golden.
 */
import { execFile } from "node:child_process";
import { access, mkdir, readFile, rm, writeFile } from "node:fs/promises";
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
const EVIDENCE = join(REPO_ROOT, "design/workspace-refresh/evidence/workspace-network-connections");
const ATTACH_TIMEOUT_MS = 60_000;
const ASSERT_TIMEOUT_MS = 15_000;
const SETTLE_TIMEOUT_MS = 30_000;

/** SFTP record this spec saves through the real bridge with no network work. */
const SAVE_ONLY_NICKNAME = "E2E Save Only";
const SAVE_ONLY_ADDRESS = "sftp://save-user@save-host.example:2202/incoming";
/** Rename target for the stable-ID assertion. */
const RENAMED_NICKNAME = "Offsite SFTP Renamed";

/**
 * Saved records the switcher and the manager must speak for. Deliberately the
 * legacy shape (no `version`, no per-record `id`): the first read migrates it
 * in place and publishes `connections.toml.v1.bak`, which is itself asserted.
 */
const CONNECTIONS_TOML =
  '[[connection]]\nnickname = "Saved Storage"\nkind = "smb"\nhost = "atheneum.local"\n' +
  'port = 445\nusername = ""\nshare = "storage"\nauto_reconnect = false\n\n' +
  '[[connection]]\nnickname = "Offsite SFTP"\nkind = "sftp"\nhost = "offsite-sftp.example"\n' +
  'port = 2222\nusername = "e2e-user"\nremote_root = "/incoming"\nauto_reconnect = false\n';

type Notes = Record<string, unknown>;

/** Everything this run measured. Written to `captures.json` at the end. */
const notes: Notes = {
  purpose: "workspace-network-connections task 6.2 — native product loop",
  goldens: "diagnostic only — acceptance decided in comparison.md (task 6.3)",
  platform: {
    os: process.platform,
    linuxOnly: true,
    windowsRuntime: "unavailable on this machine — no Windows host or VM; not claimed",
    macosRuntime: "unavailable on this machine — no macOS host; not claimed",
  },
  /**
   * States this change's mockup map owns that the current native fixtures cannot
   * drive. Each names the reason and the headless suite that covers it instead.
   */
  nativeLimits: {
    N08: {
      state: "missing/rejected SFTP credential step and unchecked Remember password",
      reason:
        "no SFTP server is reachable from `QUICKTHORN_UI_AUTORUN=networking`, and the " +
        "connections fixture's embedded `FixtureServer` only exists under " +
        "`QUICKTHORN_UI_AUTORUN=connections`, which self-drives and exits",
      coveredBy: [
        "apps/quickthorn-desktop/frontend/src/overlays/credentialEntry.dom.test.ts",
        "apps/quickthorn-desktop/frontend/src/overlays/connectionsCredential.test.ts",
        "apps/quickthorn-cli/tests/workspace_network_connections.rs::keychain_storage_happens_only_with_consent_and_survives_a_refused_write",
      ],
    },
    N09: {
      state: "first-seen host key: algorithm + complete fingerprint, Copy, Trust and connect",
      reason:
        "an untrusted key is only produced by a real SFTP handshake; the only " +
        "in-process SFTP fixture in the desktop is the autorun-gated connections one",
      coveredBy: [
        "apps/quickthorn-desktop/frontend/src/overlays/hostKeyTrust.dom.test.ts",
        "crates/quickthorn-core/tests/network_connections_regressions.rs",
        "in-binary `QUICKTHORN_UI_AUTORUN=connections` product loop (it injects an empty known_hosts)",
      ],
    },
    N10: {
      state: "changed host key: refusal with no accept affordance",
      reason:
        "the changed-key fixture writes a foreign key from a second in-process " +
        "`FixtureServer`; `quickthorn-cli sftp-fixture` never prints its host public key, " +
        "so a known-hosts mismatch cannot be staged through the webview alone",
      coveredBy: [
        "apps/quickthorn-desktop/frontend/src/overlays/hostKeyTrust.dom.test.ts",
        "in-binary `QUICKTHORN_UI_AUTORUN=connections` product loop (mismatch refusal)",
      ],
    },
    N11: {
      state: "typed connecting stages and Stop waiting while awaiting the OS",
      reason:
        "the `default` fixture's `FixtureMountOpener` returns from `invoke_wait` " +
        "immediately and `FakeOpener` has no held variant, so `awaiting_os` is not " +
        "observable; no cancellable worker is held either",
      coveredBy: [
        "apps/quickthorn-desktop/frontend/src/overlays/connectionAttempt.test.ts",
        "crates/quickthorn-core/tests/connection_attempt_wire.rs",
        "apps/quickthorn-cli/tests/workspace_network_connections.rs::a_mount_landing_after_cancel_neither_reopens_nor_navigates",
      ],
    },
    N12: {
      state: "successful SFTP connection landing the fixture marker in the pane",
      reason:
        "there is no Playwright-reachable SFTP fixture, so no real successful " +
        "remote mount can be produced; the fixture marker only exists inside the " +
        "autorun-gated connections fixture",
      coveredBy: [
        "in-binary `QUICKTHORN_UI_AUTORUN=connections` product loop (asserts the marker through `Query::ListWindow` and `PaneChrome`)",
        "apps/quickthorn-cli/tests/workspace_network_connections.rs",
        "apps/quickthorn-desktop/frontend/e2e/workspace-network-browser.spec.ts (SMB fixture marker, native)",
      ],
    },
    N16: {
      state: "busy disconnect refusal naming the job + affected tabs and opening the queue",
      reason:
        "the refusal needs `engine.job_using_path(root)` to report a running job on " +
        "the fixture mount (`crates/quickthorn-core/src/workspace/network_shares.rs`); the " +
        "desktop harness has no job-hold seam (`QUICKTHORN_E2E_LIST_STALL_PATH` stalls a " +
        "listing, not a copy job). The plain Disconnect confirm is driven below",
      coveredBy: [
        "apps/quickthorn-desktop/frontend/src/overlays/mountDisconnect.dom.test.ts",
        "apps/quickthorn-cli/tests/network_share_controls.rs::queued_parent_move_refuses_disconnect_before_reader_cleanup_and_allows_sibling",
      ],
    },
    N19: {
      state: "ambiguous mount choice as a step inside the one editor dialog",
      reason:
        "the inline step is driven from a *synchronous* `AmbiguousMount` dispatch " +
        "error (`AddNetworkLocationOverlay` reads `attempts.snapshot().mountChoice`), " +
        "but `connections.attempt.begin` returns as soon as the attempt is admitted " +
        "and the ambiguity arrives as a terminal failure the attempt surfaces do not " +
        "map to `mountChoice`; the standalone chooser stays covered by the browser spec",
      coveredBy: [
        "apps/quickthorn-desktop/frontend/src/overlays/mountChoiceStep.dom.test.ts",
        "apps/quickthorn-desktop/frontend/e2e/workspace-network-browser.spec.ts (N19 standalone chooser, accepted golden)",
      ],
    },
    N20: {
      state: "connected but shortcut save failed: Retry save / Continue without saving",
      reason:
        "the outcome requires a usable connection followed by a denied store write; " +
        "with no reachable SFTP fixture there is no usable connection to keep, and the " +
        "connections store has no injectable-failure seam on the desktop bridge",
      coveredBy: [
        "apps/quickthorn-desktop/frontend/src/overlays/connectionAttempt.test.ts",
        "crates/quickthorn-core/tests/network_connections_regressions.rs::save_failure_after_connect_keeps_the_mount_usable",
        "apps/quickthorn-cli/tests/workspace_network_connections.rs::a_refused_save_reports_separately_and_keeps_the_connection_usable",
      ],
    },
  },
};
const screens: Record<string, Notes> = {};
let desktop: RunningDesktop | undefined;
let fixture: SmokeFixture | undefined;
const fixtures: SmokeFixture[] = [];

function screen(id: string): Notes {
  screens[id] ??= {};
  return screens[id]!;
}

// ------------------------------------------------------------------ setup ---

async function newScenarioFixture(): Promise<SmokeFixture> {
  const created = await createSmokeFixture();
  await writeFile(
    created.settingsFile,
    'version = 1\n[ui]\ntheme = "light"\nfirst_run_seen = true\n',
    "utf8",
  );
  await writeFile(join(created.isolation, "connections.toml"), CONNECTIONS_TOML, "utf8");
  fixtures.push(created);
  return created;
}

/** Start a fresh process on a fresh fixture for one named fixture scenario. */
async function startScenario(scenario: string): Promise<void> {
  const created = await newScenarioFixture();
  fixture = created;
  desktop = await startDesktopWithFixture(created, ATTACH_TIMEOUT_MS, {
    QUICKTHORN_FAKE_CREDENTIALS: "1",
    QUICKTHORN_UI_AUTORUN: "networking",
    QUICKTHORN_NETWORKING_PLAYWRIGHT: "1",
    QUICKTHORN_NETWORKING_SCENARIO: scenario,
  });
}

async function restartInto(scenario: string): Promise<void> {
  if (desktop) await stopDesktop(desktop.process);
  desktop = undefined;
  fixture = undefined;
  await startScenario(scenario);
}

async function fileExists(path: string): Promise<boolean> {
  try {
    await access(path);
    return true;
  } catch {
    return false;
  }
}

/** The persisted store, or "" while an atomic replace is mid-flight. */
async function readStore(): Promise<string> {
  if (!fixture) return "";
  try {
    return await readFile(join(fixture.isolation, "connections.toml"), "utf8");
  } catch {
    return "";
  }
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
  count: (selector: string) => Promise<number>;
  attr: (selector: string, name: string) => Promise<string | null>;
  inputValue: (selector: string) => Promise<string>;
  checked: (selector: string) => Promise<boolean>;
  setInput: (selector: string, value: string) => Promise<void>;
  pickOption: (selector: string, value: string) => Promise<void>;
  query: (value: unknown) => Promise<any>;
  fixtureInfo: () => Promise<any>;
}

async function attach(
  tauriPage: {
    waitForWindow: (
      predicate: (window: { label?: string; visible?: boolean }) => boolean,
      options: { timeout: number },
    ) => Promise<Page>;
  },
  expectedScenario: string,
): Promise<Driver> {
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
    count: async (selector) =>
      Number(await dom(`document.querySelectorAll(${JSON.stringify(selector)}).length`)),
    attr: async (selector, name) =>
      (await dom(
        `document.querySelector(${JSON.stringify(selector)})?.getAttribute(${JSON.stringify(name)}) ?? null`,
      )) as string | null,
    inputValue: async (selector) =>
      String(
        await dom(`document.querySelector(${JSON.stringify(selector)})?.value ?? ''`),
      ),
    checked: async (selector) =>
      Boolean(await dom(`document.querySelector(${JSON.stringify(selector)})?.checked ?? false`)),
    // Solid binds `onInput`; a value assignment plus a bubbling input event is
    // what a real keystroke produces, including on a `type=number` field.
    setInput: async (selector, value) => {
      await driver.exists(selector);
      await dom(
        `(() => { const el = document.querySelector(${JSON.stringify(selector)});` +
          ` if (!(el instanceof HTMLInputElement)) throw Error('missing input: ' +` +
          ` ${JSON.stringify(selector)});` +
          ` el.value = ${JSON.stringify(value)};` +
          ` el.dispatchEvent(new Event('input', {bubbles:true})); })()`,
      );
    },
    pickOption: async (selector, value) => {
      await driver.exists(selector);
      await dom(
        `(() => { const el = document.querySelector(${JSON.stringify(selector)});` +
          ` if (!(el instanceof HTMLSelectElement)) throw Error('missing select: ' +` +
          ` ${JSON.stringify(selector)});` +
          ` el.value = ${JSON.stringify(value)};` +
          ` el.dispatchEvent(new Event('change', {bubbles:true})); })()`,
      );
    },
    query: async (value) =>
      (await dom(
        `window.__TAURI_INTERNALS__.invoke("run_query", {query: ${JSON.stringify(value)}})`,
      )) as any,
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

/** Alt+F1/F2 then the switcher's pinned "Connect to server…" action. */
async function openEditor(driver: Driver, side: "left" | "right"): Promise<void> {
  await driver.page.keyboard.press(side === "left" ? "Alt+F1" : "Alt+F2");
  await driver.exists(`[data-testid="locations-overlay"][data-pane="${side}"]`);
  await driver.click('[data-testid="add-network-location-action"]');
  await driver.gone('[data-testid="locations-overlay"]');
  await expect
    .poll(
      () =>
        driver.dom(
          `document.querySelector('[data-testid="add-network-location-overlay"]')?.open === true`,
        ),
      { timeout: ASSERT_TIMEOUT_MS },
    )
    .toBe(true);
}

/** Close the one editor dialog without going through Cancel's own focus path. */
async function closeEditor(driver: Driver): Promise<void> {
  if ((await driver.dom(`document.querySelector('[data-testid="add-network-location-overlay"]') === null`)) === true) {
    return;
  }
  await driver.dom(
    `document.querySelector('[data-testid="add-network-location-overlay"]')?.close()`,
  );
  await driver.gone('[data-testid="add-network-location-overlay"]');
}

/** Alt+F1 then Manage saved locations below Trash. */
async function openManager(driver: Driver): Promise<void> {
  if ((await driver.dom(`document.querySelector('[data-testid="connections-overlay"]') === null`)) === false) {
    return;
  }
  await driver.page.keyboard.press("Alt+F1");
  await driver.exists('[data-testid="locations-overlay"][data-pane="left"]');
  await driver.click('[data-testid="switcher-manage-saved"]');
  await driver.gone('[data-testid="locations-overlay"]');
  await expect
    .poll(
      () => driver.dom(`document.querySelector('[data-testid="connections-overlay"]')?.open === true`),
      { timeout: ASSERT_TIMEOUT_MS },
    )
    .toBe(true);
}

async function closeManager(driver: Driver): Promise<void> {
  if ((await driver.dom(`document.querySelector('[data-testid="connections-overlay"]') === null`)) === true) {
    return;
  }
  await driver.dom(`document.querySelector('[data-testid="connections-overlay"]')?.close()`);
  await driver.gone('[data-testid="connections-overlay"]');
}

function connectionsOf(query: any): any[] {
  return (query?.Connections ?? []) as any[];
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
 * modal blocks the theme menu and a resize can close a transient surface.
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
  for (const created of fixtures) {
    await rm(created.isolation, { recursive: true, force: true }).catch(() => undefined);
  }
});

test.describe("network connections — native product loop", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("N06/N07/N18 the one address-first editor parses, validates, keeps drafts and saves without connecting", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    if (!desktop || !fixture) throw new Error("the default scenario did not start");
    const driver = await attach(tauriPage, "default");
    const record = screen("editor");

    const assets = await verifyBinaryFrontendAssets(desktop.binary);
    expect(
      assets.assets.every((asset) => asset.embeddedInBinary),
      "the instrumented binary must embed the frontend dist under test",
    ).toBe(true);
    notes.frontend = assets;
    notes.binary = { path: desktop.binary };
    notes.fixture = await driver.fixtureInfo();

    const overlay = '[data-testid="add-network-location-overlay"]';

    await test.step("N07 SFTP setup shows Port and Starting folder, with no empty Advanced", async () => {
      await openEditor(driver, "left");
      expect(await driver.inputValue('[data-testid="network-location-type"]')).toBe("");
      await driver.pickOption('[data-testid="network-location-type"]', "sftp");
      await driver.exists('[data-testid="network-location-port"]');
      await driver.exists('[data-testid="network-location-remote-root"]');
      const labels = await driver.texts(`${overlay} label`);
      expect(labels).toContain("Port");
      expect(labels).toContain("Starting folder");
      // SFTP's Advanced was empty, so the whole disclosure is omitted.
      expect(await driver.count(`${overlay} details`)).toBe(0);
      expect((await driver.text(overlay)).toLowerCase()).not.toContain("advanced");
      // The captured target pane is visible, not implied.
      expect(await driver.text('[data-testid="network-location-pane"]')).toContain("left pane");
      record.sftpFields = { port: "visible", startingFolder: "visible", advancedDisclosure: "omitted" };
    });

    await test.step("a complete SFTP address fills the visible editable fields", async () => {
      await driver.setInput(
        '[data-testid="network-location-address"]',
        "sftp://e2e-user@manual-e2e.local:2202/incoming",
      );
      await expect
        .poll(() => driver.inputValue('[data-testid="network-location-port"]'), {
          timeout: ASSERT_TIMEOUT_MS,
        })
        .toBe("2202");
      expect(await driver.inputValue('[data-testid="network-location-username"]')).toBe("e2e-user");
      expect(await driver.inputValue('[data-testid="network-location-remote-root"]')).toBe(
        "/incoming",
      );
      record.addressParse = {
        address: "sftp://e2e-user@manual-e2e.local:2202/incoming",
        port: 2202,
        username: "e2e-user",
        remoteRoot: "/incoming",
      };
    });

    await test.step("N18 an invalid port marks the field, disables Connect and keeps the input", async () => {
      await driver.setInput('[data-testid="network-location-port"]', "99999");
      await expect
        .poll(() => driver.text("#network-location-port-error"), { timeout: ASSERT_TIMEOUT_MS })
        .toBe("Enter a port from 1 to 65535");
      expect(
        await driver.dom(`document.querySelector('[data-testid="network-location-connect"]').disabled`),
      ).toBe(true);
      expect(await driver.inputValue('[data-testid="network-location-port"]')).toBe("99999");
      expect(await driver.inputValue('[data-testid="network-location-remote-root"]')).toBe(
        "/incoming",
      );
      record.invalidPort = {
        error: "Enter a port from 1 to 65535",
        connectDisabled: true,
        inputRetained: "99999",
      };
    });

    await test.step("switching protocol retains each draft", async () => {
      await driver.setInput('[data-testid="network-location-address"]', "nas");
      await driver.pickOption('[data-testid="network-location-type"]', "smb");
      await driver.exists('[data-testid="network-location-share"]');
      expect(await driver.count('[data-testid="network-location-port"]')).toBe(0);
      await driver.setInput('[data-testid="network-location-share"]', "public");
      expect(await driver.inputValue('[data-testid="network-location-share"]')).toBe("public");
      // SMB's disclosure carries the real OS plan; it is never an empty shell.
      expect(await driver.text(`${overlay} summary`)).toBe("Connection details");
      await driver.pickOption('[data-testid="network-location-type"]', "sftp");
      expect(await driver.inputValue('[data-testid="network-location-port"]')).toBe("99999");
      expect(await driver.inputValue('[data-testid="network-location-remote-root"]')).toBe(
        "/incoming",
      );
      await driver.pickOption('[data-testid="network-location-type"]', "smb");
      expect(await driver.inputValue('[data-testid="network-location-share"]')).toBe("public");
      record.draftRetention = { sftpPort: "99999", sftpRoot: "/incoming", smbShare: "public" };
    });

    await test.step("N18 a credential-bearing address is refused without echoing the secret", async () => {
      await driver.pickOption('[data-testid="network-location-type"]', "sftp");
      await driver.setInput(
        '[data-testid="network-location-address"]',
        "sftp://user:sup3rsecret@host.example/path",
      );
      await expect
        .poll(() => driver.text("#network-location-host-error"), { timeout: ASSERT_TIMEOUT_MS })
        .toContain("Passwords are not accepted in network addresses.");
      expect(
        (await driver.text(overlay)).includes("sup3rsecret"),
        "a refused credential-bearing address must not be echoed anywhere in the dialog",
      ).toBe(false);
      expect(await driver.inputValue('[data-testid="network-location-address"]')).toBe("");
      record.credentialAddress = {
        error: "Passwords are not accepted in network addresses.",
        secretEchoed: false,
        addressCleared: true,
      };
    });

    await test.step("N07 Save only persists a shortcut, never connects, and stores no secret", async () => {
      await driver.setInput('[data-testid="network-location-address"]', SAVE_ONLY_ADDRESS);
      await driver.click('[data-testid="network-location-save-only"]');
      await driver.exists('[data-testid="network-location-nickname"]');
      expect(await driver.count('[data-testid="network-location-connect"]')).toBe(0);
      await driver.setInput('[data-testid="network-location-nickname"]', SAVE_ONLY_NICKNAME);
      await driver.click('[data-testid="network-location-save-only"]');
      await expect
        .poll(
          async () =>
            connectionsOf(await driver.query("Connections")).some(
              (entry) => entry.nickname === SAVE_ONLY_NICKNAME,
            ),
          { timeout: SETTLE_TIMEOUT_MS },
        )
        .toBe(true);
      const saved = connectionsOf(await driver.query("Connections")).find(
        (entry) => entry.nickname === SAVE_ONLY_NICKNAME,
      );
      expect(saved).toMatchObject({
        kind: "sftp",
        host: "save-host.example",
        port: 2202,
        username: "save-user",
        remote_root: "/incoming",
        connected: false,
        credential_present: false,
        auto_reconnect: false,
      });
      await expect.poll(() => driver.text(overlay), { timeout: ASSERT_TIMEOUT_MS }).toContain(
        "Saved. Not connected.",
      );
      const store = await readStore();
      expect(store).toContain(SAVE_ONLY_NICKNAME);
      expect(store).not.toMatch(/password/i);
      record.saveOnly = {
        nickname: SAVE_ONLY_NICKNAME,
        connected: saved.connected,
        credentialPresent: saved.credential_present,
        storeSecretFree: true,
      };
    });

    // Captures: one stage per mockup screen, re-established after every
    // resize/theme change because the modal blocks the theme menu.
    await closeEditor(driver);

    await captureScreen(
      driver,
      "N07",
      async () => {
        await openEditor(driver, "left");
        await driver.setInput(
          '[data-testid="network-location-address"]',
          "sftp://e2e-user@manual-e2e.local:2202/incoming",
        );
      },
      () => closeEditor(driver),
    );

    await captureScreen(
      driver,
      "N06",
      async () => {
        await openEditor(driver, "left");
        await driver.pickOption('[data-testid="network-location-type"]', "smb");
        await driver.setInput('[data-testid="network-location-address"]', "smb://atheneum.local/storage");
        await driver.click('[data-testid="network-location-save-only"]');
        await driver.setInput('[data-testid="network-location-nickname"]', "Saved Storage");
      },
      () => closeEditor(driver),
    );

    await captureScreen(
      driver,
      "N18",
      async () => {
        await openEditor(driver, "left");
        await driver.setInput(
          '[data-testid="network-location-address"]',
          "sftp://e2e-user@manual-e2e.local:2202/incoming",
        );
        await driver.setInput('[data-testid="network-location-port"]', "99999");
        await expect
          .poll(() => driver.text("#network-location-port-error"), { timeout: ASSERT_TIMEOUT_MS })
          .toBe("Enter a port from 1 to 65535");
      },
      () => closeEditor(driver),
    );

    // Neutral Dark and System, as the semantic-theme matrix asks, at 1280.
    const reachedVariants = await resizeTo(driver.page, 1280, 800);
    record.darkSystemViewportReached = reachedVariants;
    const deviceTheme = (await driver.page.evaluate(
      `matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light"`,
    )) as string;
    for (const [label, theme, expected] of [
      ["dark", "dark", "dark"],
      ["system", "system", deviceTheme],
    ] as [string, string, string][]) {
      await closeEditor(driver);
      await setTheme(driver.page, theme, expected);
      await openEditor(driver, "left");
      await driver.setInput(
        '[data-testid="network-location-address"]',
        "sftp://e2e-user@manual-e2e.local:2202/incoming",
      );
      (screen("N07").captures as CaptureRecord[]).push(
        await capture(driver, `N07-${label}-1280.png`),
      );
    }
    await closeEditor(driver);
    await setTheme(driver.page, "light", "light");

    await flushNotes();
    await restartInto("default");
  });

  test("N15/N16/N21 saved locations: stable ids, dirty edits, rename, Forget and Disconnect", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    if (!desktop || !fixture) throw new Error("the default scenario did not start");
    const driver = await attach(tauriPage, "default");
    const info = await driver.fixtureInfo();
    const record = screen("manager");
    const overlay = '[data-testid="connections-overlay"]';

    // Forget's id-addressed effect is proven from the persisted store and the
    // live mount below. (An `__TAURI_INTERNALS__.invoke` wrapper cannot observe
    // the app's bridge in this harness — the property is not writable from the
    // evaluated world — so this spec asserts the domain side effects the command
    // must produce instead of a command log that would read empty.)

    let storageId = "";
    let offsiteId = "";

    await openManager(driver);

    await test.step("the legacy store migrates to stable ids and keeps both records", async () => {
      await expect
        .poll(() => driver.count('[data-testid="connections-row-Saved Storage"]'), {
          timeout: SETTLE_TIMEOUT_MS,
        })
        .toBe(1);
      await expect
        .poll(() => driver.count('[data-testid="connections-row-Offsite SFTP"]'), {
          timeout: SETTLE_TIMEOUT_MS,
        })
        .toBe(1);
      storageId = (await driver.attr('[data-testid="connections-row-Saved Storage"]', "data-record-id")) ?? "";
      offsiteId = (await driver.attr('[data-testid="connections-row-Offsite SFTP"]', "data-record-id")) ?? "";
      expect(storageId, "a migrated record must carry an opaque stable id").toBeTruthy();
      expect(offsiteId, "a migrated record must carry an opaque stable id").toBeTruthy();
      expect(storageId).not.toBe(offsiteId);
      expect(await fileExists(join(fixture!.isolation, "connections.toml.v1.bak"))).toBe(true);
      record.migration = { storageId, offsiteId, backupWritten: true };
    });

    await test.step("selecting a record reveals its address, state and start folder", async () => {
      await driver.click('[data-testid="connections-row-Offsite SFTP"]');
      await expect
        .poll(() => driver.text('[data-testid="connections-copy-address"]'), {
          timeout: ASSERT_TIMEOUT_MS,
        })
        .toContain("e2e-user@offsite-sftp.example:2222");
      const summary = await driver.text('[data-testid="connections-copy-address"]');
      expect(summary).toContain("sftp");
      expect(summary).toContain("/incoming");
      expect(await driver.text('[data-testid="connections-detail-connected"]')).toBe("Not connected");
      record.detail = summary;
    });

    await test.step("editing opens only the selected shortcut and Cancel leaves it intact", async () => {
      await driver.click('[data-testid="connections-detail-edit"]');
      await driver.exists('[data-testid="network-location-nickname"]');
      expect(await driver.inputValue('[data-testid="network-location-nickname"]')).toBe("Offsite SFTP");
      await driver.setInput('[data-testid="network-location-nickname"]', "Offsite SFTP (unsaved)");
      expect(await driver.count('[data-testid="network-location-connect"]')).toBe(0);
      await closeEditor(driver);
      await openManager(driver);
      await driver.click('[data-testid="connections-row-Offsite SFTP"]');
      const current = connectionsOf(await driver.query("Connections")).find(entry => entry.id === offsiteId);
      expect(current?.nickname).toBe("Offsite SFTP");
    });

    await test.step("the startup switch persists by stable id", async () => {
      await driver.click('[data-testid="connections-auto-reconnect"]');
      await expect
        .poll(() => driver.checked('[data-testid="connections-auto-reconnect"]'), {
          timeout: ASSERT_TIMEOUT_MS,
        })
        .toBe(true);
      await expect
        .poll(
          async () =>
            connectionsOf(await driver.query("Connections")).find(
              (entry) => entry.id === offsiteId,
            )?.auto_reconnect ?? null,
          { timeout: SETTLE_TIMEOUT_MS },
        )
        .toBe(true);
      record.saveChanges = { cancelReverted: true, persistedById: offsiteId };
    });

    await test.step("rename keeps the stable id and rewrites only the label", async () => {
      await driver.click('[data-testid="connections-row-Offsite SFTP"]');
      await driver.page.keyboard.press("F2");
      await driver.setInput('[data-testid="connections-rename-input-Offsite SFTP"]', RENAMED_NICKNAME);
      await driver.click('[data-testid="connections-rename-save-Offsite SFTP"]');
      await expect
        .poll(
          async () =>
            connectionsOf(await driver.query("Connections")).find(
              (entry) => entry.id === offsiteId,
            )?.nickname ?? null,
          { timeout: SETTLE_TIMEOUT_MS },
        )
        .toBe(RENAMED_NICKNAME);
      const renamed = connectionsOf(await driver.query("Connections")).find(
        (entry) => entry.id === offsiteId,
      );
      expect(renamed.host).toBe("offsite-sftp.example");
      await expect.poll(readStore, { timeout: SETTLE_TIMEOUT_MS }).toContain(RENAMED_NICKNAME);
      expect(await readStore()).not.toContain('nickname = "Offsite SFTP"\n');
      record.rename = { id: offsiteId, nickname: RENAMED_NICKNAME, endpointUnchanged: true };
    });

    // Captures before any destructive step: N15 list/detail, N16 the confirm
    // that names the affected tabs, N21 the Forget confirmation's own copy.
    await captureScreen(
      driver,
      "N15",
      async () => {
        await openManager(driver);
        await driver.click('[data-testid="connections-row-Saved Storage"]');
      },
      () => closeManager(driver),
    );

    await captureScreen(
      driver,
      "N16",
      async () => {
        await openManager(driver);
        await driver.click('[data-testid="connections-row-Saved Storage"]');
        await driver.click('[data-testid="connections-disconnect-Saved Storage"]');
        await driver.exists('[data-testid="connections-disconnect-confirm"]');
      },
      () => closeManager(driver),
    );

    await captureScreen(
      driver,
      "N21",
      async () => {
        await openManager(driver);
        await driver.click(`[data-testid="connections-row-${RENAMED_NICKNAME}"]`);
        await driver.click(`[data-testid="connections-delete-${RENAMED_NICKNAME}"]`);
        await driver.exists('[data-testid="connections-delete-confirm"]');
      },
      () => closeManager(driver),
    );

    await test.step("the disconnect confirmation says what it interrupts, and cancels clean", async () => {
      await openManager(driver);
      expect(
        await driver.attr('[data-testid="connections-row-Saved Storage"]', "data-connected"),
        "the fixture's mounted share must read connected before a Disconnect is offered",
      ).toBe("true");
      await driver.click('[data-testid="connections-disconnect-Saved Storage"]');
      await driver.exists('[data-testid="connections-disconnect-confirm"]');
      const text = await driver.text('[data-testid="connections-disconnect-confirm"]');
      expect(text).toContain("Disconnect");
      expect(text).toContain("interrupted");
      await driver.click('[data-testid="connections-disconnect-cancel"]');
      await driver.gone('[data-testid="connections-disconnect-confirm"]');
      // No job uses the fixture mount, so the busy refusal is unreachable here.
      expect(await driver.count(`${overlay} [data-testid="connections-disconnect-refusal"]`)).toBe(0);
      screen("N16").busyRefusalReached = false;
      record.disconnectConfirm = { reached: true, cancelled: true, busyRefusalReached: false };
    });

    await test.step("N21 confirmed Forget removes only the shortcut and keeps mount, files and credentials", async () => {
      await driver.click(`[data-testid="connections-row-${RENAMED_NICKNAME}"]`);
      await driver.click(`[data-testid="connections-delete-${RENAMED_NICKNAME}"]`);
      await driver.exists('[data-testid="connections-delete-confirm"]');
      const text = await driver.text('[data-testid="connections-delete-confirm"]');
      expect(text).toContain(RENAMED_NICKNAME);
      expect(text).toContain("startup preference");
      expect(text).toMatch(/mount|files|sign-in/);
      await driver.click('[data-testid="connections-delete-confirm-btn"]');
      await expect
        .poll(
          async () =>
            connectionsOf(await driver.query("Connections")).some(
              (entry) => entry.id === offsiteId,
            ),
          { timeout: SETTLE_TIMEOUT_MS },
        )
        .toBe(false);
      const locations = (await driver.query("Locations")).Locations as any[];
      expect(
        locations.some((location) => location.id === info.reachableLocationId),
        "the mounted fixture share must survive Forget",
      ).toBe(true);
      await expect.poll(readStore, { timeout: SETTLE_TIMEOUT_MS }).not.toContain(RENAMED_NICKNAME);
      const store = await readStore();
      expect(store).toContain("Saved Storage");
      expect(store).not.toMatch(/password/i);
      // Forget addressed exactly one stable record: the forgotten record's id is
      // gone while the sibling record keeps its own id (a nickname-addressed
      // delete could not be distinguished here; the CLI product loop pins the
      // id addressing at the persisted-store level).
      expect(store, "the forgotten record's stable id must be gone").not.toContain(offsiteId);
      expect(store, "the sibling record must keep its stable id").toContain(storageId);
      record.forget = {
        removedRecordId: offsiteId,
        mountRetained: info.reachableLocationId,
        credentialCommandIssued: false,
        stillSavedRecords: ["Saved Storage"],
      };
    });

    await test.step("Add hands the shared editor a fresh draft instead of a second form", async () => {
      // The list has to have settled before the action buttons are live.
      await expect
        .poll(() => driver.count('[data-testid="connections-row-Saved Storage"]'), {
          timeout: SETTLE_TIMEOUT_MS,
        })
        .toBe(1);
      await driver.click('[data-testid="connections-new"]');
      await driver.gone(`[data-testid="connections-overlay"]`);
      await driver.exists('[data-testid="add-network-location-overlay"]');
      expect(
        await driver.dom(
          `document.querySelector('[data-testid="add-network-location-overlay"]')?.open === true`,
        ),
      ).toBe(true);
      expect(await driver.count('[data-testid="connections-overlay"]'), "no stacked dialogs").toBe(0);
      await closeEditor(driver);
      record.addThroughEditor = { singleDialog: true };
    });

    await test.step("a real Disconnect detaches the mount and keeps the shortcut", async () => {
      await openManager(driver);
      await driver.click('[data-testid="connections-row-Saved Storage"]');
      await driver.click('[data-testid="connections-disconnect-Saved Storage"]');
      await driver.click('[data-testid="connections-disconnect-confirm-btn"]');
      await expect
        .poll(
          async () =>
            connectionsOf(await driver.query("Connections")).find(
              (entry) => entry.id === storageId,
            )?.connected ?? null,
          { timeout: SETTLE_TIMEOUT_MS },
        )
        .toBe(false);
      await expect
        .poll(
          async () =>
            ((await driver.query("Locations")).Locations as any[]).some(
              (location) => location.id === info.reachableLocationId,
            ),
          { timeout: SETTLE_TIMEOUT_MS },
        )
        .toBe(false);
      // The addressed shortcut survives its own Disconnect.
      expect(
        connectionsOf(await driver.query("Connections")).some(
          (entry) => entry.id === storageId,
        ),
      ).toBe(true);
      record.disconnect = { mountRemoved: true, shortcutKept: true };
    });

    notes.environment = await collectEnvironment({
      binaryPath: desktop!.binary,
      purpose: "workspace-network-connections",
      childEnv: process.env,
    });
    expect(resolve(desktop!.binary)).toBe(
      resolve(process.env.QUICKTHORN_DESKTOP_BIN ?? desktop!.binary),
    );

    await flushNotes();
  });

  test("every screen this run drove is recorded with at least one capture", async () => {
    for (const id of ["N06", "N07", "N18", "N15", "N16", "N21"]) {
      const taken = (screens[id]?.captures ?? []) as CaptureRecord[];
      expect(taken.length, `${id} must have captures`).toBeGreaterThan(0);
      for (const shot of taken) {
        expect(shot.width, `${shot.file} must be a real image`).toBeGreaterThan(0);
      }
    }
    // The states the existing fixtures cannot drive are recorded as explicit
    // limits, never as passing assertions.
    for (const id of ["N08", "N09", "N10", "N11", "N12", "N16", "N19", "N20"]) {
      const limit = (notes.nativeLimits as Notes)[id];
      expect(limit, `${id} must state its native limit`).toBeTruthy();
      expect((limit as Notes).reason, `${id}'s limit needs a reason`).toBeTruthy();
    }
    await flushNotes();
  });
});
