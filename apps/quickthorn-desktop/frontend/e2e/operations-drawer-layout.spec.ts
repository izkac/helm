/**
 * Expanded queue geometry in the real webview — workspace-operations-redesign
 * task 8.5, measured against `design/workspace-refresh/operations-queue.png`.
 *
 * jsdom lays nothing out, so the five defects this task closes are only
 * observable here: a packaged quickthorn-desktop, real jobs, and measured boxes.
 *
 * 1. Row content drawn on top of itself — the running row's filename, Details,
 *    Pause and Cancel overlapping into an unreadable smear. Asserted the only
 *    way a drawing defect can be: every text cell's box against every action
 *    button's box, with a real rectangle intersection test.
 * 2. The band still rendered *below* the open drawer, so the state counts and
 *    Undo appeared twice. In the mockup the drawer REPLACES the band.
 * 3. `#38`-style job ids on rows the mockup draws without them.
 * 4. A separate destination column the mockup carries inside the title.
 * 5. Columns that do not line up between rows, and action slots that are not
 *    the fixed columns OPERATIONS.md requires.
 *
 * Every expectation is a RELATION between boxes measured in THIS run (no
 * overlap, same column, same width, one occurrence) or a count of live
 * elements. No pixel figure from the brief or the mockup is asserted.
 *
 * Runtime caller: Playwright → packaged quickthorn-desktop → queue store → engine.
 */
import { appendFile, mkdir, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";

import type { Page } from "@playwright/test";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  ASSERT_TIMEOUT_MS,
  ATTACH_TIMEOUT_MS,
  CHILD_ENV,
  COPY_TIMEOUT_MS,
  createOperationsFixture,
  openQueue,
  openSourceAndDest,
  resizeDesktopWindow,
  selectNames,
  startCopy,
  waitForActivity,
  waitForMainWindow,
  type OperationsFixture,
} from "./helpers/operations.ts";
import { verifyBinaryFrontendAssets } from "./helpers/visualCapture.ts";

/**
 * A directory of long-named files, so the running row's current filename is
 * the kind of text that overflowed onto the action buttons in the reported
 * build. Every file is long: the assertion must not depend on which one the
 * engine happens to be on when the probe runs.
 */
const LONG_DIR_NAME = "long-names";
const LONG_FILE_COUNT = 900;

async function writeLongNamedFiles(sourceDir: string): Promise<string> {
  const dir = join(sourceDir, LONG_DIR_NAME);
  await mkdir(dir, { recursive: true });
  const payload = Buffer.alloc(8 * 1024, 0x6c);
  const writes: Promise<void>[] = [];
  for (let i = 0; i < LONG_FILE_COUNT; i += 1) {
    const name = `An.Operation.Filename.Long.Enough.To.Crowd.Its.Row.2026.1080p.WEBRip.part-${String(i).padStart(4, "0")}.bin`;
    writes.push(writeFile(join(dir, name), payload));
  }
  await Promise.all(writes);
  return dir;
}

interface Box {
  x: number;
  y: number;
  w: number;
  h: number;
  right: number;
  bottom: number;
}

interface Cell {
  name: string;
  box: Box;
  text: string;
}

interface DrawerRow {
  jobId: string | null;
  state: string | null;
  row: Box;
  cells: Cell[];
  actions: Array<{ action: string | null; empty: boolean; box: Box; label: string }>;
  actionCluster: Box | null;
}

interface DrawerMeasurement {
  error?: string;
  viewport: { width: number; height: number };
  panel: Box;
  /** How many band-owned surfaces are still on screen behind the open drawer. */
  bandCount: number;
  bandUndoCount: number;
  drawerUndoCount: number;
  /** Every element on screen whose trimmed text is the drawer footer's counts summary. */
  countsOccurrences: number;
  footerCountsText: string;
  header: { heading: Box | null; tabs: number; collapse: Box | null };
  collapse: { expanded: string | null; controls: string | null; focused: boolean } | null;
  /** Focus is still somewhere inside the drawer, not dropped on <body>. */
  focusInsidePanel: boolean;
  rowIdCount: number;
  destCount: number;
  activeElement: string;
  rows: DrawerRow[];
  documentScroll: { scrollWidth: number; clientWidth: number };
}

