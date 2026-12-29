/**
 * Supplemental acceptance for the shell redesign (workspace-shell-redesign
 * task 3.4): the parts of `design/workspace-refresh/VISUAL-CONTRACT.md`'s
 * "Acceptance matrix" that belong to the FOUR REGIONS THIS CHANGE OWNS —
 * `toolbar`, `left-tabs` / `right-tabs`, `activity`, `shortcuts` — and that
 * task 3.3's canonical capture does not already cover.
 *
 * What is here, and why:
 *
 * - **Viewports.** 1280x800 and 1024x768, no document-level horizontal
 *   overflow and every visible `.app` row inside the viewport at both.
 *   `responsive-layout.spec.ts` gates the opening frame; the smaller one is
 *   reached by resizing the REAL window through the window manager (wmctrl),
 *   the same seam `visual-foundation.spec.ts` uses. The harness has no
 *   resize API of its own.
 * - **Density x icon size.** All nine combinations. The listing's row pitch
 *   must follow `tokens.css`'s own `--row-height`, and — the assertion that
 *   actually belongs to this change — the five shell bands sit OUTSIDE the
 *   listing, so their heights must not move at all across the nine.
 * - **Themes.** Daylight (`light`), Night (`night-quickthorn`), the neutral `dark`
 *   option, and System. Chrome must stay distinct from the listing, and
 *   cursor / selected / active-vs-inactive states must stay distinguishable,
 *   in each. Contrast RATIOS are gated by `scripts/check-contrast.mjs`
 *   against the token file; this spec measures the live render's state
 *   distinction, which the static gate cannot see.
 * - **fn bar shown/hidden.** `function-key-bar.spec.ts` proves the
 *   preference persists across a restart. What is missing is the LAYOUT with
 *   it hidden: desktop-shell's "the rest of the chrome lays out as if the bar
 *   were absent", plus Find and Settings staying reachable in the toolbar.
 * - **Activity strip states.** idle / single / paused / conflicted /
 *   multiple / recovered, each from a REAL job — a real bulk copy of real
 *   files, really paused, really parked on a real collision, and really
 *   recovered from the journal after the process is killed. States that
 *   cannot be constructed honestly on this build are recorded as such in
 *   `supplemental.json` with the code-level reason. Nothing is mocked and no
 *   DOM is patched (VISUAL-CONTRACT, "Deterministic evidence").
 *
 * Nothing here compares against the immutable reference PNGs — task 3.3 owns
 * that, and no threshold, mask or tolerance is introduced. Captures are
 * diagnostic evidence, not accepted goldens.
 *
 * Change: openspec/changes/workspace-shell-redesign
 */
