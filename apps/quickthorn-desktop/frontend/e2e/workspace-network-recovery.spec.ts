/**
 * Native acceptance for `workspace-network-recovery` (tasks 6.2/6.3).
 *
 * Real WebKitGTK webview, real Tauri bridge, real `quickthorn-core` workspace. Each
 * state is asserted twice: once on the DOM the user sees, and once on the
 * product state behind it (`Query::Workspace` routes, `Query::RecoverySnapshot`,
 * `Query::RestoreSnapshot`, `Query::Connections`, `Query::Locations`, the
 * `Query::ListWindow` row stream). A DOM string is never accepted as proof that
 * core did something — if the pane says "Disconnected", the workspace route has
 * to be `Unavailable{cause: DeliberateDisconnect}` too.
 *
 * Remote intent is seeded by pre-writing the real stores before launch: a
 * version-2 `session.toml` with a typed SFTP route identity (the exact shape
 * `SessionStore::save` writes — see `crates/quickthorn-core/examples/session-v2.example.toml`),
 * a legacy version-1 `session.toml` with a bare `/remote/sftp/...` path, and a
 * legacy `connections.toml` (same migration path the connections spec drives).
 * Startup then does what it really does: `begin_auto_reconnect` admits the
 * flagged record on the attempt coordinator without waiting, and
 * `restore_session_with_auto_reconnect` restores the remote tab Unavailable
 * instead of substituting a local root.
 *
 * The process is restarted at the END of a test that changes the scenario
 * before it — the Playwright shim cannot reconnect, so the next test attaches
 * fresh. Three scenarios are driven, each on a fresh fixture:
 *
 * - `cold-restore` (N14 unreachable_host + startup summary): a saved SFTP
 *   record with `auto_reconnect = true` and no stored credential (empty
 *   `QUICKTHORN_FAKE_CREDENTIALS=1` keychain), plus a session tab retaining that
 *   exact endpoint. The reconnect settles as a missing-credential failure
 *   before any network I/O, the tab restores Unavailable with its destination
 *   retained, the startup count summary and the per-record reason in Saved
 *   connections surface it, and the sibling local pane stays live throughout.
 * - `legacy-unresolved` (N14 unresolved_endpoint): a v1 session whose bare
 *   `/remote/sftp/...` path has no recoverable identity — never guessed, never
 *   mapped to a local directory.
 * - `deliberate-disconnect` (N14 deliberate_disconnect): the networking
 *   fixture's mounted SMB share is opened in a pane and then disconnected
 *   through Saved connections; the tab converts to Unavailable in place and
 *   stays there until an explicit connect.
 *
 * ## What the existing fixtures cannot reach (reported, never faked)
 *
 * N13 (the live-retry banner over a still-live listing) and the Waiting job
 * band need a real SFTP provider mid-retry against a real server. The only
 * in-process SFTP server in the desktop
 * (`apps/quickthorn-desktop/src/connections_autorun.rs`) is bound to
 * `QUICKTHORN_UI_AUTORUN=connections`, whose frontend driver self-drives the product
 * loop and calls `report_connections_result` → `std::process::exit`; there is
 * no `QUICKTHORN_CONNECTIONS_PLAYWRIGHT` gate the way `networking_autorun` has one,
 * so Playwright cannot attach to it and drive the UI itself. The `networking`
 * fixture mounts SMB through `FixtureMountOpener`/`FakeOpener` only — it has
 * no SFTP provider and no held-retry seam (`QUICKTHORN_E2E_LIST_STALL_PATH` stalls a
 * local listing, not a provider retry or a copy job). These states are recorded
 * as explicit `nativeLimits` in `captures.json` with the real coverage named
 * per entry. Per AGENTS.md, a missing native surface is a separate project,
 * not a test — no new harness is built here.
 *
 * The full N01–N22 journey is covered across three native specs; see
 * `journey` in `captures.json`. Captures are diagnostic evidence for task
 * 6.3; nothing here accepts a golden.
 */