const DRAWER_PROBE = `(() => {
  const panel = document.getElementById("job-panel");
  if (!panel) return { error: "the queue drawer is not open" };
  const box = (el) => {
    if (!el) return null;
    const r = el.getBoundingClientRect();
    return { x: r.x, y: r.y, w: r.width, h: r.height, right: r.right, bottom: r.bottom };
  };
  const cellsOf = (row) => {
    const named = [
      ["title", ".job-panel__title"],
      ["state", ".job-panel__state"],
      ["track", ".job-panel__track-wrap"],
      ["bytes", ".job-panel__bytes"],
      ["currentFile", ".job-panel__current-file"],
      ["speedEta", ".job-panel__speed-eta"],
    ];
    const out = [];
    for (const [name, selector] of named) {
      const el = row.querySelector(selector);
      if (!el) continue;
      out.push({ name, box: box(el), text: (el.textContent ?? "").trim() });
    }
    return out;
  };
  const footerCounts = panel.querySelector(".job-panel__footer-counts");
  const footerCountsText = (footerCounts?.textContent ?? "").trim();
  let countsOccurrences = 0;
  if (footerCountsText.length > 0) {
    for (const el of document.querySelectorAll("span, div, p")) {
      if ((el.textContent ?? "").trim() === footerCountsText) countsOccurrences += 1;
    }
  }
  const collapseEl = panel.querySelector(".job-panel__collapse");
  const rows = [...panel.querySelectorAll(".job-panel__row")].map((row) => ({
    jobId: row.getAttribute("data-job-id"),
    state: row.getAttribute("data-job-state"),
    row: box(row),
    cells: cellsOf(row),
    actions: [...(row.querySelector(".job-panel__actions")?.children ?? [])].map((el) => ({
      action: el.getAttribute("data-action"),
      empty: el.classList.contains("job-panel__slot-empty"),
      box: box(el),
      label: (el.textContent ?? "").trim(),
    })),
    actionCluster: box(row.querySelector(".job-panel__actions")),
  }));
  return {
    viewport: { width: window.innerWidth, height: window.innerHeight },
    panel: box(panel),
    bandCount: document.querySelectorAll('[data-testid="global-activity-row"]').length,
    bandUndoCount: document.querySelectorAll('.activity-row__undo-button').length,
    drawerUndoCount: document.querySelectorAll('[data-testid="drawer-undo"]').length,
    countsOccurrences,
    footerCountsText,
    header: {
      heading: box(panel.querySelector(".job-panel__heading")),
      tabs: panel.querySelectorAll('.job-panel__header [role="tab"]').length,
      collapse: box(collapseEl),
    },
    collapse: collapseEl
      ? {
          expanded: collapseEl.getAttribute("aria-expanded"),
          controls: collapseEl.getAttribute("aria-controls"),
          focused: document.activeElement === collapseEl,
        }
      : null,
    focusInsidePanel: !!document.activeElement && document.activeElement !== document.body && panel.contains(document.activeElement),
    activeElement: document.activeElement
      ? document.activeElement.tagName + "." + (document.activeElement.className || "(none)")
      : "(null)",
    rowIdCount: panel.querySelectorAll(".job-panel__id").length,
    destCount: panel.querySelectorAll('.job-panel__row[data-job-state] .job-panel__dest').length,
    rows,
    documentScroll: { scrollWidth: document.documentElement.scrollWidth, clientWidth: document.documentElement.clientWidth },
  };
})()`;

async function measureDrawer(page: Page): Promise<DrawerMeasurement> {
  return (await page.evaluate(DRAWER_PROBE)) as DrawerMeasurement;
}

/** Two laid-out boxes sharing any area. 1px of slack, because these are
 *  sub-pixel layout boxes, not a golden diff. */
function overlaps(a: Box, b: Box): boolean {
  return a.x < b.right - 1 && b.x < a.right - 1 && a.y < b.bottom - 1 && b.y < a.bottom - 1;
}

const TOL = 1;

function near(actual: number, expected: number, why: string): void {
  expect(Math.abs(actual - expected), `${why} (measured ${actual} vs ${expected})`).toBeLessThanOrEqual(TOL);
}