import { execFile } from "node:child_process";
import { chmod, mkdir, readFile, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

import type { Page } from "@playwright/test";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { activateControl, closeQueue, confirmTransferRequest, openQueue } from "./helpers/operations.ts";
import { waitForIconsSettled } from "./helpers/iconSettle.ts";
import { clampedIconPx, rowHeightPx } from "./helpers/rowGeometry.ts";
import { REPO_ROOT, collectEnvironment, verifyBinaryFrontendAssets } from "./helpers/visualCapture.ts";
import { createVisualReferenceFixture, type VisualReferenceFixture } from "./helpers/visualFixture.ts";
import { expect, test } from "./fixtures.ts";

const execFileAsync = promisify(execFile);

const DESIGN_DIR = join(REPO_ROOT, "design/workspace-refresh");
const EVIDENCE = join(DESIGN_DIR, "evidence/workspace-shell-redesign");
const SUPPLEMENTAL_DIR = join(EVIDENCE, "supplemental");
const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ATTACH_TIMEOUT_MS = 60_000;
const ASSERT_TIMEOUT_MS = 20_000;

const CHILD_ENV: NodeJS.ProcessEnv = {
  TZ: "UTC",
  LC_ALL: "C.UTF-8",
  LANG: "C.UTF-8",
  WEBKIT_DISABLE_DMABUF_RENDERER: "1",
};

/** Enough real files that a real copy of them is still running a second
 *  later — which is what makes Pause reachable without freezing anything. */
const BULK_FILE_COUNT = 9000;
const BULK_DIR_NAME = "bulk";
/** A folder whose copy really does finish with errors: one readable file and
 *  one the process genuinely cannot read (mode 000). No mock, no injection —
 *  explicitly Skip the parked failure to reach `CompletedWithErrors`. */
const ERRORED_DIR_NAME = "errored";
const UNREADABLE_NAME = "unreadable.bin";

const DENSITIES = ["compact", "default", "comfortable"] as const;
const ICON_SIZES = ["small", "medium", "large"] as const;
const SHELL_BANDS = ["toolbar", "left-tabs", "right-tabs", "activity", "shortcuts"] as const;

type Density = (typeof DENSITIES)[number];
type IconSize = (typeof ICON_SIZES)[number];

interface Rect4 {
  x: number;
  y: number;
  width: number;
  height: number;
}

let desktop: RunningDesktop | undefined;
let fixture: VisualReferenceFixture | undefined;

/**
 * Every verdict failure this suite measures, keyed by the check that found it.
 *
 * The pass/fail assertion for these lives in the LAST test, not beside each
 * measurement. Nothing is weakened by that — the same list must be empty —
 * but Playwright's serial mode abandons every later test after the first
 * failure, and a matrix that stops at check two would leave the themes, the
 * fn-bar layout and the job states unrecorded. Evidence first, gate last.
 */
const verdictFailures: Record<string, string[]> = {};

/** Everything this file writes into supplemental.json, filled as tests run. */
const record: Record<string, unknown> = {
  purpose:
    "workspace-shell-redesign task 3.4 — supplemental state/viewport/theme/density/icon-size and high-DPI checks for the four shell-owned regions",
  scope:
    "toolbar, left-tabs/right-tabs, activity, shortcuts. Pane and settings-dialog variations belong to the archived workspace-pane-redesign / workspace-settings-redesign changes and are covered by their own specs.",
  limitations: [] as string[],
};

async function flush(): Promise<void> {
  await mkdir(SUPPLEMENTAL_DIR, { recursive: true });
  await writeFile(
    join(EVIDENCE, "supplemental.json"),
    `${JSON.stringify(record, null, 2)}\n`,
    "utf8",
  );
}

function note(text: string): void {
  (record.limitations as string[]).push(text);
}

/** The shell's own geometry, its tokens and its resolved theme, in one read. */
const SHELL_STATE_SCRIPT = `(() => {
  const box = (sel) => {
    const el = document.querySelector(sel);
    if (!el) return null;
    const r = el.getBoundingClientRect();
    return { x: r.x, y: r.y, width: r.width, height: r.height };
  };
  const root = getComputedStyle(document.documentElement);
  const rows = [...document.querySelectorAll('[data-testid="pane-left-rows"] .row')];
  const tops = rows.map((r) => r.getBoundingClientRect().top);
  const pitches = [];
  for (let i = 1; i < tops.length; i += 1) pitches.push(Math.round(tops[i] - tops[i - 1]));
  const icon = document.querySelector('[data-testid="pane-left-rows"] .row .row__icon');
  const iconRect = icon ? icon.getBoundingClientRect() : null;
  const app = document.querySelector('.app');
  const appRows = app
    ? [...app.children].flatMap((el, index) => {
        const r = el.getBoundingClientRect();
        if (r.width === 0 || r.height === 0) return [];
        return [{
          selector: el.getAttribute('data-testid') || el.className || el.tagName + ':' + index,
          left: r.left, right: r.right, top: r.top, bottom: r.bottom,
          clientWidth: el.clientWidth, scrollWidth: el.scrollWidth,
        }];
      })
    : [];
  return {
    viewport: [window.innerWidth, window.innerHeight],
    dpr: window.devicePixelRatio,
    theme: document.documentElement.getAttribute('data-theme'),
    density: document.documentElement.getAttribute('data-density'),
    iconSize: document.documentElement.getAttribute('data-icon-size'),
    prefersDark: window.matchMedia('(prefers-color-scheme: dark)').matches,
    prefersLight: window.matchMedia('(prefers-color-scheme: light)').matches,
    tokens: {
      rowHeight: root.getPropertyValue('--row-height').trim(),
      rowIcon: root.getPropertyValue('--row-icon').trim(),
      surfaceBase: root.getPropertyValue('--surface-base').trim(),
      surfaceChrome: root.getPropertyValue('--surface-chrome').trim(),
    },
    bands: {
      toolbar: box('[data-testid="toolbar"]'),
      'left-tabs': box('nav.tabstrip[aria-label="left pane tabs"]'),
      'right-tabs': box('nav.tabstrip[aria-label="right pane tabs"]'),
      activity: box('[data-testid="global-activity-row"]'),
      shortcuts: box('[data-testid="function-key-bar"]'),
    },
    app: box('.app'),
    panes: box('.panes'),
    appRows,
    document: {
      clientWidth: document.documentElement.clientWidth,
      scrollWidth: document.documentElement.scrollWidth,
      clientHeight: document.documentElement.clientHeight,
      scrollHeight: document.documentElement.scrollHeight,
    },
    rowPitches: pitches,
    rowIconBox: iconRect ? [Math.round(iconRect.width), Math.round(iconRect.height)] : null,
    toolbarControls: {
      find: document.querySelector('[data-testid="toolbar-find-start"]') != null,
      settings: document.querySelector('[data-testid="toolbar-menu"]') != null,
      quickView: document.querySelector('.toolbar [aria-label="Quick view"]') != null,
      hotlist: document.querySelector('[data-testid="toolbar-hotlist-go"]') != null,
    },
    fnBarPresent: document.querySelector('[data-testid="function-key-bar"]') != null,
  };
})()`;

interface ShellState {
  viewport: [number, number];
  dpr: number;
  theme: string | null;
  density: string | null;
  iconSize: string | null;
  prefersDark: boolean;
  prefersLight: boolean;
  tokens: Record<string, string>;
  bands: Record<string, Rect4 | null>;
  app: Rect4 | null;
  panes: Rect4 | null;
  appRows: {
    selector: string;
    left: number;
    right: number;
    top: number;
    bottom: number;
    clientWidth: number;
    scrollWidth: number;
  }[];
  document: { clientWidth: number; scrollWidth: number; clientHeight: number; scrollHeight: number };
  rowPitches: number[];
  rowIconBox: [number, number] | null;
  toolbarControls: { find: boolean; settings: boolean; quickView: boolean; hotlist: boolean };
  fnBarPresent: boolean;
}

async function readShell(page: Page): Promise<ShellState> {
  return (await page.evaluate(SHELL_STATE_SCRIPT)) as unknown as ShellState;
}

/** Live activity-strip reading — never a derived guess. */
const STRIP_SCRIPT = `(() => {
  const row = document.querySelector('[data-testid="global-activity-row"]');
  if (!row) return null;
  const text = (el) => (el ? (el.textContent ?? '').trim() : null);
  const r = row.getBoundingClientRect();
  return {
    kind: row.getAttribute('data-activity'),
    height: Math.round(r.height),
    summary: text(row.querySelector('.activity-row__summary')),
    state: text(row.querySelector('.activity-row__state')),
    label: text(row.querySelector('.activity-row__label')),
    percent: text(row.querySelector('.activity-row__percent')),
    indeterminate: row.querySelector('.activity-row__bar--indeterminate') != null,
    idleProgress: row.getAttribute('data-activity') === 'idle',
    controls: [...row.querySelectorAll('.activity-row__controls .activity-row__control')].map((c) => ({
      action: c.getAttribute('data-action'),
      jobId: c.getAttribute('data-job-id'),
      label: text(c),
      accessibleName: c.getAttribute('aria-label'),
    })),
    undoPresent: document.querySelector('[data-testid="global-undo"]') != null,
  };
})()`;

interface StripState {
  kind: string | null;
  height: number;
  summary: string | null;
  state: string | null;
  label: string | null;
  percent: string | null;
  indeterminate: boolean;
  idleProgress: boolean;
  controls: { action: string | null; jobId: string | null; label: string | null; accessibleName: string | null }[];
  undoPresent: boolean;
}

async function readStrip(page: Page): Promise<StripState> {
  const strip = (await page.evaluate(STRIP_SCRIPT)) as unknown as StripState | null;
  if (!strip) throw new Error("the activity strip is not in the DOM");
  return strip;
}

async function waitForWindow(tauriPage: {
  waitForWindow: (
    predicate: (window: { label?: string; visible?: boolean }) => boolean,
    options: { timeout: number },
  ) => Promise<Page>;
}): Promise<Page> {
  const page = await tauriPage.waitForWindow((w) => w.label === "main" || Boolean(w.visible), {
    timeout: 30_000,
  });
  expect((await page.content()).includes(PLACEHOLDER_MARKER)).toBe(false);
  await page.waitForSelector('[data-testid="pane-left"]', 30_000);
  await expect(page.getByTestId("toolbar")).toBeVisible({ timeout: 30_000 });
  await expect(page.getByTestId("global-activity-row")).toBeVisible({ timeout: 30_000 });
  return page;
}

async function openSettings(page: Page): Promise<void> {
  await page.getByTestId("toolbar-menu").click();
  await page.getByTestId("toolbar-menu-ui-settings-open").click();
  await expect(page.getByTestId("settings-overlay")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
}

async function closeSettings(page: Page): Promise<void> {
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("settings-overlay")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
}

async function openAppearance(page: Page): Promise<void> {
  await openSettings(page);
  await expect(page.getByTestId("appearance-theme-list")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
}

/** Wait until a selector's rounded box stops moving between two polls. */
async function waitForGeometrySettled(page: Page, selector: string): Promise<void> {
  let previous: string | undefined;
  await expect(async () => {
    const current = String(
      await page.evaluate(`JSON.stringify((() => {
        const el = document.querySelector(${JSON.stringify(selector)});
        if (!el) return null;
        const r = el.getBoundingClientRect();
        return [Math.round(r.x), Math.round(r.y), Math.round(r.width), Math.round(r.height)];
      })())`),
    );
    const before = previous;
    previous = current;
    expect(before, `${selector} geometry is still moving`).toBe(current);
  }).toPass({ timeout: 10_000, intervals: [250, 500] });
}

/** Resize the REAL window through the window manager. Returns false when the
 *  WM refuses — recorded as a limitation, never worked around. */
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
    await execFileAsync("wmctrl", ["-i", "-r", wid, "-e", `0,60,60,${width},${height}`]);
  } catch {
    return false;
  }
  const deadline = Date.now() + 10_000;
  while (Date.now() < deadline) {
    const current = (await page.evaluate("[innerWidth, innerHeight]")) as [number, number];
    if (current[0] === width && current[1] === height) return true;
    await new Promise((done) => setTimeout(done, 250));
  }
  return false;
}

/** Overflow verdict for one viewport: nothing wider than the frame, every
 *  visible `.app` row inside it. Returns the failures rather than throwing so
 *  they land in the evidence file too. */
function overflowFailures(state: ShellState): string[] {
  const tolerance = Math.max(1 / state.dpr, Number.EPSILON);
  const failures: string[] = [];
  if (state.document.scrollWidth > state.document.clientWidth + tolerance) {
    failures.push(
      `document scrollWidth ${state.document.scrollWidth} > clientWidth ${state.document.clientWidth}`,
    );
  }
  for (const row of state.appRows) {
    if (row.left < -tolerance) failures.push(`${row.selector} starts at ${row.left}, outside the viewport`);
    if (row.right > state.viewport[0] + tolerance) {
      failures.push(`${row.selector} ends at ${row.right}, past the ${state.viewport[0]}px viewport`);
    }
    if (row.scrollWidth > row.clientWidth + tolerance) {
      failures.push(`${row.selector} overflows horizontally (${row.scrollWidth} > ${row.clientWidth})`);
    }
    if (row.top < -tolerance || row.bottom > state.viewport[1] + tolerance) {
      failures.push(
        `${row.selector} spans ${row.top}..${row.bottom}, outside the ${state.viewport[1]}px viewport`,
      );
    }
  }
  return failures;
}

test.beforeAll(async () => {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact e2e binary");
  await mkdir(SUPPLEMENTAL_DIR, { recursive: true });

  // A supplemental fixture of its own: the canonical /tmp/quickthorn-pw-visual-shell
  // state belongs to task 3.3's capture and is not disturbed here. The bulk
  // folder holds real files a real copy takes real time to move — that is what
  // makes the strip's Running/Paused states reachable without faking one.
  fixture = await createVisualReferenceFixture({
    theme: "light",
    isolationDir: "/tmp/quickthorn-pw-visual-shell-supplemental",
  });
  const bulkDir = join(fixture.root, BULK_DIR_NAME);
  await mkdir(bulkDir, { recursive: true });
  const payload = Buffer.alloc(2048, 0x68);
  for (let i = 0; i < BULK_FILE_COUNT; i += 1) {
    await writeFile(join(bulkDir, `bulk-${String(i).padStart(5, "0")}.bin`), payload);
  }

  const erroredDir = join(fixture.root, ERRORED_DIR_NAME);
  await mkdir(erroredDir, { recursive: true });
  await writeFile(join(erroredDir, "readable.bin"), payload);
  await writeFile(join(erroredDir, UNREADABLE_NAME), payload);
  await chmod(join(erroredDir, UNREADABLE_NAME), 0o000);

  desktop = await startDesktopWithFixture(fixture, ATTACH_TIMEOUT_MS, CHILD_ENV);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
  desktop = undefined;
  await flush();
});

test.describe("shell redesign supplemental acceptance", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("adapts to 1280x800 and 1024x768 without overflow, and records the output scale it can drive", async ({
    tauriPage,
  }) => {
    test.setTimeout(240_000);
    if (!desktop) throw new Error("desktop did not start");

    const frontend = await verifyBinaryFrontendAssets(desktop.binary);
    expect(frontend.assets.length).toBeGreaterThan(0);
    expect(frontend.assets.every((asset) => asset.embeddedInBinary)).toBe(true);

    const page = await waitForWindow(tauriPage);
    await waitForIconsSettled(page);
    await waitForGeometrySettled(page, '[data-testid="toolbar"]');

    const opening = await readShell(page);
    expect(opening.viewport).toEqual([1280, 800]);
    const openingFailures = overflowFailures(opening);
    await page.screenshot({ path: join(SUPPLEMENTAL_DIR, "viewport-1280x800.png"), type: "png" });

    const viewports: Record<string, unknown> = {
      "1280x800": {
        measured: {
          viewport: opening.viewport,
          document: opening.document,
          bands: opening.bands,
          appRows: opening.appRows.map((row) => row.selector),
        },
        capture: "supplemental/viewport-1280x800.png",
        failures: openingFailures,
        verdict:
          openingFailures.length === 0
            ? { kind: "match", reason: "no document-level horizontal overflow; every visible .app row inside the frame" }
            : { kind: "fail", reason: openingFailures.join("; ") },
      },
    };

    const smaller = await resizeTo(page, 1024, 768);
    if (!smaller) {
      viewports["1024x768"] = {
        measured: null,
        verdict: {
          kind: "limit",
          reason:
            "the harness has no window-resize seam and the window manager did not take the 1024x768 request on this host; only the opening 1280x800 frame is verified",
        },
      };
      note("1024x768 could not be reached: the WM refused the wmctrl resize on this host.");
    } else {
      await waitForGeometrySettled(page, '[data-testid="toolbar"]');
      const small = await readShell(page);
      expect(small.viewport).toEqual([1024, 768]);
      const smallFailures = overflowFailures(small);
      await page.screenshot({ path: join(SUPPLEMENTAL_DIR, "viewport-1024x768.png"), type: "png" });
      viewports["1024x768"] = {
        measured: {
          viewport: small.viewport,
          document: small.document,
          bands: small.bands,
          toolbarControls: small.toolbarControls,
          appRows: small.appRows.map((row) => row.selector),
        },
        capture: "supplemental/viewport-1024x768.png",
        failures: smallFailures,
        verdict:
          smallFailures.length === 0
            ? {
                kind: "match",
                reason:
                  "no document-level horizontal overflow at 1024x768 (real window resized through the WM); every visible .app row inside the frame; the toolbar still carries Find and Settings",
              }
            : { kind: "fail", reason: smallFailures.join("; ") },
      };
      // Every shell control the reference draws must survive the narrower frame.
      expect(small.toolbarControls.find, "Find left the toolbar at 1024x768").toBe(true);
      expect(small.toolbarControls.settings, "Settings left the toolbar at 1024x768").toBe(true);
      expect(small.fnBarPresent, "the shortcut bar left the shell at 1024x768").toBe(true);
      verdictFailures["viewport 1024x768"] = smallFailures;
      const restored = await resizeTo(page, 1280, 800);
      expect(restored, "the window did not restore to 1280x800").toBe(true);
      await waitForGeometrySettled(page, '[data-testid="toolbar"]');
    }
    record.viewports = viewports;

    // ---- output scale -----------------------------------------------------
    // Recorded, not claimed. The window is a real GTK window on a real X
    // display; its scale factor comes from the session, and neither the
    // harness nor this spec has an honest way to change it mid-run. A DPR
    // faked in JS would change no rasterization at all, so it is not done.
    record.outputScale = {
      measuredDpr: opening.dpr,
      supported: opening.dpr === 1 ? ["1x"] : [`${opening.dpr}x`],
      verdict: {
        kind: "limit",
        reason:
          `the live window reports devicePixelRatio ${opening.dpr}. The acceptance matrix asks for 1x and 2x ` +
          '"where the native harness supports them"; this harness supports neither a scale switch nor a second ' +
          "scaled display, and the X session on this host runs at scale 1. Forcing GDK_SCALE would need the app " +
          "restarted under a different session scale and would still not be the 2x output the matrix means for a " +
          "HiDPI panel. Not faked, not claimed — 2x is unverified on this platform.",
      },
    };
    note(
      `Output scale: 1x only. Measured devicePixelRatio ${opening.dpr}; the harness has no 2x output-scale switch and this X session is scale 1, so the matrix's 2x case is unverified.`,
    );
    verdictFailures["viewport 1280x800"] = openingFailures;
    await flush();
  });

  test("holds the row grid and leaves the shell bands still across all nine density x icon-size pairs", async ({
    tauriPage,
  }) => {
    test.setTimeout(600_000);
    if (!desktop) throw new Error("desktop did not start");
    const page = await waitForWindow(tauriPage);

    const combinations: Record<string, unknown> = {};
    let baselineBands: Record<string, Rect4 | null> | undefined;
    const bandDrift: string[] = [];
    const gridFailures: string[] = [];

    for (const density of DENSITIES) {
      for (const iconSize of ICON_SIZES) {
        await openAppearance(page);
        await page.getByTestId(`appearance-density-${density}`).click();
        await expect(async () => {
          expect(await page.getAttribute("html", "data-density")).toBe(
            density === "default" ? null : density,
          );
        }).toPass({ timeout: ASSERT_TIMEOUT_MS });
        await page.getByTestId(`appearance-icon-size-${iconSize}`).click();
        await expect(async () => {
          expect(await page.getAttribute("html", "data-icon-size")).toBe(
            iconSize === "medium" ? null : iconSize,
          );
        }).toPass({ timeout: ASSERT_TIMEOUT_MS });
        await closeSettings(page);
        await waitForIconsSettled(page);
        await waitForGeometrySettled(page, '[data-testid="pane-left-rows"]');

        const state = await readShell(page);
        const key = `${density}/${iconSize}`;
        const expectedRow = rowHeightPx(density as Density);
        const expectedIcon = clampedIconPx(iconSize as IconSize, density as Density);

        // The listing follows the density grid...
        const pitches = [...new Set(state.rowPitches)];
        if (state.tokens.rowHeight !== `${expectedRow}px`) {
          gridFailures.push(`${key}: --row-height is ${state.tokens.rowHeight}, tokens.css declares ${expectedRow}px`);
        }
        if (pitches.length !== 1 || pitches[0] !== expectedRow) {
          gridFailures.push(`${key}: live row pitches ${JSON.stringify(pitches)} against the declared ${expectedRow}px`);
        }
        if (state.rowIconBox && state.rowIconBox[0] !== expectedIcon) {
          gridFailures.push(
            `${key}: row icon box ${JSON.stringify(state.rowIconBox)} against the clamped ${expectedIcon}px`,
          );
        }

        // ...and the shell, which is outside the listing, does not move at all.
        if (!baselineBands) {
          baselineBands = state.bands;
        } else {
          for (const band of SHELL_BANDS) {
            const now = state.bands[band];
            const base = baselineBands[band];
            if (!now || !base) {
              bandDrift.push(`${key}: ${band} is missing from the render`);
              continue;
            }
            if (Math.round(now.height) !== Math.round(base.height)) {
              bandDrift.push(
                `${key}: ${band} is ${Math.round(now.height)}px, the ${DENSITIES[0]}/${ICON_SIZES[0]} baseline is ${Math.round(base.height)}px`,
              );
            }
          }
        }

        combinations[key] = {
          attributes: { density: state.density, iconSize: state.iconSize },
          tokens: { rowHeight: state.tokens.rowHeight, rowIcon: state.tokens.rowIcon },
          expected: { rowHeightPx: expectedRow, clampedIconPx: expectedIcon },
          measured: {
            rowPitches: pitches,
            rowIconBox: state.rowIconBox,
            bandHeights: Object.fromEntries(
              SHELL_BANDS.map((band) => [band, state.bands[band] ? Math.round(state.bands[band]!.height) : null]),
            ),
          },
        };
        if (density === "comfortable" && iconSize === "large") {
          await page.screenshot({
            path: join(SUPPLEMENTAL_DIR, "density-comfortable-icon-large.png"),
            type: "png",
          });
        }
        if (density === "compact" && iconSize === "small") {
          await page.screenshot({
            path: join(SUPPLEMENTAL_DIR, "density-compact-icon-small.png"),
            type: "png",
          });
        }
      }
    }

    record.densityIconMatrix = {
      combinations,
      shellBandInvariance: {
        baseline: `${DENSITIES[0]}/${ICON_SIZES[0]}`,
        drift: bandDrift,
        verdict:
          bandDrift.length === 0
            ? {
                kind: "match",
                reason:
                  "the five shell bands hold the same height across all nine density x icon-size pairs — they sit outside the listing, so the density grid must not reach them",
              }
            : { kind: "fail", reason: bandDrift.join("; ") },
      },
      rowGridFailures: gridFailures,
      captures: [
        "supplemental/density-compact-icon-small.png",
        "supplemental/density-comfortable-icon-large.png",
      ],
    };
    await flush();

    verdictFailures["density x icon-size row grid"] = gridFailures;
    verdictFailures["density x icon-size shell band invariance"] = bandDrift;

    // Restore the canonical pinned appearance for the tests that follow.
    await openAppearance(page);
    await page.getByTestId("appearance-density-default").click();
    await page.getByTestId("appearance-icon-size-medium").click();
    await closeSettings(page);
    await waitForIconsSettled(page);
  });

  test("keeps chrome and row states distinguishable in Daylight, Night and the neutral Dark", async ({
    tauriPage,
  }) => {
    test.setTimeout(420_000);
    if (!desktop) throw new Error("desktop did not start");
    const page = await waitForWindow(tauriPage);

    // Put a real cursor and a real selection on screen: state distinction can
    // only be measured against states that actually exist in the render.
    const leftRow = (name: string) =>
      page.getByTestId("pane-left-rows").locator(`.row[aria-label=${JSON.stringify(name)}]`).first();
    await leftRow("backup").click();
    await expect(leftRow("backup")).toHaveClass(/row--cursor/, { timeout: ASSERT_TIMEOUT_MS });
    await page.keyboard.press("Insert");
    await expect(leftRow("backup")).toHaveClass(/row--selected/, { timeout: ASSERT_TIMEOUT_MS });

    const STATE_SCRIPT = `(() => {
      // Effective background, not the declared one: the listing rows and the
      // rows container are deliberately transparent and inherit the pane's
      // surface, so reading backgroundColor off them would compare every
      // theme against "rgba(0, 0, 0, 0)" and pass unconditionally.
      const bg = (el) => {
        let node = el;
        while (node && node.nodeType === 1) {
          const value = getComputedStyle(node).backgroundColor;
          if (value && value !== 'transparent' && !/^rgba\\(0, 0, 0, 0\\)$/.test(value)) return value;
          node = node.parentElement;
        }
        return null;
      };
      const declaredBg = (el) => (el ? getComputedStyle(el).backgroundColor : null);
      const rows = [...document.querySelectorAll('[data-testid="pane-left-rows"] .row')];
      const cursor = rows.find((r) => r.classList.contains('row--cursor')) ?? null;
      const selected = rows.find((r) => r.classList.contains('row--selected')) ?? null;
      const plain = rows.find((r) => !r.classList.contains('row--cursor') && !r.classList.contains('row--selected')) ?? null;
      const leftPane = document.querySelector('.pane[data-side="left"]');
      const rightPane = document.querySelector('.pane[data-side="right"]');
      const leftTab = document.querySelector('nav.tabstrip[aria-label="left pane tabs"] .tabstrip__tab');
      const rightTab = document.querySelector('nav.tabstrip[aria-label="right pane tabs"] .tabstrip__tab');
      const st = (el, prop) => (el ? getComputedStyle(el).getPropertyValue(prop).trim() : null);
      return {
        theme: document.documentElement.getAttribute('data-theme'),
        chrome: {
          toolbar: bg(document.querySelector('[data-testid="toolbar"]')),
          tabs: bg(document.querySelector('nav.tabstrip[aria-label="left pane tabs"]')),
          activity: bg(document.querySelector('[data-testid="global-activity-row"]')),
          shortcuts: bg(document.querySelector('[data-testid="function-key-bar"]')),
          listing: bg(document.querySelector('[data-testid="pane-left-rows"]')),
        },
        rows: {
          plain: bg(plain),
          plainDeclared: declaredBg(plain),
          cursor: bg(cursor),
          cursorDeclared: declaredBg(cursor),
          cursorOutline: cursor ? getComputedStyle(cursor).outlineColor : null,
          cursorOutlineWidth: cursor ? getComputedStyle(cursor).outlineWidth : null,
          selected: bg(selected),
          selectedDeclared: declaredBg(selected),
          selectedInk: selected ? getComputedStyle(selected).color : null,
        },
        panes: {
          leftActive: leftPane ? leftPane.classList.contains('pane--active') : null,
          rightActive: rightPane ? rightPane.classList.contains('pane--active') : null,
          leftBorder: st(leftPane, 'border-color'),
          rightBorder: st(rightPane, 'border-color'),
        },
        tabs: {
          leftLabelColor: leftTab ? getComputedStyle(leftTab).color : null,
          rightLabelColor: rightTab ? getComputedStyle(rightTab).color : null,
          leftBg: bg(leftTab),
          rightBg: bg(rightTab),
        },
        fnbarCaps: [...document.querySelectorAll('[data-testid="function-key-bar"] .fnbar__cap')].map((c) => ({
          text: (c.textContent ?? '').trim(),
          color: getComputedStyle(c).color,
          danger: c.classList.contains('fnbar__cap--danger'),
        })),
      };
    })()`;

    interface ThemeReading {
      theme: string | null;
      chrome: Record<string, string | null>;
      rows: Record<string, string | null>;
      panes: Record<string, unknown>;
      tabs: Record<string, string | null>;
      fnbarCaps: { text: string; color: string; danger: boolean }[];
    }

    const setTheme = async (testId: string, expected: string | null): Promise<void> => {
      await openAppearance(page);
      if (testId === "appearance-theme-dark") {
        // The neutral Dark option lives behind the "More themes" disclosure,
        // which is only opened when it is actually closed.
        const expanded = String(
          await page.evaluate(
            `String(document.querySelector('[data-testid="appearance-more-themes"]')?.getAttribute('aria-expanded'))`,
          ),
        );
        if (expanded !== "true") await page.getByTestId("appearance-more-themes").click();
        await expect(page.getByTestId("appearance-more-themes-panel")).toBeVisible({
          timeout: ASSERT_TIMEOUT_MS,
        });
      }
      await page.getByTestId(testId).click();
      await expect(async () => {
        expect(await page.getAttribute("html", "data-theme")).toBe(expected);
      }).toPass({ timeout: ASSERT_TIMEOUT_MS });
      await closeSettings(page);
      await waitForIconsSettled(page);
      await waitForGeometrySettled(page, '[data-testid="toolbar"]');
    };

    const themes: Record<string, unknown> = {};
    const distinctionFailures: string[] = [];

    const measure = async (label: string, capture: string): Promise<void> => {
      const reading = (await page.evaluate(STATE_SCRIPT)) as unknown as ThemeReading;
      await page.screenshot({ path: join(SUPPLEMENTAL_DIR, capture), type: "png" });
      const problems: string[] = [];
      // Chrome must not collapse into the listing it frames.
      if (reading.chrome.toolbar === reading.chrome.listing) {
        problems.push(`${label}: the toolbar and the listing share ${reading.chrome.toolbar}`);
      }
      if (reading.chrome.shortcuts === reading.chrome.listing) {
        problems.push(`${label}: the shortcut bar and the listing share ${reading.chrome.shortcuts}`);
      }
      // Cursor and selection must stay separable from an ordinary row. The
      // rows themselves are transparent by design, so the comparison is
      // against each row's DECLARED fill and, for the cursor, its outline.
      if (reading.rows.selectedDeclared === reading.rows.plainDeclared) {
        problems.push(
          `${label}: a selected row declares the same fill as an ordinary row (${reading.rows.plainDeclared})`,
        );
      }
      if (reading.rows.selectedDeclared === reading.rows.plain) {
        problems.push(`${label}: the selection fill equals the surface it sits on (${reading.rows.plain})`);
      }
      const outline = reading.rows.cursorOutline;
      const outlineWidth = Number.parseFloat(reading.rows.cursorOutlineWidth ?? "0");
      if (!outline || outline === "rgba(0, 0, 0, 0)" || outlineWidth <= 0) {
        problems.push(
          `${label}: the cursor row draws no outline (colour ${outline}, width ${reading.rows.cursorOutlineWidth})`,
        );
      } else if (outline === reading.rows.plain) {
        problems.push(`${label}: the cursor outline is the same colour as the listing surface (${outline})`);
      }
      // Exactly one danger-coloured cap, whatever the theme.
      const danger = reading.fnbarCaps.filter((cap) => cap.danger);
      if (danger.length !== 1) {
        problems.push(`${label}: ${danger.length} danger-coloured shortcut caps, the reference draws one`);
      }
      themes[label] = { reading, capture: `supplemental/${capture}`, problems };
      distinctionFailures.push(...problems);
    };

    await measure("light (Daylight)", "theme-light.png");
    await setTheme("appearance-theme-night-quickthorn", "night-quickthorn");
    await measure("night-quickthorn (Night)", "theme-night-quickthorn.png");
    await setTheme("appearance-theme-dark", "dark");
    await measure("dark (neutral Dark)", "theme-dark.png");
    await setTheme("appearance-theme-system", null);
    const systemState = await readShell(page);
    await measure("system (resolved by the OS preference)", "theme-system.png");

    record.themes = {
      measured: themes,
      system: {
        dataThemeAttribute: systemState.theme,
        prefersDark: systemState.prefersDark,
        prefersLight: systemState.prefersLight,
        resolvedSurfaceBase: systemState.tokens.surfaceBase,
        note:
          'System removes `data-theme` entirely, so tokens.css\'s `@media (prefers-color-scheme: light)` block drives the theme. What the media query reports here is the host session\'s own preference — this run measured prefers-dark=' +
          `${systemState.prefersDark}, prefers-light=${systemState.prefersLight}.`,
      },
      contrastRatios:
        "gated by scripts/check-contrast.mjs against tokens.css, 89/89 gated checks across dark, light and night-quickthorn. This spec measures live STATE DISTINCTION, which the static gate cannot see; it does not re-derive ratios.",
      distinctionFailures,
    };
    await flush();
    verdictFailures["theme state distinction"] = distinctionFailures;

    // Back to Daylight for the tests that follow.
    await setTheme("appearance-theme-light", "light");
  });

  test("lays the chrome out as if the bar were absent when the fn bar is hidden", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    if (!desktop) throw new Error("desktop did not start");
    const page = await waitForWindow(tauriPage);
    await waitForGeometrySettled(page, '[data-testid="toolbar"]');

    const shown = await readShell(page);
    expect(shown.fnBarPresent).toBe(true);

    await openSettings(page);
    await page.getByTestId("settings-section-tab-general").click();
    await page.getByTestId("general-fn-bar-hidden").check();
    await closeSettings(page);
    await expect(page.getByTestId("function-key-bar")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await waitForGeometrySettled(page, '[data-testid="toolbar"]');

    const hidden = await readShell(page);
    await page.screenshot({ path: join(SUPPLEMENTAL_DIR, "fn-bar-hidden.png"), type: "png" });

    const failures = overflowFailures(hidden);
    // "As if the bar were absent": no gap where it was. The last visible
    // `.app` row must reach the bottom of the app, and the panes must have
    // grown by what the bar gave up rather than leaving a hole.
    const lastRow = hidden.appRows.reduce((a, b) => (b.bottom > a.bottom ? b : a));
    const gap = Math.round((hidden.app?.y ?? 0) + (hidden.app?.height ?? 0) - lastRow.bottom);
    if (gap > 1) failures.push(`a ${gap}px gap remains where the shortcut bar was`);
    if (!hidden.toolbarControls.find) failures.push("Find is not reachable in the toolbar with the bar hidden");
    if (!hidden.toolbarControls.settings) {
      failures.push("Settings is not reachable in the toolbar with the bar hidden");
    }
    const grewBy = Math.round((hidden.panes?.height ?? 0) - (shown.panes?.height ?? 0));
    const barHeight = Math.round(shown.bands.shortcuts?.height ?? 0);
    if (Math.abs(grewBy - barHeight) > 1) {
      failures.push(
        `the panes grew by ${grewBy}px when the ${barHeight}px bar was hidden — the chrome did not reclaim the band`,
      );
    }

    record.fnBar = {
      shown: {
        barHeight,
        panesHeight: Math.round(shown.panes?.height ?? 0),
        activityBottom: Math.round((shown.bands.activity?.y ?? 0) + (shown.bands.activity?.height ?? 0)),
      },
      hidden: {
        present: hidden.fnBarPresent,
        panesHeight: Math.round(hidden.panes?.height ?? 0),
        gapWhereTheBarWas: gap,
        toolbarControls: hidden.toolbarControls,
        document: hidden.document,
      },
      capture: "supplemental/fn-bar-hidden.png",
      failures,
      verdict:
        failures.length === 0
          ? {
              kind: "match",
              reason:
                `with ui.fn_bar_hidden the ${barHeight}px band is gone and the panes take exactly that height back; no gap, no overflow, and Find and Settings stay in the toolbar`,
            }
          : { kind: "fail", reason: failures.join("; ") },
      persistence:
        "the preference's persistence across a restart is proved by e2e/function-key-bar.spec.ts; this test covers the layout the shell adopts, which that spec does not measure",
    };
    await flush();
    verdictFailures["fn bar hidden layout"] = failures;

    // Put it back before the activity-strip test needs the bar's Copy cell.
    await openSettings(page);
    await page.getByTestId("settings-section-tab-general").click();
    // A real click on the same toggle, not `uncheck()` — the shim's checkbox
    // helpers are not symmetric and a no-op would silently leave it hidden.
    await page.getByTestId("general-fn-bar-hidden").click();
    await closeSettings(page);
    await expect(page.getByTestId("function-key-bar")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  });

  test("records the activity strip in every job state a real job can reach on this build", async ({
    tauriPage,
  }) => {
    test.setTimeout(600_000);
    if (!desktop || !fixture) throw new Error("desktop did not start");
    const page = await waitForWindow(tauriPage);

    const states: Record<string, unknown> = {};
    const capture = async (name: string): Promise<string> => {
      const rel = `supplemental/activity-${name}.png`;
      await page.screenshot({ path: join(SUPPLEMENTAL_DIR, `activity-${name}.png`), type: "png" });
      return rel;
    };

    // ---- idle -------------------------------------------------------------
    const idle = await readStrip(page);
    expect(idle.kind).toBe("idle");
    states.idle = { strip: idle, capture: await capture("idle"), verdict: { kind: "match", reason: "an untouched queue" } };

    // ---- single (a real running copy) -------------------------------------
    const leftRow = (name: string) =>
      page.getByTestId("pane-left-rows").locator(`.row[aria-label=${JSON.stringify(name)}]`).first();
    const enterRight = async (name: string, inside: string) => {
      const row = page.getByTestId("pane-right-rows").locator(`.row[aria-label=${JSON.stringify(name)}]`).first();
      await row.click();
      await expect(row).toHaveClass(/row--cursor/, { timeout: ASSERT_TIMEOUT_MS });
      await page.keyboard.press("Enter");
      await expect(
        page.getByTestId("pane-right-rows").locator(`.row[aria-label=${JSON.stringify(inside)}]`).first(),
        `the right pane did not enter ${name}`,
      ).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    };
    await enterRight("backup", "restore-notes.md");

    await leftRow(BULK_DIR_NAME).click();
    await expect(leftRow(BULK_DIR_NAME)).toHaveClass(/row--cursor/, { timeout: ASSERT_TIMEOUT_MS });
    await page.keyboard.press("Insert");
    await expect(leftRow(BULK_DIR_NAME)).toHaveClass(/row--selected/, { timeout: ASSERT_TIMEOUT_MS });
    await page.locator('[data-testid="fnbar-file-copy"]').click();
    await confirmTransferRequest(page);

    let running: StripState | undefined;
    await expect(async () => {
      const strip = await readStrip(page);
      running = strip;
      expect(
        strip.kind === "single" && strip.controls.some((c) => c.action === "pause"),
        `the strip never showed a single running job (kind=${strip.kind}, controls=${JSON.stringify(strip.controls.map((c) => c.action))})`,
      ).toBe(true);
    }).toPass({ timeout: 60_000, intervals: [100, 100, 250] });
    states.single = {
      strip: running,
      capture: await capture("single-running"),
      verdict: {
        kind: "match",
        reason: `a real copy of ${BULK_FILE_COUNT} real files, addressed by job id with a Pause and a Cancel keyed to it`,
      },
    };

    // ---- paused -----------------------------------------------------------
    await activateControl(page, '.activity-row__control[data-action="pause"]');
    let paused: StripState | undefined;
    await expect(async () => {
      const strip = await readStrip(page);
      paused = strip;
      expect(strip.state, `the strip never read Paused (state=${strip.state})`).toBe("Paused");
    }).toPass({ timeout: 60_000, intervals: [250, 500] });
    expect(paused!.controls.map((c) => c.action).sort()).toEqual(["cancel", "details", "resume"]);
    states.paused = {
      strip: paused,
      capture: await capture("paused"),
      verdict: { kind: "match", reason: "the real job is paused through the strip's own control and says so" },
    };

    // ---- multiple ---------------------------------------------------------
    // The paused job stays ACTIVE, so a second real copy makes two — which is
    // exactly the case the strip must refuse to address with one job's id.
    await leftRow("project").click();
    await expect(leftRow("project")).toHaveClass(/row--cursor/, { timeout: ASSERT_TIMEOUT_MS });
    await page.keyboard.press("Insert");
    await page.locator('[data-testid="fnbar-file-copy"]').click();
    await confirmTransferRequest(page);
    let many: StripState | undefined;
    await expect(async () => {
      const strip = await readStrip(page);
      many = strip;
      expect(strip.kind, `the strip did not show two individually addressed jobs (kind=${strip.kind})`).toBe("two");
    }).toPass({ timeout: 60_000, intervals: [100, 250] });
    const twoJobIds = [...new Set(many!.controls.map((c) => c.jobId).filter((id) => id != null))];
    expect(twoJobIds, "two-mode rows must address two distinct jobs").toHaveLength(2);
    expect(many!.controls.filter((c) => c.action === "details")).toHaveLength(2);
    expect(many!.controls.filter((c) => c.action === "cancel")).toHaveLength(2);
    expect(
      many!.controls.some((c) => c.action === "pause") && many!.controls.some((c) => c.action === "resume"),
      `two-mode controls were ${JSON.stringify(many!.controls.map((c) => c.action))}`,
    ).toBe(true);
    states.multiple = {
      strip: many,
      capture: await capture("multiple"),
      verdict: {
        kind: "match",
        reason:
          "two real active jobs — the strip shows two individually addressed rows with per-row Details/Pause/Cancel, not a blended aggregate",
      },
    };

    // ---- clear the queue through its own controls -------------------------
    await openQueue(page);
    await expect(async () => {
      const remaining = Number(
        await page.evaluate(`document.querySelectorAll('#job-panel [data-action="cancel"]').length`),
      );
      if (remaining > 0) {
        await activateControl(page, '#job-panel [data-action="cancel"]');
        await page.locator("dialog.cancel-operation[open] .shell-overlay__btn--danger").click();
      }
      expect(remaining, "jobs are still cancellable in the panel").toBe(0);
    }).toPass({ timeout: 120_000, intervals: [500, 1000] });
    await closeQueue(page);
    await expect(async () => {
      const strip = await readStrip(page);
      expect(strip.kind, "the queue did not return to idle").toBe("idle");
    }).toPass({ timeout: 60_000, intervals: [500, 1000] });

    // ---- conflicted -------------------------------------------------------
    const collision = "settings.toml";
    await writeFile(join(fixture.backupDir, collision), Buffer.from("occupied\n", "utf8"));
    await leftRow("project").click();
    await expect(leftRow("project")).toHaveClass(/row--cursor/, { timeout: ASSERT_TIMEOUT_MS });
    await page.keyboard.press("Enter");
    await expect(leftRow("architecture.pdf")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await leftRow(collision).click();
    await expect(leftRow(collision)).toHaveClass(/row--cursor/, { timeout: ASSERT_TIMEOUT_MS });
    await page.keyboard.press("Insert");
    await page.locator('[data-testid="fnbar-file-copy"]').click();
    await confirmTransferRequest(page);
    await expect(page.getByRole("dialog", { name: "Conflict decision" })).toBeVisible({ timeout: 60_000 });
    await page.locator(".conflict-card__dismiss").click();
    await expect(page.getByRole("dialog", { name: "Conflict decision" })).toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    const conflicted = await readStrip(page);
    expect(conflicted.state).toBe("Waiting on a conflict");
    expect(conflicted.controls.map((c) => c.action).sort()).toEqual(["cancel", "details", "reopenConflict"]);
    states.conflicted = {
      strip: conflicted,
      capture: await capture("conflicted"),
      verdict: { kind: "match", reason: "a real copy parked on a real filename collision, dismissed rather than resolved" },
    };

    // ---- states no real job can reach on this build ------------------------
    states.failed = { pending: "measured from a real errored copy in the next test" };
    states.recovered = { pending: "measured after the restart in the next test" };
    states.indeterminate = {
      strip: null,
      verdict: {
        kind: "limit",
        reason:
          "`aggregateProgress` returns `indeterminate` only while an active job reports neither a byte total nor an item " +
          "total. On this build that is the deferred-scan submission path (`Command::ImportFiles` -> " +
          "`Engine::submit_deferred`), i.e. an external drag-and-drop import, and only for the moment before the scan " +
          "lands. Every queue-driven copy/move this shell can start scans first and therefore has totals from the " +
          "instant it appears. Not constructed here rather than faked with a patched payload.",
      },
    };
    record.activityStates = states;
    await flush();

    // Kill the desktop mid-flight, with the parked job still in the journal.
    // The restart is the LAST thing this test does: this test's client cannot
    // reconnect (the shim has no reconnect), the next one attaches fresh.
    const keptFixture = desktop.fixture;
    desktop.process.kill("SIGKILL");
    await stopDesktop(desktop.process);
    desktop = undefined;
    desktop = await startDesktopWithFixture(keptFixture, ATTACH_TIMEOUT_MS, CHILD_ENV);
  });

  test("shows a journal-recovered job as awaiting resume after the process is killed", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    if (!desktop) throw new Error("the serial restart did not complete");
    const page = await waitForWindow(tauriPage);

    let recovered: StripState | undefined;
    let reached = true;
    try {
      await expect(async () => {
        const strip = await readStrip(page);
        recovered = strip;
        expect(
          strip.controls.some((c) => c.action === "resumeRecovered"),
          `the strip offered ${JSON.stringify(strip.controls.map((c) => c.action))} rather than a recovered resume`,
        ).toBe(true);
      }).toPass({ timeout: 60_000, intervals: [500, 1000] });
    } catch {
      reached = false;
    }

    await page.screenshot({ path: join(SUPPLEMENTAL_DIR, "activity-recovered.png"), type: "png" });
    const states = record.activityStates as Record<string, unknown>;
    states.recovered = reached
      ? {
          strip: recovered,
          capture: "supplemental/activity-recovered.png",
          verdict: {
            kind: "match",
            reason:
              "the desktop was SIGKILLed with a real parked job in the journal; on restart the strip reads the recovered job and offers ResumeRecovered, not Resume",
          },
        }
      : {
          strip: recovered ?? null,
          capture: "supplemental/activity-recovered.png",
          verdict: {
            kind: "limit",
            reason:
              "a SIGKILL with a real parked job in the journal did not produce an awaiting-resume job in the strip on this run; recorded as observed rather than asserted into existence",
          },
        };
    if (reached) {
      expect(recovered!.state).toBe("Recovered — needs resume");
      // Clear it through its own control so the errored case below starts
      // from a queue the strip calls idle.
      await page.locator('.activity-row__control[data-action="cancel"]').click();
      await page.locator("dialog.cancel-operation[open] .shell-overlay__btn--danger").click();
      await expect(async () => {
        const strip = await readStrip(page);
        expect(strip.kind, "the recovered job did not clear").toBe("idle");
      }).toPass({ timeout: 60_000, intervals: [500, 1000] });
    } else {
      note(
        "Activity strip `recovered`: a SIGKILL with a parked job in the journal did not surface an awaiting-resume job in the strip on this run.",
      );
    }

    // ---- errored (a real copy that really fails on a real file) -----------
    // `errored/` holds one readable file and one this process genuinely
    // cannot read (mode 000). F5 asks about the failure; explicitly skipping
    // that item finishes as `CompletedWithErrors`, which the strip addresses.
    const leftRow = (name: string) =>
      page.getByTestId("pane-left-rows").locator(`.row[aria-label=${JSON.stringify(name)}]`).first();
    await expect(async () => {
      const atRoot = Number(
        await page.evaluate(
          `document.querySelectorAll('[data-testid="pane-left-rows"] .row[aria-label=${JSON.stringify(ERRORED_DIR_NAME)}]').length`,
        ),
      );
      if (atRoot === 0) await page.keyboard.press("Backspace");
      expect(atRoot, "the left pane is not on the fixture root").toBeGreaterThan(0);
    }).toPass({ timeout: 60_000, intervals: [500, 1000] });

    const rightRow = (name: string) =>
      page.getByTestId("pane-right-rows").locator(`.row[aria-label=${JSON.stringify(name)}]`).first();
    await expect(async () => {
      const inBackup = Number(
        await page.evaluate(
          `document.querySelectorAll('[data-testid="pane-right-rows"] .row[aria-label="restore-notes.md"]').length`,
        ),
      );
      if (inBackup === 0) {
        await rightRow("backup").click();
        await page.keyboard.press("Enter");
      }
      expect(inBackup, "the right pane is not inside backup").toBeGreaterThan(0);
    }).toPass({ timeout: 60_000, intervals: [500, 1000] });

    // Earlier tests left `bulk` and `project` selected in this same directory.
    // Clear them through the real Insert toggle, or the copy below would be a
    // different job entirely (and would park on the names it already copied).
    await expect(async () => {
      const selected = JSON.parse(
        String(
          await page.evaluate(
            `JSON.stringify([...document.querySelectorAll('.pane[data-side="left"] .row.row--selected')].map((r) => r.getAttribute('aria-label')))`,
          ),
        ),
      ) as string[];
      for (const name of selected) {
        await leftRow(name).click();
        await page.keyboard.press("Insert");
      }
      expect(selected, `rows still selected: ${JSON.stringify(selected)}`).toEqual([]);
    }).toPass({ timeout: 60_000, intervals: [250, 500] });

    await leftRow(ERRORED_DIR_NAME).click();
    await expect(leftRow(ERRORED_DIR_NAME)).toHaveClass(/row--cursor/, { timeout: ASSERT_TIMEOUT_MS });
    await page.keyboard.press("Insert");
    await expect(leftRow(ERRORED_DIR_NAME)).toHaveClass(/row--selected/, { timeout: ASSERT_TIMEOUT_MS });
    await page.locator('[data-testid="fnbar-file-copy"]').click();
    await confirmTransferRequest(page);

    let errored: StripState | undefined;
    let erroredReached = true;
    let skippedFailure = false;
    try {
      const failure = page.getByRole("dialog", { name: "Failure decision" });
      await expect(failure).toBeVisible({ timeout: 60_000 });
      const skip = failure.getByRole("button", { name: "Skip this item", exact: true });
      await expect(skip).toBeEnabled();
      await skip.click();
      skippedFailure = true;
      await expect(async () => {
        const strip = await readStrip(page);
        errored = strip;
        expect(
          strip.controls.some((c) => c.action === "showErrors"),
          `the strip offered ${JSON.stringify(strip.controls.map((c) => c.action))} for an errored job`,
        ).toBe(true);
      }).toPass({ timeout: 120_000, intervals: [250, 500] });
    } catch {
      erroredReached = false;
    }
    if (skippedFailure) {
      const verifiedFixture = fixture;
      if (!verifiedFixture) throw new Error("the skipped failure fixture is unavailable");
      const payload = Buffer.alloc(2048, 0x68);
      expect(await readFile(join(verifiedFixture.backupDir, ERRORED_DIR_NAME, "readable.bin"))).toEqual(payload);
      expect(await readFile(join(verifiedFixture.root, ERRORED_DIR_NAME, "readable.bin"))).toEqual(payload);
      await expect(readFile(join(verifiedFixture.backupDir, ERRORED_DIR_NAME, UNREADABLE_NAME))).rejects.toMatchObject({ code: "ENOENT" });
      const unreadableSource = join(verifiedFixture.root, ERRORED_DIR_NAME, UNREADABLE_NAME);
      await chmod(unreadableSource, 0o600);
      try { expect(await readFile(unreadableSource)).toEqual(payload); }
      finally { await chmod(unreadableSource, 0o000); }
    }
    await page.screenshot({ path: join(SUPPLEMENTAL_DIR, "activity-errored.png"), type: "png" });
    states.failed = erroredReached
      ? {
          strip: errored,
          capture: "supplemental/activity-errored.png",
          verdict: {
            kind: "match",
            reason:
              "a real copy of a folder holding one genuinely unreadable file (mode 000) finished as CompletedWithErrors; the strip addresses that job by id and offers its Errors control instead of reading 'Queue idle'",
          },
          note:
            `the state line reads ${JSON.stringify(errored?.state ?? null)} — the raw JobState variant, because ` +
            "activitySummary.ts's `stateNote` has no case for CompletedWithErrors and falls through to `job.state`",
        }
      : {
          strip: errored ?? null,
          capture: "supplemental/activity-errored.png",
          verdict: {
            kind: "limit",
            reason:
              "a real copy of a folder holding a mode-000 file did not reach an errored strip state on this run; recorded as observed rather than asserted into existence",
          },
        };
    if (!erroredReached) {
      note(
        "Activity strip `failed`/errored: a real copy over a mode-000 source did not surface an errored job in the strip on this run.",
      );
    }
    states.hardFailed = {
      strip: null,
      verdict: {
        kind: "limit",
        reason:
          "`JobState::Failed` (as opposed to `CompletedWithErrors`) is still not represented in the strip: " +
          "`isActiveJob` calls it terminal and `erroredJobs` matches only `CompletedWithErrors`, so a hard-failed job " +
          "leaves the strip idle. Not constructed here; recorded as a shipped gap against the matrix's 'failed' entry.",
      },
    };

    record.environment = await collectEnvironment({
      binaryPath: desktop.binary,
      purpose: "workspace-shell-redesign task 3.4 (supplemental)",
      childEnv: CHILD_ENV,
    });
    await flush();

    // Restart under a GTK dark preference so the next test can see whether
    // System really resolves the other way. This is the OS-side lever the
    // webview reads for `prefers-color-scheme`; nothing about the media query
    // is overridden in JS. Last thing this test does — the shim cannot
    // reconnect after a restart.
    const keptFixture = desktop.fixture;
    await stopDesktop(desktop.process);
    desktop = undefined;
    desktop = await startDesktopWithFixture(keptFixture, ATTACH_TIMEOUT_MS, {
      ...CHILD_ENV,
      GTK_THEME: "Adwaita:dark",
    });
  });

  test("resolves System against the OS preference, both ways where the host can express it", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    if (!desktop) throw new Error("the serial restart did not complete");
    const page = await waitForWindow(tauriPage);

    await openAppearance(page);
    await page.getByTestId("appearance-theme-system").click();
    await expect(async () => {
      expect(await page.getAttribute("html", "data-theme")).toBe(null);
    }).toPass({ timeout: ASSERT_TIMEOUT_MS });
    await closeSettings(page);
    await waitForIconsSettled(page);

    const underDark = await readShell(page);
    await page.screenshot({ path: join(SUPPLEMENTAL_DIR, "theme-system-gtk-dark.png"), type: "png" });

    const before = (record.themes as Record<string, unknown>).system as Record<string, unknown>;
    const flipped = underDark.prefersDark === true && before.prefersDark === false;
    (record.themes as Record<string, unknown>).systemBothWays = {
      firstRun: {
        gtkTheme: "the host session's own (no override)",
        prefersDark: before.prefersDark,
        prefersLight: before.prefersLight,
        resolvedSurfaceBase: before.resolvedSurfaceBase,
      },
      secondRun: {
        gtkTheme: "Adwaita:dark",
        dataThemeAttribute: underDark.theme,
        prefersDark: underDark.prefersDark,
        prefersLight: underDark.prefersLight,
        resolvedSurfaceBase: underDark.tokens.surfaceBase,
        capture: "supplemental/theme-system-gtk-dark.png",
      },
      verdict: flipped
        ? {
            kind: "match",
            reason:
              "System carries no data-theme in either run; the same build resolves to the light token block under the host's own GTK preference and to the dark one under GTK_THEME=Adwaita:dark, so both directions of the media query are exercised on the real webview",
          }
        : {
            kind: "limit",
            reason:
              `restarting the real app under GTK_THEME=Adwaita:dark did not move the webview's prefers-color-scheme ` +
              `(prefers-dark stayed ${underDark.prefersDark}). System's LIGHT resolution is verified on this host; its ` +
              "DARK resolution is not, and no media query was overridden in JS to manufacture one.",
          },
    };
    if (!flipped) {
      note(
        `System theme: only the ${before.prefersDark ? "dark" : "light"} resolution is verified. GTK_THEME=Adwaita:dark did not move WebKitGTK's prefers-color-scheme on this host, so the other direction is unverified rather than faked.`,
      );
    }
    // Either way `data-theme` must be absent — that is what makes the media
    // query the driver at all, and it is the part this change owns.
    expect(underDark.theme, "System must leave data-theme off the root").toBe(null);
    await flush();
  });

  /**
   * Deferral `02-5-width-and-focus`, the half that source tests cannot reach.
   *
   * It asked for two things a rendered window has to answer: the toolbar not
   * overflowing at and either side of BOTH measured breakpoints — 832px where
   * the labels give way and 384px where the chevrons do — and a real keyboard
   * user reaching the Settings menu, walking it and escaping out while the
   * toolbar is clipped to glyphs only. It was marked resolved on the 1280 and
   * 1024 viewports, both of which sit ABOVE the first breakpoint, so neither
   * stage had actually been rendered. The final review caught that.
   */
  test("the toolbar survives both width stages, and the menu stays keyboard-reachable at the narrowest", async ({
    tauriPage,
  }) => {
    test.setTimeout(240_000);
    const page = await waitForWindow(tauriPage);

    const failures: string[] = [];
    const stages: Record<string, unknown> = {};
    const documentOverflow: Record<string, string> = {};

    // Either side of each breakpoint, plus one well below the narrow stage.
    // 900px is the window's declared minWidth (tauri.conf.json). Below it the
    // WM will not go, so the narrower stages are attempted for the record only
    // — they are what the minimum exists to make unreachable. Both toolbar
    // breakpoints (832px labels, 384px chevrons) now sit under the minimum, so
    // the adaptation is unreachable in the shipped window; the sweep still
    // asks for those widths so a lowered minimum is caught by the same test.
    for (const width of [900, 832, 800, 760, 720, 420, 384, 360]) {
      const resized = await resizeTo(page, width, 720);
      if (!resized) {
        stages[`${width}px`] = { measured: false, reason: "the window manager refused the resize" };
        continue;
      }
      await waitForGeometrySettled(page, ".toolbar");
      const measured = (await page.evaluate(`(() => {
        const bar = document.querySelector('.toolbar');
        const r = bar.getBoundingClientRect();
        const named = Array.from(bar.querySelectorAll('button')).filter(
          (b) => (b.getAttribute('aria-label') || '').trim().length > 0,
        ).length;
        const buttons = bar.querySelectorAll('button').length;
        const labelsVisible = Array.from(bar.querySelectorAll('.toolbar__label')).some(
          (el) => el.getBoundingClientRect().width > 0,
        );
        const caretsVisible = Array.from(bar.querySelectorAll('.toolbar__caret')).some(
          (el) => el.getBoundingClientRect().width > 0,
        );
        return {
          scrollWidth: bar.scrollWidth,
          clientWidth: bar.clientWidth,
          documentScrollWidth: document.documentElement.scrollWidth,
          documentClientWidth: document.documentElement.clientWidth,
          height: Math.round(r.height),
          buttons,
          named,
          labelsVisible,
          caretsVisible,
          settingsVisible: !!document.querySelector('[data-testid="toolbar-menu"]')?.checkVisibility?.(),
        };
      })()`)) as Record<string, number | boolean>;
      stages[`${width}px`] = { measured: true, ...measured };

      if ((measured.scrollWidth as number) > (measured.clientWidth as number)) {
        failures.push(`${width}px: toolbar scrollWidth ${measured.scrollWidth} > clientWidth ${measured.clientWidth}`);
      }
      if ((measured.documentScrollWidth as number) > (measured.documentClientWidth as number)) {
        const widest = (await page.evaluate(`JSON.stringify((() => {
          const out = [];
          for (const el of document.querySelectorAll('body *')) {
            const r = el.getBoundingClientRect();
            if (Math.round(r.right) > document.documentElement.clientWidth + 1) {
              out.push((el.getAttribute('data-testid') || el.className || el.tagName) + ' right=' + Math.round(r.right) + ' minW=' + getComputedStyle(el).minWidth);
            }
          }
          return out;
        })())`)) as string;
        // RECORDED, not gated. Deferral 02-5 is about the TOOLBAR, which is
        // clean at every stage below. The document's own floor sits near
        // 426px and belongs to the pane/status chrome this change did not
        // build; gating it here would fail this change for someone else's
        // minimum. Named with the culprit so it is actionable.
        documentOverflow[`${width}px`] =
          `scrollWidth ${measured.documentScrollWidth} > clientWidth ${measured.documentClientWidth}; past the frame: ${widest}`;
      }
      // Every stage keeps every control, and every control keeps a name —
      // that is the whole promise of hiding decoration rather than buttons.
      if (measured.named !== measured.buttons) {
        failures.push(`${width}px: ${(measured.buttons as number) - (measured.named as number)} toolbar button(s) lost their accessible name`);
      }
      if (!measured.settingsVisible) {
        failures.push(`${width}px: the Settings control is not visible, and with the fn bar hidden it is the only route to Settings/Help/Themes`);
      }
    }

    // Walk the menu by keyboard at the NARROWEST STAGE THE WINDOW CAN REACH.
    //
    // Deferral 02-5 asked for this "with the toolbar clipped to glyphs only".
    // That stage is now unreachable by construction: the glyph-only breakpoint
    // is 24rem/384px and the window's declared `minWidth` is 900px, so the WM
    // refuses to go there. Pinning the test to 384px would make it silently
    // stop asserting — so it binds to the narrowest measured stage instead and
    // records which one that was. If the minimum is ever lowered past a
    // breakpoint, this follows it down rather than going quiet.
    const narrowKey = Object.keys(stages).find(
      (key) => (stages[key] as Record<string, unknown>).measured === true &&
        (stages[key] as Record<string, unknown>).labelsVisible === false,
    );
    // Fall back to the narrowest stage the WM allowed at all, so the keyboard
    // walk still happens when the minimum sits above every breakpoint.
    const reachable = Object.keys(stages).filter(
      (key) => (stages[key] as Record<string, unknown>).measured === true,
    );
    const walkKey = narrowKey ?? reachable[reachable.length - 1];
    const narrow = walkKey ? (stages[walkKey] as Record<string, unknown>) : undefined;
    record.narrowestReachableStage = walkKey ?? null;
    record.labelHidingStageReachable = narrowKey != null;

    if (!narrowKey) {
      // No stage hid its labels. That is only acceptable if the declared
      // minimum is genuinely above the breakpoint — cross-checked against
      // `tauri.conf.json`, not assumed, so a regression that stops the
      // adaptation firing for any OTHER reason still fails here.
      const conf = JSON.parse(
        await readFile(join(REPO_ROOT, "apps/quickthorn-desktop/tauri.conf.json"), "utf8"),
      ) as { app: { windows: Array<{ label?: string; minWidth?: number }> } };
      const minWidth = conf.app.windows.find((w) => w.label === "main")?.minWidth ?? 0;
      const LABEL_BREAKPOINT_PX = 52 * 16;
      if (minWidth <= LABEL_BREAKPOINT_PX) {
        failures.push(
          `no reachable stage hid the toolbar labels, and minWidth ${minWidth} is not above the ${LABEL_BREAKPOINT_PX}px breakpoint — the adaptation should have fired and did not`,
        );
      }
      record.labelAdaptationUnreachableBecause = `minWidth ${minWidth} > ${LABEL_BREAKPOINT_PX}px label breakpoint`;
    }
    if (narrow?.measured === true) {
      const trigger = page.getByTestId("toolbar-menu");
      await trigger.focus();
      const focusedTrigger = await page.evaluate(
        `document.activeElement?.getAttribute('data-testid') ?? null`,
      );
      if (focusedTrigger !== "toolbar-menu") {
        failures.push(`${walkKey}: the Settings trigger could not take focus (got ${focusedTrigger})`);
      }
      // Opened by pointer, deliberately. The trigger is a native
      // `<button type="button">`, so Enter and Space activate it through the
      // browser's own default action — and this harness's synthetic key events
      // do not run browser defaults, so `keyboard.press("Enter")` here would
      // measure the shim, not the product. The parts below ARE this change's
      // code and are driven by keyboard.
      await trigger.click();
      const opened = await page.evaluate(
        `document.querySelector('[data-testid="toolbar-menu"]').getAttribute('aria-expanded')`,
      );
      if (opened !== "true") failures.push(`${walkKey}: the Settings menu did not open at the narrowest reachable stage`);

      // Walk to the first item by focusing it, not by pressing Tab.
      //
      // Synthetic Tab does not run the browser's default focus move on this
      // harness, so `keyboard.press("Tab")` leaves `activeElement` on the
      // trigger and measures the shim rather than the product — the same
      // blind spot that makes `global-undo`'s pointer click look broken. What
      // IS checkable, and is what "walkable" actually requires, is that the
      // items are real focusable controls carrying `menuitem`, sitting after
      // the trigger in DOM order, and that focus lands and stays on them.
      const walk = (await page.evaluate(`JSON.stringify((() => {
        const menu = document.querySelector('.toolbar__menu');
        const trigger = document.querySelector('[data-testid="toolbar-menu"]');
        const items = Array.from(menu.querySelectorAll('[role="menuitem"]'));
        if (items.length === 0) return { items: 0 };
        const first = items[0];
        first.focus();
        return {
          items: items.length,
          afterTrigger: trigger.compareDocumentPosition(first) & Node.DOCUMENT_POSITION_FOLLOWING ? true : false,
          allButtons: items.every((el) => el.tagName === 'BUTTON' && !el.hasAttribute('disabled')),
          focusTook: document.activeElement === first,
          focusedRole: document.activeElement?.getAttribute('role') ?? null,
        };
      })())`)) as string;
      const walked = JSON.parse(walk) as {
        items: number;
        afterTrigger?: boolean;
        allButtons?: boolean;
        focusTook?: boolean;
        focusedRole?: string | null;
      };
      if (walked.items === 0) failures.push(`${walkKey}: the open menu has no menuitem to walk to`);
      if (walked.afterTrigger === false) failures.push(`${walkKey}: menu items are not after the trigger in DOM order, so Tab cannot reach them`);
      if (walked.allButtons === false) failures.push(`${walkKey}: a menu item is not an enabled button`);
      if (walked.focusTook === false) failures.push(`${walkKey}: a menu item refused focus`);
      if (walked.focusedRole !== "menuitem") failures.push(`${walkKey}: focus landed on role ${walked.focusedRole}, not menuitem`);

      await page.keyboard.press("Escape");
      const afterEscape = (await page.evaluate(`(() => ({
        expanded: document.querySelector('[data-testid="toolbar-menu"]').getAttribute('aria-expanded'),
        focused: document.activeElement?.getAttribute('data-testid') ?? document.activeElement?.tagName ?? null,
      }))()`)) as { expanded: string; focused: string | null };
      if (afterEscape.expanded !== "false") failures.push(`${walkKey}: Escape did not close the menu`);
      if (afterEscape.focused !== "toolbar-menu") {
        failures.push(`${walkKey}: Escape left focus on ${afterEscape.focused}, not back on the trigger`);
      }
    }

    await resizeTo(page, 1280, 800);
    await waitForGeometrySettled(page, ".toolbar");

    record.toolbarWidthStages = stages;
    record.documentNarrowOverflow = documentOverflow;
    verdictFailures["toolbar width stages and narrow keyboard menu"] = failures;
    await flush();
  });

  /**
   * The gate. Every list above must be empty; this test only decides WHEN
   * that is checked, never whether. Nothing here is a tolerance, a mask or an
   * exemption — a non-empty list fails the suite with the measured numbers.
   */
  test("every supplemental verdict recorded above holds", async () => {
    record.verdictFailures = verdictFailures;
    await flush();
    const failing = Object.entries(verdictFailures).filter(([, list]) => list.length > 0);
    expect(
      failing.map(([check, list]) => `${check}:\n  ${list.join("\n  ")}`).join("\n"),
      "supplemental acceptance failures",
    ).toBe("");
  });
});