import { execFile } from "node:child_process";
import { access, mkdir, rm, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

import type { Page } from "@playwright/test";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { createSmokeFixture, type SmokeFixture } from "./helpers/fixture.ts";
import { rowNames } from "./helpers/rowNames.ts";
import {
  REPO_ROOT,
  collectEnvironment,
  pngSize,
  verifyBinaryFrontendAssets,
} from "./helpers/visualCapture.ts";

const execFileAsync = promisify(execFile);
const EVIDENCE = join(REPO_ROOT, "design/workspace-refresh/evidence/workspace-network-recovery");
const ATTACH_TIMEOUT_MS = 60_000;
const ASSERT_TIMEOUT_MS = 15_000;
const SETTLE_TIMEOUT_MS = 30_000;

/** The unreachable SFTP endpoint the cold-restore scenario retains. */
const SFTP_NICKNAME = "Recovery SFTP";
const SFTP_HOST = "recovery-sftp.example";
const SFTP_PORT = 2202;
const SFTP_USER = "e2e-user";
const SFTP_REMOTE_PATH = `/remote/sftp/${SFTP_HOST}/${SFTP_PORT}/${SFTP_USER}/docs`;

/** The legacy v1 session's bare reserved-namespace path (no typed identity). */
const LEGACY_PATH = "/remote/sftp/never-connected.example/22/ghost/docs";

/** The networking fixture's mounted+saved SMB share (deliberate-disconnect). */
const SMB_NICKNAME = "Saved Storage";

/** Local subdirectory proving the sibling pane stays live and navigable. */
const LOCAL_DIR = "local-dir";
const LOCAL_DIR_FILE = "inside-local.txt";

/** Legacy-shape SFTP record: flagged for startup reconnect, no credential. */
const COLD_CONNECTIONS_TOML =
  `[[connection]]\nnickname = "${SFTP_NICKNAME}"\nkind = "sftp"\n` +
  `host = "${SFTP_HOST}"\nport = ${SFTP_PORT}\nusername = "${SFTP_USER}"\n` +
  'remote_root = "/"\nauto_reconnect = true\n';

/** Legacy-shape SMB record matching the networking fixture's mounted share. */
const DISCONNECT_CONNECTIONS_TOML =
  `[[connection]]\nnickname = "${SMB_NICKNAME}"\nkind = "smb"\n` +
  'host = "atheneum.local"\nport = 445\nusername = ""\nshare = "storage"\nauto_reconnect = false\n';

/** Version-2 session: left tab retains the typed SFTP route, right is local. */
function coldSessionToml(localRoot: string): string {
  return (
    'version = 2\nactive_side = "left"\nquick_view_enabled = false\n\n' +
    "[left]\nactive_tab = 0\n[[left.tabs]]\n" +
    'cursor_name = "report.txt"\nselected_names = ["report.txt"]\n' +
    "[left.tabs.route]\n" +
    'kind = "file"\n' +
    `path = '${SFTP_REMOTE_PATH}'\n` +
    "[left.tabs.route.remote]\n" +
    'protocol = "sftp"\n' +
    `host = '${SFTP_HOST}'\n` +
    `port = ${SFTP_PORT}\n` +
    `username = '${SFTP_USER}'\n` +
    "root = '/'\n" +
    "relative_path = 'docs'\n\n" +
    "[right]\nactive_tab = 0\n[[right.tabs]]\n[right.tabs.route]\n" +
    `kind = "file"\npath = '${localRoot}'\n`
  );
}

/** Version-1 (legacy) session: a bare `/remote/sftp/...` path, no identity. */
function legacySessionToml(localRoot: string): string {
  return (
    "active_side = 'left'\n" +
    `[[left.tabs]]\npath = '${LEGACY_PATH}'\n` +
    `[[right.tabs]]\npath = '${localRoot}'\n`
  );
}

type Notes = Record<string, unknown>;

/** Everything this run measured. Written to `captures.json` at the end. */
const notes: Notes = {
  purpose: "workspace-network-recovery tasks 6.2/6.3 — native product loop",
  goldens: "diagnostic only — acceptance decided in comparison.md (task 6.3)",
  platform: {
    os: process.platform,
    linuxOnly: true,
    windowsRuntime: "unavailable on this machine — no Windows host or VM; not claimed",
    macosRuntime: "unavailable on this machine — no macOS host; not claimed",
  },
  /**
   * The complete N01–N22 journey is covered across the three native specs of
   * the networking slices; this evidence dir owns the recovery states and
   * links the siblings rather than re-capturing them.
   */
  journey: {
    N01_N22: "covered across three native specs, one evidence dir per slice",
    browser:
      "design/workspace-refresh/evidence/workspace-network-browser " +
      "(N01–N05, N17, N19, N22 — e2e/workspace-network-browser.spec.ts)",
    connections:
      "design/workspace-refresh/evidence/workspace-network-connections " +
      "(N06–N12, N15, N16, N18, N20, N21 — e2e/workspace-network-connections.spec.ts)",
    recovery:
      "design/workspace-refresh/evidence/workspace-network-recovery " +
      "(N13, N14 and the startup/disconnect/folder/job variants — this spec)",
  },
  /**
   * States this change's mockup map owns that the current native fixtures
   * cannot drive. Each names the reason and the suite that covers it instead.
   */
  nativeLimits: {
    N13: {
      state:
        "Connection interrupted — the provider-owned retry banner over a still-live remote " +
        "listing (stage, next-retry hint) and Stop retrying with its affected-jobs disclosure",
      reason:
        "needs a live SFTP mount whose provider is genuinely mid-retry; the only in-process " +
        "SFTP server in the desktop (`apps/quickthorn-desktop/src/connections_autorun.rs`) is bound " +
        "to `QUICKTHORN_UI_AUTORUN=connections`, which self-drives and exits with no Playwright gate, " +
        "and the networking fixture (`QUICKTHORN_UI_AUTORUN=networking`) mounts SMB through " +
        "`FixtureMountOpener`/`FakeOpener` only — it has no SFTP provider and no held-retry seam",
      coveredBy: [
        "apps/quickthorn-cli/tests/workspace_network_recovery.rs::stop_recovery_attempt_on_a_live_retry_settles_the_job_truthfully",
        "apps/quickthorn-cli/tests/workspace_network_recovery.rs::local_to_sftp_interrupted_copy_settles_byte_exact_with_one_retry_owner",
        "apps/quickthorn-cli/tests/workspace_network_recovery.rs::sftp_to_local_interrupted_copy_settles_byte_exact_with_one_retry_owner",
        "crates/quickthorn-core/tests/remote_recovery_held.rs",
        "apps/quickthorn-desktop/frontend/src/panel/recoveryPane.test.ts",
        "apps/quickthorn-desktop/frontend/src/panel/UnavailablePanel.dom.test.ts",
      ],
    },
    waitingJobBand: {
      state:
        "operation band/queue in Waiting for connection while a job is blocked on a provider " +
        "retry, and Stop retrying from the transfer-details dialog; exhausted jobs staying " +
        "Needs attention after reconnect",
      reason:
        "needs a real queued SFTP job blocked on a live provider attempt; the desktop harness " +
        "has no job-hold seam (`QUICKTHORN_E2E_LIST_STALL_PATH` stalls a local listing, not a copy " +
        "job) and no reachable SFTP fixture",
      coveredBy: [
        "apps/quickthorn-cli/tests/workspace_network_recovery.rs::stop_recovery_attempt_on_a_live_retry_settles_the_job_truthfully",
        "apps/quickthorn-cli/tests/workspace_network_recovery.rs::local_to_sftp_interrupted_copy_settles_byte_exact_with_one_retry_owner",
        "apps/quickthorn-desktop/frontend/src/queue/bandText.test.ts",
      ],
    },
    N14CachedInterruption: {
      state:
        "connection drops after a listing loaded — the stale-context line reads " +
        "'Last loaded listing kept · Not current' (has_cached_context = true)",
      reason:
        "a live remote listing must exist before the drop, and `settle_lost_provider_tab` " +
        "keys on the real provider's lost-provider signal; no Playwright-reachable SFTP " +
        "fixture exists (same seam gap as N13)",
      coveredBy: [
        "crates/quickthorn-core/tests/unavailable_recovery.rs",
        "apps/quickthorn-desktop/frontend/src/panel/recoveryPane.test.ts",
      ],
    },
    N14FolderCauses: {
      state:
        "missing-folder / access-denied / rejected-trust Unavailable causes (reachable " +
        "endpoint, folder-level failure) with their cause-specific actions",
      reason:
        "requires a reachable SFTP endpoint whose folder is then denied or removed; no " +
        "reachable SFTP server exists in this harness",
      coveredBy: [
        "apps/quickthorn-cli/tests/workspace_network_recovery.rs::denied_folder_settles_failed_and_reclassifies_to_access_denied",
        "crates/quickthorn-core/src/workspace/session_persist.rs (classify_unavailable_cause tests)",
        "apps/quickthorn-desktop/frontend/src/panel/recoveryPane.test.ts",
      ],
    },
    N14MissingCredentialsPane: {
      state: "Unavailable pane cause missing_credentials ('Sign in required')",
      reason:
        "the pane-level missing_credentials classification needs an open failure " +
        "(`CoreError::CredentialMissing`) against an already-RESOLVED provider mount " +
        "(`classify_unavailable_cause` in session_persist.rs); at cold startup no provider " +
        "is registered, so restore's truthful cause is unreachable_host and the credential " +
        "need surfaces through the startup count summary, the per-record reason and the " +
        "Sign in action — all asserted natively in this spec",
      coveredBy: [
        "crates/quickthorn-core/src/workspace/session_persist.rs (classify_unavailable_cause tests)",
        "apps/quickthorn-desktop/frontend/src/panel/recoveryPane.test.ts",
        "apps/quickthorn-desktop/frontend/src/panel/UnavailablePanel.dom.test.ts",
      ],
    },
    sftpReconnectSuccess: {
      state:
        "a late successful reconnect reopening the same Unavailable tab in place (N14 → " +
        "live listing, basenames rebound)",
      reason:
        "reopening needs a real endpoint that connects after startup; no reachable SFTP " +
        "fixture exists in this harness",
      coveredBy: [
        "apps/quickthorn-cli/tests/workspace_network_recovery.rs::explicit_reconnect_rebinds_the_same_unavailable_tab_to_present_basenames",
        "apps/quickthorn-cli/tests/workspace_network_recovery.rs::flushed_remote_intent_restores_unavailable_with_destination_only",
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

type Scenario = "cold-restore" | "legacy-unresolved" | "deliberate-disconnect";

async function newScenarioFixture(scenario: Scenario): Promise<SmokeFixture> {
  const created = await createSmokeFixture();
  await writeFile(
    created.settingsFile,
    'version = 1\n[ui]\ntheme = "light"\nfirst_run_seen = true\n',
    "utf8",
  );
  if (scenario === "cold-restore") {
    await mkdir(join(created.root, LOCAL_DIR));
    await writeFile(join(created.root, LOCAL_DIR, LOCAL_DIR_FILE), "local\n", "utf8");
    await writeFile(join(created.isolation, "connections.toml"), COLD_CONNECTIONS_TOML, "utf8");
    await writeFile(join(created.isolation, "session.toml"), coldSessionToml(created.root), "utf8");
  } else if (scenario === "legacy-unresolved") {
    await writeFile(
      join(created.isolation, "session.toml"),
      legacySessionToml(created.root),
      "utf8",
    );
  } else {
    await writeFile(
      join(created.isolation, "connections.toml"),
      DISCONNECT_CONNECTIONS_TOML,
      "utf8",
    );
  }
  fixtures.push(created);
  return created;
}

/** Start a fresh process on a fresh fixture for one named scenario. */
async function startScenario(scenario: Scenario): Promise<void> {
  const created = await newScenarioFixture(scenario);
  fixture = created;
  const environment: NodeJS.ProcessEnv = { QUICKTHORN_FAKE_CREDENTIALS: "1" };
  if (scenario === "deliberate-disconnect") {
    // The mounted SMB share only exists under the networking fixture, held
    // for Playwright the same way the browser/connections specs hold it.
    environment.QUICKTHORN_UI_AUTORUN = "networking";
    environment.QUICKTHORN_NETWORKING_PLAYWRIGHT = "1";
    environment.QUICKTHORN_NETWORKING_SCENARIO = "default";
  }
  desktop = await startDesktopWithFixture(created, ATTACH_TIMEOUT_MS, environment);
}

async function restartInto(scenario: Scenario): Promise<void> {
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
  expectedScenario: string | null,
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
    query: async (value) =>
      (await dom(
        `window.__TAURI_INTERNALS__.invoke("run_query", {query: ${JSON.stringify(value)}})`,
      )) as any,
    fixtureInfo: async () =>
      (await dom(`window.__TAURI_INTERNALS__.invoke("networking_autorun_fixture")`)) as any,
  };
  if (expectedScenario != null) {
    // The environment has to have reached the process: a scenario that
    // silently fell back to the default fixture would make every later
    // assertion vacuous.
    const info = await driver.fixtureInfo();
    expect(info.scenario, "the running process must have prepared the asked-for scenario").toBe(
      expectedScenario,
    );
  }
  return driver;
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

/** The active tab of one pane from `Query::Workspace`. */
function activeTab(workspace: any, side: "left" | "right"): any {
  const pane = workspace[side];
  return pane.tabs.find((t: any) => t.tab === pane.active_tab);
}

/** The active tab's route object, read from core — works for Unavailable too. */
async function routeOf(driver: Driver, side: "left" | "right"): Promise<any> {
  const ws = (await driver.query("Workspace")).Workspace;
  return activeTab(ws, side)?.route ?? null;
}

/** Rows of the pane's active tab, read from core rather than from the DOM. */
async function listingNames(driver: Driver, side: "left" | "right"): Promise<string[]> {
  const ws = (await driver.query("Workspace")).Workspace;
  const tab = activeTab(ws, side);
  const window = await driver.query({ ListWindow: { tab: tab.tab, offset: 0, len: 64 } });
  return window.Window.rows.map((row: any) => row.name);
}

/** The settled startup restore report; polls until no attempt is in flight. */
async function settledRestoreSnapshot(driver: Driver): Promise<any> {
  let snapshot: any;
  await expect
    .poll(
      async () => {
        snapshot = (await driver.query("RestoreSnapshot")).RestoreSnapshot;
        return snapshot.pending;
      },
      { timeout: SETTLE_TIMEOUT_MS },
    )
    .toBe(0);
  return snapshot;
}

/** The recovery window; `tabs` covers every Unavailable tab and live retry. */
async function recoveryWindow(driver: Driver): Promise<any> {
  const result = await driver.query({ RecoverySnapshot: { window: { offset: 0, len: 128 } } });
  const snapshot = result.RecoverySnapshot;
  expect(snapshot.status, "a fresh read without a generation pages, never re-anchors").toBe(
    "window",
  );
  return snapshot;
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
  await startScenario("cold-restore");
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
  for (const created of fixtures) {
    await rm(created.isolation, { recursive: true, force: true }).catch(() => undefined);
  }
});

test.describe("network recovery — native product loop", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("N14 startup: an unreachable saved SFTP intent restores Unavailable with destination retained, the count summary and per-record reason surface, and the local pane stays live", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    if (!desktop || !fixture) throw new Error("the cold-restore scenario did not start");
    const driver = await attach(tauriPage, null);
    const record = screen("cold-restore");

    const assets = await verifyBinaryFrontendAssets(desktop.binary);
    expect(
      assets.assets.every((asset) => asset.embeddedInBinary),
      "the instrumented binary must embed the frontend dist under test",
    ).toBe(true);
    notes.frontend = assets;
    notes.binary = { path: desktop.binary };

    await test.step("the remote tab restores N14 Unavailable — never a local substitution", async () => {
      await driver.exists('[data-testid="pane-left-unavailable"]');
      expect(await driver.attr('[data-testid="pane-left-unavailable"]', "data-unavailable-cause"))
        .toBe("unreachable_host");
      const paneText = await driver.text('[data-testid="pane-left-unavailable"]');
      expect(paneText).toContain(`Cannot reach ${SFTP_HOST}`);
      // No listing is manufactured for the unavailable route, on either surface.
      expect(await driver.count('[data-testid="pane-left-rows"]')).toBe(0);
      // The retained breadcrumb trail: provider chip (matched to the saved
      // record's nickname) plus the relative segment, rebuilt from the route.
      await expect
        .poll(() => driver.text('[data-testid="pane-left-provider"]'), {
          timeout: ASSERT_TIMEOUT_MS,
        })
        .toBe(`${SFTP_NICKNAME} · SFTP`);
      expect(await driver.text('[data-testid="pane-left-breadcrumb-1"]')).toBe("docs");
      // Cause-specific actions: Retry / Connection details / Go to Home; no
      // Stop retrying without a live provider attempt.
      expect(await driver.text('[data-testid="pane-left-unavailable-retry"]')).toBe("Retry");
      await driver.exists('[data-testid="pane-left-unavailable-details"]');
      await driver.exists('[data-testid="pane-left-unavailable-home"]');
      expect(await driver.count('[data-testid="pane-left-stop-retry"]')).toBe(0);
      // Truthful stale context and capacity: a cold restart has no cache.
      expect(await driver.attr('[data-testid="pane-left-stale-context"]', "data-cached-context"))
        .toBe("false");
      expect(await driver.text('[data-testid="pane-left-stale-context"]')).toBe(
        "No listing was cached before this tab became unavailable.",
      );
      expect(await driver.attr('[data-testid="pane-left-capacity"]', "data-capacity-state"))
        .toBe("unavailable");
      expect(await driver.text('[data-testid="pane-left-capacity"]')).toContain(
        "Capacity unavailable",
      );

      // Product state behind the DOM: the route retains destination and
      // endpoint identity, and the recovery snapshot reports the tab.
      const route = await routeOf(driver, "left");
      expect(route).toMatchObject({
        kind: "unavailable",
        path: SFTP_REMOTE_PATH,
        cause: "unreachable_host",
        has_cached_context: false,
        remote: {
          protocol: "sftp",
          host: SFTP_HOST,
          port: SFTP_PORT,
          username: SFTP_USER,
          root: "/",
          relative_path: "docs",
        },
      });
      const recovery = await recoveryWindow(driver);
      const row = recovery.tabs.find((entry: any) => entry.pane === "left");
      expect(row, "the Unavailable tab must be a recovery row").toMatchObject({
        pane: "left",
        path: SFTP_REMOTE_PATH,
        cause: "unreachable_host",
        has_cached_context: false,
      });
      expect(row.retry ?? null, "no provider retry is running").toBeNull();
      record.unavailablePane = {
        cause: "unreachable_host",
        destinationRetained: route.path,
        identity: route.remote,
        fabricatedRows: false,
        cachedContext: false,
        capacity: "unavailable",
      };
    });

    await test.step("the local sibling pane lists and navigates while the remote is held", async () => {
      await expect
        .poll(() => rowNames(driver.page, '[data-testid="pane-right-rows"] .row'), {
          timeout: SETTLE_TIMEOUT_MS,
        })
        .toEqual(expect.arrayContaining([...fixture!.entryNames, LOCAL_DIR]));
      expect(await listingNames(driver, "right")).toEqual(
        expect.arrayContaining([...fixture!.entryNames, LOCAL_DIR]),
      );
      // A real local navigation completes with the remote tab still Unavailable.
      await driver.dom(
        `document.querySelector('[data-testid="pane-right-rows"] .row[aria-label="${LOCAL_DIR}"]')` +
          `.dispatchEvent(new MouseEvent('dblclick', {bubbles:true}))`,
      );
      await expect
        .poll(() => listingNames(driver, "right"), { timeout: SETTLE_TIMEOUT_MS })
        .toContain(LOCAL_DIR_FILE);
      await driver.exists('[data-testid="pane-left-unavailable"]');
      expect((await routeOf(driver, "left")).kind).toBe("unavailable");
      record.localResponsiveness = {
        siblingListed: true,
        navigatedInto: LOCAL_DIR,
        remoteRemainedUnavailable: true,
      };
    });

    await test.step("the startup report settles: one credential-less reconnect failure, one retained remote tab", async () => {
      const snapshot = await settledRestoreSnapshot(driver);
      expect(snapshot.connected).toEqual([]);
      expect(snapshot.reconnect_failures).toHaveLength(1);
      expect(snapshot.reconnect_failures[0].nickname).toBe(SFTP_NICKNAME);
      // SSH keys and the agent are tried before a stored password, so the
      // host that does not exist is what stops this attempt.
      expect(snapshot.reconnect_failures[0].reason).toContain("SFTP TCP/SSH connect failed");
      expect(snapshot.tab_failures).toHaveLength(1);
      expect(snapshot.tab_failures[0]).toMatchObject({
        pane: "left",
        tab_index: 0,
        saved_path: SFTP_REMOTE_PATH,
      });
      expect(snapshot.tab_failures[0].reason).toContain(
        "no registered remote provider covers the saved SFTP path",
      );
      // The settled failure is classified against the saved record as needing
      // credentials — an invitation, not a fault (`credential_present: false`).
      const connections = (await driver.query("Connections")).Connections as any[];
      const saved = connections.find((entry) => entry.nickname === SFTP_NICKNAME);
      expect(saved).toMatchObject({
        kind: "sftp",
        host: SFTP_HOST,
        connected: false,
        credential_present: false,
        auto_reconnect: true,
      });
      record.restoreSnapshot = {
        connected: snapshot.connected,
        reconnectFailure: snapshot.reconnect_failures[0],
        tabFailure: snapshot.tab_failures[0],
        pending: snapshot.pending,
      };
    });

    await test.step("one dismissible startup count summary appears in the statusbar", async () => {
      // The notice has two writers (the shell's own startup diagnostic and the
      // polled count summary) and whichever lands last wins; both are truthful
      // startup text, so the assertion is on what any honest rendering must
      // contain and the verbatim text is recorded.
      await driver.exists(".statusbar__reconnect-notice");
      await expect
        .poll(() => driver.text(".statusbar__reconnect-notice"), { timeout: SETTLE_TIMEOUT_MS })
        .toMatch(/restor/i);
      const text = await driver.text(".statusbar__reconnect-notice");
      record.startupNotice = { text };
    });

    await test.step("per-record reason and Sign in live in Saved connections", async () => {
      await driver.click(".statusbar__reconnect-notice .statusbar__reconnect-actions button");
      await expect
        .poll(
          () => driver.dom(`document.querySelector('[data-testid="connections-overlay"]')?.open === true`),
          { timeout: ASSERT_TIMEOUT_MS },
        )
        .toBe(true);
      await driver.exists(`[data-testid="connections-row-${SFTP_NICKNAME}"]`);
      await driver.click(`[data-testid="connections-row-${SFTP_NICKNAME}"]`);
      await expect
        .poll(() => driver.text(`[data-testid="connections-restore-failure-${SFTP_NICKNAME}"]`), {
          timeout: ASSERT_TIMEOUT_MS,
        })
        .toContain("SFTP TCP/SSH connect failed");
      expect(await driver.text(`[data-testid="connections-connect-${SFTP_NICKNAME}"]`)).toBe(
        "Sign in",
      );
      record.perRecordReason = {
        surfaced: true,
        connectLabel: "Sign in",
      };
    });

    // Captures before any state-changing step: N14 with the startup summary,
    // and the manager carrying the per-record reason.
    await closeManager(driver);
    await captureScreen(driver, "N14", async () => {
      await closeManager(driver);
      await driver.exists('[data-testid="pane-left-unavailable"]');
      await driver.exists(".statusbar__reconnect-notice");
    });

    await captureScreen(
      driver,
      "startup-reasons",
      async () => {
        await openManager(driver);
        await driver.exists(`[data-testid="connections-restore-failure-${SFTP_NICKNAME}"]`);
      },
      () => closeManager(driver),
    );

    // Neutral Dark and System, as the semantic-theme matrix asks, at 1280.
    const reachedVariants = await resizeTo(driver.page, 1280, 800);
    screen("N14").darkSystemViewportReached = reachedVariants;
    const deviceTheme = (await driver.page.evaluate(
      `matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light"`,
    )) as string;
    for (const [label, theme, expected] of [
      ["dark", "dark", "dark"],
      ["system", "system", deviceTheme],
    ] as [string, string, string][]) {
      await closeManager(driver);
      await setTheme(driver.page, theme, expected);
      await driver.exists('[data-testid="pane-left-unavailable"]');
      (screen("N14").captures as CaptureRecord[]).push(
        await capture(driver, `N14-${label}-1280.png`),
      );
    }
    await setTheme(driver.page, "light", "light");

    await test.step("dismissing the summary is session-only and erases no per-record reason", async () => {
      await driver.exists(".statusbar__reconnect-notice");
      // Dismiss is the notice's second action (Saved connections / Dismiss).
      await driver.click(".statusbar__reconnect-notice .statusbar__reconnect-actions button:nth-child(2)");
      await driver.gone(".statusbar__reconnect-notice");
      await openManager(driver);
      await driver.exists(`[data-testid="connections-restore-failure-${SFTP_NICKNAME}"]`);
      await closeManager(driver);
      record.dismissal = { noticeHidden: true, perRecordReasonRetained: true };
    });

    await test.step("Retry runs the real reconnect and reports why in place", async () => {
      await driver.click('[data-testid="pane-left-unavailable-retry"]');
      await expect
        .poll(() => driver.text('[data-testid="pane-left-unavailable-error"]'), {
          timeout: SETTLE_TIMEOUT_MS,
        })
        .toContain("SFTP TCP/SSH connect failed");
      // The honest failure changes nothing: the pane keeps its destination.
      expect((await routeOf(driver, "left"))).toMatchObject({
        kind: "unavailable",
        path: SFTP_REMOTE_PATH,
        cause: "unreachable_host",
      });
      record.retryAction = {
        surfacedReason: true,
        paneUnchanged: true,
      };
    });

    await test.step("Go to Home deliberately navigates to a local root and clears the recovery row", async () => {
      await driver.click('[data-testid="pane-left-unavailable-home"]');
      await driver.gone('[data-testid="pane-left-unavailable"]');
      await driver.exists('[data-testid="pane-left-rows"]');
      await expect
        .poll(async () => (await routeOf(driver, "left"))?.kind ?? null, {
          timeout: SETTLE_TIMEOUT_MS,
        })
        .toBe("file");
      const route = await routeOf(driver, "left");
      expect(
        route.path.startsWith("/remote/"),
        "Go to Home must land on a local root, never a remote namespace path",
      ).toBe(false);
      const recovery = await recoveryWindow(driver);
      expect(
        recovery.tabs.some((entry: any) => entry.pane === "left"),
        "a tab navigated Home leaves the recovery set",
      ).toBe(false);
      record.goToHome = { landedPath: route.path, recoveryRowCleared: true };
    });

    notes.environment = await collectEnvironment({
      binaryPath: desktop.binary,
      purpose: "workspace-network-recovery",
      childEnv: process.env,
    });
    expect(resolve(desktop.binary)).toBe(resolve(process.env.QUICKTHORN_DESKTOP_BIN ?? desktop.binary));

    await flushNotes();
    await restartInto("legacy-unresolved");
  });

  test("N14 startup: a legacy remote path with no recoverable identity stays unresolved and is never guessed or mapped to local data", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    if (!desktop || !fixture) throw new Error("the legacy-unresolved scenario did not start");
    const driver = await attach(tauriPage, null);
    const record = screen("legacy-unresolved");

    await test.step("the bare legacy path restores Unavailable with unresolved_endpoint", async () => {
      await driver.exists('[data-testid="pane-left-unavailable"]');
      expect(await driver.attr('[data-testid="pane-left-unavailable"]', "data-unavailable-cause"))
        .toBe("unresolved_endpoint");
      const paneText = await driver.text('[data-testid="pane-left-unavailable"]');
      expect(paneText).toContain("Location unavailable");
      expect(paneText).toContain("could not match it to a known endpoint");
      // No identity, no chip, no segmentation to invent: the raw retained
      // path renders as static text.
      expect(await driver.count('[data-testid="pane-left-provider"]')).toBe(0);
      expect(await driver.text('[data-testid="pane-left-breadcrumbs"]')).toContain(LEGACY_PATH);
      // Actions follow the cause: Connection details and Go to Home, never a
      // blind transport Retry.
      await driver.exists('[data-testid="pane-left-unavailable-details"]');
      await driver.exists('[data-testid="pane-left-unavailable-home"]');
      expect(await driver.count('[data-testid="pane-left-unavailable-retry"]')).toBe(0);
      // The no-local-fall-through proof, on both surfaces: no rows render and
      // core's route is the retained remote path, not a local directory.
      expect(await driver.count('[data-testid="pane-left-rows"]')).toBe(0);
      const route = await routeOf(driver, "left");
      expect(route.kind).toBe("unavailable");
      expect(route.path).toBe(LEGACY_PATH);
      expect(route.remote ?? null, "core never guesses an endpoint identity").toBeNull();
      expect(route.cause).toBe("unresolved_endpoint");
      const recovery = await recoveryWindow(driver);
      expect(
        recovery.tabs.some(
          (entry: any) => entry.pane === "left" && entry.cause === "unresolved_endpoint",
        ),
      ).toBe(true);
      record.unresolved = {
        cause: "unresolved_endpoint",
        pathRetained: route.path,
        guessedIdentity: false,
        localFallThrough: false,
      };
    });

    await test.step("the startup summary counts the failed restore and the sibling pane is live", async () => {
      const snapshot = await settledRestoreSnapshot(driver);
      expect(snapshot.reconnect_failures).toEqual([]);
      expect(snapshot.tab_failures).toHaveLength(1);
      expect(snapshot.tab_failures[0]).toMatchObject({ pane: "left", saved_path: LEGACY_PATH });
      await driver.exists(".statusbar__reconnect-notice");
      await expect
        .poll(() => driver.text(".statusbar__reconnect-notice"), { timeout: SETTLE_TIMEOUT_MS })
        .toMatch(/restor/i);
      record.startupNotice = { text: await driver.text(".statusbar__reconnect-notice") };
      await expect
        .poll(() => rowNames(driver.page, '[data-testid="pane-right-rows"] .row'), {
          timeout: SETTLE_TIMEOUT_MS,
        })
      .toEqual(expect.arrayContaining(fixture!.entryNames));
    });

    await test.step("Connection details opens Saved connections — with no record to point at", async () => {
      await driver.click('[data-testid="pane-left-unavailable-details"]');
      await expect
        .poll(
          () => driver.dom(`document.querySelector('[data-testid="connections-overlay"]')?.open === true`),
          { timeout: ASSERT_TIMEOUT_MS },
        )
        .toBe(true);
      // Nothing was saved for this endpoint; the honest surface is the empty
      // manager, not a guessed record.
      await driver.exists('[data-testid="connections-empty"]');
      await closeManager(driver);
      record.detailsAction = { openedManager: true, records: 0 };
    });

    await captureScreen(driver, "N14-unresolved", async () => {
      await closeManager(driver);
      await driver.exists('[data-testid="pane-left-unavailable"]');
    });

    await flushNotes();
    await restartInto("deliberate-disconnect");
  });

  test("N14 deliberate disconnect: an open remote tab converts to Unavailable in place and stays until an explicit connect", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    if (!desktop || !fixture) throw new Error("the deliberate-disconnect scenario did not start");
    const driver = await attach(tauriPage, "default");
    const info = await driver.fixtureInfo();
    const record = screen("deliberate-disconnect");

    await test.step("the fixture share opens live in the left pane", async () => {
      await driver.page.keyboard.press("Alt+F1");
      await driver.exists('[data-testid="locations-overlay"][data-pane="left"]');
      await driver.exists('[data-testid="locations-overlay"] .locations-menu__list');
      const rowKey = (await driver.dom(
        `([...document.querySelectorAll('[data-testid="locations-overlay"] [data-row-key]')]` +
          ` .find((row) => row.textContent.includes(${JSON.stringify(SMB_NICKNAME)}))` +
          ` ?.getAttribute('data-row-key')) ?? null`,
      )) as string | null;
      expect(rowKey, "the mounted+saved share must be one switcher row").toBeTruthy();
      await driver.click(`[data-testid="locations-overlay"] [data-row-key="${rowKey}"] [data-location-focus]`);
      await driver.gone('[data-testid="locations-overlay"]');
      await expect
        .poll(async () => activeTab((await driver.query("Workspace")).Workspace, "left")?.path ?? null, {
          timeout: SETTLE_TIMEOUT_MS,
        })
        .toBe(info.reachableRoot);
      expect(await listingNames(driver, "left")).toContain("storage-marker.txt");
      await expect
        .poll(() => rowNames(driver.page, '[data-testid="pane-left-rows"] .row'), {
          timeout: SETTLE_TIMEOUT_MS,
        })
        .toContain("storage-marker.txt");
      record.liveListing = { root: info.reachableRoot, marker: "storage-marker.txt" };
    });

    await test.step("Disconnect through Saved connections converts the open tab to N14 in place", async () => {
      await resizeTo(driver.page, 1280, 800);
      await openManager(driver);
      // The list is drawn first and learns about the open share a moment later.
      await expect
        .poll(() => driver.attr(`[data-testid="connections-row-${SMB_NICKNAME}"]`, "data-connected"), {
          message: "the fixture's mounted share must read connected before a Disconnect is offered",
          timeout: SETTLE_TIMEOUT_MS,
        })
        .toBe("true");
      await driver.click(`[data-testid="connections-row-${SMB_NICKNAME}"]`);
      const disconnectBtn = `[data-testid="connections-disconnect-${SMB_NICKNAME}"]`;
      await expect
        .poll(
          () =>
            driver.dom(
              `(() => { const el = document.querySelector(${JSON.stringify(disconnectBtn)});` +
                ` return el instanceof HTMLButtonElement && !el.disabled; })()`,
            ),
          { timeout: SETTLE_TIMEOUT_MS },
        )
        .toBe(true);
      // Playwright's real pointer click: `HTMLElement.click()` inside this
      // modal dialog does not arm `pendingDisconnect` on WebKitGTK.
      await driver.page.getByTestId(`connections-disconnect-${SMB_NICKNAME}`).click();
      await driver.exists('[data-testid="connections-disconnect-confirm"]');
      await driver.page.getByTestId("connections-disconnect-confirm-btn").click();

      await expect
        .poll(async () => (await routeOf(driver, "left"))?.kind ?? null, {
          timeout: SETTLE_TIMEOUT_MS,
        })
        .toBe("unavailable");
      await expect
        .poll(() => driver.count('[data-testid="pane-left-unavailable"]'), {
          timeout: SETTLE_TIMEOUT_MS,
        })
        .toBeGreaterThan(0);
      expect(await driver.attr('[data-testid="pane-left-unavailable"]', "data-unavailable-cause"))
        .toBe("deliberate_disconnect");
      const paneText = await driver.text('[data-testid="pane-left-unavailable"]');
      expect(paneText).toContain("Disconnected");
      expect(paneText).toContain("You disconnected this location");
      // The cause-specific primary action is Connect; a retry timer is not.
      expect(await driver.text('[data-testid="pane-left-unavailable-retry"]')).toBe("Connect");
      await driver.exists('[data-testid="pane-left-unavailable-details"]');
      await driver.exists('[data-testid="pane-left-unavailable-home"]');
      expect(await driver.count('[data-testid="pane-left-rows"]')).toBe(0);

      // Product state: route, recovery row, retained record, detached mount.
      const route = await routeOf(driver, "left");
      expect(route.kind).toBe("unavailable");
      expect(route.cause).toBe("deliberate_disconnect");
      expect(route.remote?.protocol).toBe("smb");
      expect(route.remote?.share).toBe("storage");
      const recovery = await recoveryWindow(driver);
      expect(
        recovery.tabs.some(
          (entry: any) => entry.pane === "left" && entry.cause === "deliberate_disconnect",
        ),
      ).toBe(true);
      const connections = (await driver.query("Connections")).Connections as any[];
      const saved = connections.find((entry) => entry.nickname === SMB_NICKNAME);
      expect(saved, "the addressed shortcut survives its own Disconnect").toBeTruthy();
      expect(saved.connected).toBe(false);
      const locations = (await driver.query("Locations")).Locations as any[];
      expect(
        locations.some((location) => location.id === info.reachableLocationId),
        "the mount itself is gone",
      ).toBe(false);
      record.disconnect = {
        cause: "deliberate_disconnect",
        identity: route.remote,
        shortcutKept: true,
        mountRemoved: true,
      };
    });

    await test.step("the sibling pane stays live and the tab does not reconnect on its own", async () => {
      await closeManager(driver);
      await expect
        .poll(() => rowNames(driver.page, '[data-testid="pane-right-rows"] .row'), {
          timeout: SETTLE_TIMEOUT_MS,
        })
        .toEqual(expect.arrayContaining(fixture!.entryNames));
      // Deliberate disconnect suppresses remount until an explicit connect:
      // after the other assertions have run, the route is still Unavailable.
      expect((await routeOf(driver, "left")).kind).toBe("unavailable");
      expect((await routeOf(driver, "left")).cause).toBe("deliberate_disconnect");
      record.staysUnavailable = true;
    });

    await captureScreen(driver, "N14-disconnect", async () => {
      await closeManager(driver);
      await driver.exists('[data-testid="pane-left-unavailable"]');
    });

    await flushNotes();
  });

  test("every screen this run drove is recorded with at least one capture", async () => {
    for (const id of ["N14", "startup-reasons", "N14-unresolved", "N14-disconnect"]) {
      const taken = (screens[id]?.captures ?? []) as CaptureRecord[];
      expect(taken.length, `${id} must have captures`).toBeGreaterThan(0);
      for (const shot of taken) {
        expect(shot.width, `${shot.file} must be a real image`).toBeGreaterThan(0);
        expect(
          await fileExists(join(EVIDENCE, shot.file)),
          `${shot.file} must exist under the evidence dir`,
        ).toBe(true);
      }
    }
    // The states the existing fixtures cannot drive are recorded as explicit
    // limits, never as passing assertions.
    for (const id of [
      "N13",
      "waitingJobBand",
      "N14CachedInterruption",
      "N14FolderCauses",
      "N14MissingCredentialsPane",
      "sftpReconnectSuccess",
    ]) {
      const limit = (notes.nativeLimits as Notes)[id];
      expect(limit, `${id} must state its native limit`).toBeTruthy();
      expect((limit as Notes).reason, `${id}'s limit needs a reason`).toBeTruthy();
      expect((limit as Notes).coveredBy, `${id}'s limit needs its real coverage`).toBeTruthy();
    }
    await flushNotes();
  });
});