function assertDrawerLaidOut(m: DrawerMeasurement, at: string): void {
  expect(m.error, `${at}: ${m.error}`).toBeUndefined();

  // Defect 2 — the drawer REPLACES the band, so the state counts and Undo
  // appear exactly once each while it is open.
  expect(m.bandCount, `${at}: the band is still rendered under the open drawer`).toBe(0);
  expect(m.bandUndoCount, `${at}: the band's Undo is still on screen beside the drawer's`).toBe(0);
  expect(m.drawerUndoCount, `${at}: the drawer must own the one Undo while it is open`).toBe(1);
  expect(m.footerCountsText.length, `${at}: the drawer footer has no counts summary`).toBeGreaterThan(0);
  expect(
    m.countsOccurrences,
    `${at}: the counts summary "${m.footerCountsText}" is drawn ${m.countsOccurrences} times`,
  ).toBe(1);

  // The way back survives the swap: the drawer header carries the heading,
  // both tabs and a collapse control that still describes the disclosure.
  expect(m.header.heading, `${at}: the drawer header lost its heading`).not.toBeNull();
  expect(m.header.tabs, `${at}: the drawer header lost its Active/History tabs`).toBe(2);
  expect(m.header.collapse, `${at}: the drawer header lost its collapse control`).not.toBeNull();
  expect(m.collapse!.controls, `${at}: collapse must still describe the drawer it closes`).toBe("job-panel");
  expect(m.collapse!.expanded, `${at}: collapse is the disclosure in its expanded state`).toBe("true");
  expect(
    m.header.collapse!.x,
    `${at}: the mockup puts collapse at the header's right`,
  ).toBeGreaterThan(m.header.heading!.right);

  // Defects 3 and 4 — no job-id column, no destination column.
  expect(m.rowIdCount, `${at}: rows still print #id`).toBe(0);
  expect(m.destCount, `${at}: rows still carry a separate destination column`).toBe(0);

  expect(m.rows.length, `${at}: the drawer showed no Active rows`).toBeGreaterThanOrEqual(2);

  for (const row of m.rows) {
    expect(row.actions.length, `${at}: row ${row.jobId} lost the three fixed slots`).toBe(3);
    expect(row.actions[0]!.action, `${at}: row ${row.jobId} slot 0 is Details`).toBe("details");
    const last = row.actions[2]!;
    expect(
      last.action === "cancel" || last.empty,
      `${at}: row ${row.jobId} slot 2 is Cancel (or reserved), not something slid left`,
    ).toBe(true);

    // Defect 1 — the reported bug, asserted as a real intersection: no text
    // cell may share any area with an action button, and no two text cells
    // may share area with each other.
    const drawn = row.cells.filter((cell) => cell.box.w > 0 && cell.box.h > 0);
    expect(drawn.length, `${at}: row ${row.jobId} laid out no readable cell`).toBeGreaterThan(0);
    for (const cell of drawn) {
      for (const slot of row.actions) {
        if (slot.box.w === 0 || slot.box.h === 0) continue;
        expect(
          overlaps(cell.box, slot.box),
          `${at}: row ${row.jobId} draws ${cell.name} ("${cell.text}") on top of ${slot.action ?? "empty"} — ${JSON.stringify({ cell: cell.box, slot: slot.box })}`,
        ).toBe(false);
      }
      expect(
        cell.box.right,
        `${at}: row ${row.jobId} ${cell.name} runs past the row's right edge`,
      ).toBeLessThanOrEqual(row.row.right + 1);
    }
    for (let i = 0; i < drawn.length; i += 1) {
      for (let j = i + 1; j < drawn.length; j += 1) {
        expect(
          overlaps(drawn[i]!.box, drawn[j]!.box),
          `${at}: row ${row.jobId} draws ${drawn[i]!.name} on top of ${drawn[j]!.name} — ${JSON.stringify({ a: drawn[i], b: drawn[j] })}`,
        ).toBe(false);
      }
    }
  }

  // Defect 5 — one column grid: every row's cells land in the same tracks and
  // the three action slots are genuinely fixed columns.
  const [first, ...rest] = m.rows;
  for (const row of rest) {
    for (const cell of row.cells) {
      const reference = first!.cells.find((candidate) => candidate.name === cell.name);
      if (!reference) continue;
      near(cell.box.x, reference.box.x, `${at}: ${cell.name} shares one column across rows`);
    }
    const referenceTrack = first!.cells.find((cell) => cell.name === "track");
    const rowTrack = row.cells.find((cell) => cell.name === "track");
    if (referenceTrack && rowTrack) {
      near(rowTrack.box.w, referenceTrack.box.w, `${at}: the tracks share one width`);
    }
    for (let i = 0; i < 3; i += 1) {
      near(row.actions[i]!.box.x, first!.actions[i]!.box.x, `${at}: slot ${i} keeps one column across rows`);
      near(row.actions[i]!.box.w, first!.actions[i]!.box.w, `${at}: slot ${i} keeps one width across rows`);
    }
    near(row.actionCluster!.x, first!.actionCluster!.x, `${at}: the action clusters share a column`);
  }

  expect(
    m.documentScroll.scrollWidth,
    `${at}: the drawer must not create document-level horizontal scrolling`,
  ).toBeLessThanOrEqual(m.documentScroll.clientWidth);
}

let desktop: RunningDesktop | undefined;
let fixture: OperationsFixture | undefined;

test.beforeAll(async () => {
  test.setTimeout(180_000);
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
  fixture = await createOperationsFixture();
  // Slow enough that the first copy is still running while it is measured.
  await appendFile(fixture.settingsFile, "[transfer]\nspeed_limit = 262144\n");
  await writeLongNamedFiles(fixture.sourceDir);
  desktop = await startDesktopWithFixture(fixture, ATTACH_TIMEOUT_MS, CHILD_ENV);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
  const assets = await verifyBinaryFrontendAssets(desktop.binary);
  expect(
    assets.assets.every((asset) => asset.embeddedInBinary),
    "quickthorn-desktop must embed the current frontend dist — rebuild the frontend AND the binary",
  ).toBe(true);
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
});

test.describe("expanded queue drawer — measured in the packaged webview", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("replaces the band, drops id/destination, and never draws a row on top of itself", async ({
    tauriPage,
  }) => {
    test.setTimeout(360_000);
    if (!desktop || !fixture) throw new Error("operations fixture did not start");
    const page = await waitForMainWindow(tauriPage);
    await openSourceAndDest(page, fixture);

    // A long-running copy of long-named files, plus a second submission the
    // engine's one worker leaves genuinely Queued — the row whose middle slot
    // is reserved rather than filled.
    await selectNames(page, [LONG_DIR_NAME]);
    await startCopy(page);
    await waitForActivity(page, "single");
    await selectNames(page, [fixture.smallFiles[0]!.name]);
    await startCopy(page);
    await waitForActivity(page, "two");

    // `openQueue` clicks from script, which leaves focus where it was.
    await page.locator(".activity-row__queue-toggle").focus();
    await openQueue(page);
    // `.not.toHaveCount()` evaluates once under the tauri shim, so the wait
    // for a populated drawer is a polled evaluate, not a negated matcher.
    await expect(async () => {
      const counts = (await page.evaluate(`(() => ({
        rows: document.querySelectorAll("#job-panel .job-panel__row").length,
        currentFile: document.querySelectorAll("#job-panel .job-panel__current-file").length,
      }))()`)) as { rows: number; currentFile: number };
      expect(counts.rows, "the drawer listed fewer than two Active rows").toBeGreaterThanOrEqual(2);
      expect(counts.currentFile, "no Active row reported a current filename yet").toBeGreaterThan(0);
    }).toPass({ timeout: COPY_TIMEOUT_MS, intervals: [200, 500] });

    // Keyboard access survives the band→drawer swap: the control that opened
    // the drawer is gone, so focus must have landed on the one that closes it.
    // Checked here, before the window-manager resizes below, because a
    // wmctrl resize takes and returns window focus.
    const onOpen = await measureDrawer(page);
    expect(
      onOpen.focusInsidePanel,
      `focus was dropped when the band was replaced — it is on ${onOpen.activeElement}`,
    ).toBe(true);

    for (const [width, height] of [
      [1280, 800],
      [1024, 768],
    ] as const) {
      expect(
        await resizeDesktopWindow(page, desktop.process.pid, width, height),
        `the window manager could not size the window to ${width}x${height}`,
      ).toBe(true);
      const measurement = await measureDrawer(page);
      console.log(`drawer geometry @ ${width}x${height}: ${JSON.stringify(measurement)}`);
      assertDrawerLaidOut(measurement, `${width}x${height}`);
    }

    await page.locator(".job-panel__collapse").click();
    await expect(page.locator("#job-panel")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect(page.getByTestId("global-activity-row")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    expect(
      await page.evaluate(`document.activeElement?.className ?? ""`),
      "closing the drawer must hand focus back to the band's Queue disclosure",
    ).toContain("activity-row__queue-toggle");
  });
});
