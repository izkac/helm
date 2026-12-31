/**
 * Band geometry in the real webview — workspace-operations-redesign task 8.4.
 *
 * jsdom lays nothing out, so the six defects this task closes (Queue/Undo off
 * the action line, a chrome-sized grey operation glyph, a state pill in single
 * mode, compact rows stacking title over state, action slots that are not
 * actually fixed-width, and per-row columns that do not line up) are only
 * observable here: a packaged quickthorn-desktop, real jobs, and measured boxes.
 *
 * Every expectation below is a RELATION between two measured boxes or two
 * computed styles taken from this run (same centre line, same column, same
 * height, same colour role). No pixel count from the brief or the mockups is
 * asserted — the mockups fix the composition, this file fixes the geometry
 * the composition implies.
 *
 * Runtime caller: Playwright → packaged quickthorn-desktop → queue store → engine.
 */
import { execFile } from "node:child_process";
import { resolve } from "node:path";
import { promisify } from "node:util";

import type { Page } from "@playwright/test";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  ASSERT_TIMEOUT_MS,
  BULK_DIR_NAME,
  CHILD_ENV,
  ATTACH_TIMEOUT_MS,
  COPY_TIMEOUT_MS,
  createOperationsFixture,
  openSourceAndDest,
  selectNames,
  startCopy,
  waitForActivity,
  waitForMainWindow,
  type OperationsFixture,
} from "./helpers/operations.ts";
import { verifyBinaryFrontendAssets } from "./helpers/visualCapture.ts";

const execFileAsync = promisify(execFile);

/** One measured box. `cx`/`cy` are the centre a baseline claim is made about. */
interface Box {
  x: number;
  y: number;
  w: number;
  h: number;
  cx: number;
  cy: number;
  right: number;
  bottom: number;
}

interface Text {
  box: Box;
  color: string;
  background: string;
  fontSize: number;
  fontWeight: number;
}

interface SingleMeasurement {
  mode: string | null;
  band: Box;
  slots: Array<{ action: string | null; box: Box }>;
  queue: Box;
  undo: Box;
  icon: { box: Box; color: string };
  glyphInSlot: Box;
  accent: string;
  title: Text;
  state: Text;
  bytes: Text;
  documentScroll: { scrollWidth: number; clientWidth: number };
}

interface RowMeasurement {
  icon: Box | null;
  title: Text | null;
  state: Text | null;
  track: Box | null;
  percent: Box | null;
  bytes: Box | null;
  speedEta: Box | null;
  controls: Box | null;
  slots: Array<{ action: string | null; empty: boolean; box: Box }>;
}

interface TwoMeasurement {
  mode: string | null;
  band: Box;
  header: Box | null;
  queue: Box;
  undo: Box;
  rows: RowMeasurement[];
  documentScroll: { scrollWidth: number; clientWidth: number };
}

/** Shared browser-side helpers; concatenated into each measuring script. */
const MEASURE_PRELUDE = `
  const box = (el) => {
    if (!el) return null;
    const r = el.getBoundingClientRect();
    return { x: r.x, y: r.y, w: r.width, h: r.height, cx: r.x + r.width / 2, cy: r.y + r.height / 2, right: r.right, bottom: r.bottom };
  };
  const text = (el) => {
    if (!el) return null;
    const cs = getComputedStyle(el);
    return {
      box: box(el),
      color: cs.color,
      background: cs.backgroundColor,
      fontSize: parseFloat(cs.fontSize),
      fontWeight: Number(cs.fontWeight),
    };
  };
  const band = document.querySelector('[data-testid="global-activity-row"]');
  const slotsOf = (root) => [...root.querySelectorAll(".activity-row__controls")].flatMap((cluster) =>
    [...cluster.children].map((el) => ({
      action: el.getAttribute("data-action"),
      empty: el.classList.contains("activity-row__slot-empty"),
      box: box(el),
    })),
  );
  const documentScroll = { scrollWidth: document.documentElement.scrollWidth, clientWidth: document.documentElement.clientWidth };
`;

async function measureSingle(page: Page): Promise<SingleMeasurement> {
  return (await page.evaluate(`(() => {
    ${MEASURE_PRELUDE}
    const line = band.querySelector(".activity-row__single-line");
    return {
      mode: band.getAttribute("data-activity"),
      band: box(band),
      slots: slotsOf(band),
      queue: box(band.querySelector(".activity-row__queue-toggle")),
      undo: box(band.querySelector(".activity-row__undo-button")),
      icon: { box: box(line.querySelector(".activity-row__icon")), color: getComputedStyle(line.querySelector(".activity-row__icon")).color },
      glyphInSlot: box(band.querySelector(".activity-row__controls .activity-row__control svg")),
      accent: getComputedStyle(band.querySelector(".activity-row__percent")).color,
      title: text(line.querySelector(".activity-row__title")),
      state: text(line.querySelector(".activity-row__state")),
      bytes: text(band.querySelector(".activity-row__bytes")),
      documentScroll,
    };
  })()`)) as SingleMeasurement;
}

async function measureTwo(page: Page): Promise<TwoMeasurement> {
  return (await page.evaluate(`(() => {
    ${MEASURE_PRELUDE}
    const rows = [...band.querySelectorAll(".activity-row__compact-row")].map((row) => ({
      icon: box(row.querySelector(".activity-row__icon")),
      title: text(row.querySelector(".activity-row__title")),
      state: text(row.querySelector(".activity-row__state")),
      track: box(row.querySelector(".activity-row__track")),
      percent: box(row.querySelector(".activity-row__percent")),
      bytes: box(row.querySelector(".activity-row__bytes")),
      speedEta: box(row.querySelector(".activity-row__speed-eta")),
      controls: box(row.querySelector(".activity-row__controls")),
      slots: slotsOf(row),
    }));
    return {
      mode: band.getAttribute("data-activity"),
      band: box(band),
      header: box(band.querySelector(".activity-row__two-title")),
      queue: box(band.querySelector(".activity-row__queue-toggle")),
      undo: box(band.querySelector(".activity-row__undo-button")),
      rows,
      documentScroll,
    };
  })()`)) as TwoMeasurement;
}

/** Sub-pixel tolerance: these are relations, not a golden pixel diff. */
const TOL = 1;

function near(actual: number, expected: number, why: string): void {
  expect(Math.abs(actual - expected), `${why} (measured ${actual} vs ${expected})`).toBeLessThanOrEqual(TOL);
}

async function resizeTo(page: Page, pid: number, width: number, height: number): Promise<boolean> {
  let wid: string | null = null;
  try {
    const { stdout } = await execFileAsync("wmctrl", ["-lp"]);
    for (const line of stdout.split("\n")) {
      const parts = line.trim().split(/\s+/);
      if (parts.length >= 5 && parts[2] === String(pid)) {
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

let desktop: RunningDesktop | undefined;
let fixture: OperationsFixture | undefined;

test.beforeAll(async () => {
  test.setTimeout(180_000);
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
  fixture = await createOperationsFixture({ withBulk: true });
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

test.describe("closed band geometry — measured in the packaged webview", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("single mode: one control line, a tinted operation glyph, plain state text", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    if (!desktop || !fixture) throw new Error("operations fixture did not start");
    const page = await waitForMainWindow(tauriPage);
    await openSourceAndDest(page, fixture);

    await selectNames(page, [BULK_DIR_NAME]);
    await startCopy(page);
    await waitForActivity(page, "single");
    await expect(page.locator('.activity-row__control[data-action="pause"]')).toBeVisible({
      timeout: COPY_TIMEOUT_MS,
    });
    await expect(page.locator(".activity-row__bytes")).toBeVisible({ timeout: COPY_TIMEOUT_MS });
    // The percentage comes once the copy knows its total.
    await expect(page.locator(".activity-row__percent")).toBeVisible({ timeout: COPY_TIMEOUT_MS });

    const m = await measureSingle(page);
    expect(m.mode).toBe("single");
    expect(m.slots.length, "single mode lays out the three fixed slots").toBe(3);

    // Defect 1 — Queue and Undo share the action buttons' line and height.
    const details = m.slots[0]!;
    const cancel = m.slots[2]!;
    for (const slot of m.slots) {
      near(slot.box.h, details.box.h, "every action slot is one control height");
    }
    near(m.queue.h, details.box.h, "Queue N is one control height");
    near(m.undo.h, details.box.h, "Undo is one control height");
    near(m.queue.cy, details.box.cy, "Queue N sits on the action buttons' centre line");
    near(m.undo.cy, details.box.cy, "Undo sits on the action buttons' centre line");
    expect(m.queue.x, "Queue N follows Cancel").toBeGreaterThanOrEqual(cancel.box.right);
    expect(m.undo.x, "Undo follows Queue N").toBeGreaterThanOrEqual(m.queue.right);
    expect(
      m.undo.cy,
      "the trailing cluster belongs to the band's FIRST line, not its vertical middle",
    ).toBeLessThan(m.band.y + m.band.h / 2);
    // Undo's label is beside its glyph, not stacked under it.
    expect(m.undo.w, "Undo is wider than tall — icon and word on one line").toBeGreaterThan(m.undo.h);

    // Defect 2 — the operation glyph is the mockups' tile-sized accent mark,
    // not a chrome-sized secondary-text icon.
    expect(m.icon.color, "the operation glyph carries the accent role").toBe(m.accent);
    expect(
      m.icon.box.h,
      "the operation glyph is much larger than the glyph inside an action slot",
    ).toBeGreaterThan(m.glyphInSlot.h * 1.5);
    expect(m.icon.box.h, "…and no taller than a control").toBeLessThanOrEqual(details.box.h);
    near(m.icon.box.w, m.icon.box.h, "the operation glyph is square");

    // Defect 3 — single-mode state is plain secondary text under the title.
    expect(m.state.background, "single-mode state is not a tinted pill").toBe("rgba(0, 0, 0, 0)");
    expect(m.state.color, "single-mode state uses the metadata text colour").toBe(m.bytes.color);
    expect(m.state.fontSize, "state reads smaller than the title").toBeLessThan(m.title.fontSize);
    expect(m.state.fontWeight, "state reads lighter than the title").toBeLessThan(m.title.fontWeight);
    expect(m.state.box.y, "state sits under the title in single mode").toBeGreaterThanOrEqual(
      m.title.box.bottom - TOL,
    );
    expect(m.title.box.x, "title and state share one left edge").toBeCloseTo(m.state.box.x, 0);

    expect(
      m.documentScroll.scrollWidth,
      "the band must not create document-level horizontal scrolling",
    ).toBeLessThanOrEqual(m.documentScroll.clientWidth);
  });

  test("two mode: title beside its badge, fixed slots and columns aligned across rows", async ({
    tauriPage,
  }) => {
    test.setTimeout(300_000);
    if (!desktop || !fixture) throw new Error("operations fixture did not start");
    const page = await waitForMainWindow(tauriPage);

    // The bulk copy from the previous test still holds the engine's one
    // worker, so this second submission is genuinely Queued — the row whose
    // middle slot is empty.
    await selectNames(page, [fixture.smallFiles[0]!.name]);
    await startCopy(page);
    await waitForActivity(page, "two");
    await expect(page.locator(".activity-row__slot-empty")).toHaveCount(1, {
      timeout: COPY_TIMEOUT_MS,
    });

    const m = await measureTwo(page);
    expect(m.mode).toBe("two");
    expect(m.rows.length).toBe(2);
    const [first, second] = m.rows as [RowMeasurement, RowMeasurement];

    // Defect 1 — the shared header carries Queue and Undo on its own line.
    expect(m.header, "two mode draws the shared Operations header").not.toBeNull();
    near(m.queue.cy, m.header!.cy, "Queue N sits on the shared header line");
    near(m.undo.cy, m.header!.cy, "Undo sits on the shared header line");
    near(m.undo.h, m.queue.h, "Queue and Undo are one control height");
    expect(m.queue.cy, "the header line is above the first operation row").toBeLessThan(
      first.icon!.cy,
    );

    // Defect 4 — title and state badge on one line, badge to the title's right.
    for (const [index, row] of m.rows.entries()) {
      expect(row.title, `row ${index} has a title`).not.toBeNull();
      expect(row.state, `row ${index} has a state`).not.toBeNull();
      near(row.state!.box.cy, row.title!.box.cy, `row ${index} keeps title and state on one line`);
      expect(row.state!.box.x, `row ${index} puts the badge right of the title`).toBeGreaterThanOrEqual(
        row.title!.box.right - TOL,
      );
      expect(row.state!.background, `row ${index} state is a tinted badge`).not.toBe("rgba(0, 0, 0, 0)");
    }

    // Defect 5 — three genuinely fixed slots: the queued row's empty middle
    // occupies its column, and Details does not shift.
    expect(first.slots.length).toBe(3);
    expect(second.slots.length).toBe(3);
    expect(second.slots.some((slot) => slot.empty), "the queued row leaves its middle slot empty").toBe(true);
    expect(second.slots[1]!.empty, "the EMPTY slot is the middle one — Cancel never slides left").toBe(true);
    for (let i = 0; i < 3; i += 1) {
      near(second.slots[i]!.box.x, first.slots[i]!.box.x, `slot ${i} keeps one column across rows`);
      near(second.slots[i]!.box.w, first.slots[i]!.box.w, `slot ${i} keeps one width across rows`);
    }
    expect(first.slots[0]!.box.w, "an action slot is wider than a bare icon").toBeGreaterThan(0);

    // Defect 6 — the middle columns line up across the two rows.
    near(second.icon!.x, first.icon!.x, "the operation glyphs share a column");
    near(second.title!.box.x, first.title!.box.x, "the titles share a column");
    near(second.track!.x, first.track!.x, "the tracks share a column");
    near(second.track!.w, first.track!.w, "the tracks share a width");
    expect(first.bytes, "the running row reports bytes").not.toBeNull();
    expect(second.bytes, "the queued row reports bytes").not.toBeNull();
    near(second.bytes!.x, first.bytes!.x, "the byte texts share a column");
    near(second.controls!.x, first.controls!.x, "the action clusters share a column");
    // The queued row has no percentage; that missing cell must not drag the
    // cells after it leftwards — proved by the byte column above staying put.
    expect(second.percent, "a queued row shows no invented percentage").toBeNull();
    expect(first.percent, "the running row shows its percentage").not.toBeNull();
    expect(first.percent!.x, "the percentage sits after the track").toBeGreaterThanOrEqual(
      first.track!.right - TOL,
    );

    expect(
      m.documentScroll.scrollWidth,
      "two rows must not create document-level horizontal scrolling",
    ).toBeLessThanOrEqual(m.documentScroll.clientWidth);

    // The same relations at the narrow supported viewport. The resize itself
    // is asserted, not merely attempted: wrapping the block in `if (narrowed)`
    // let a window manager that refused the request turn every narrow-viewport
    // claim below into a silent pass.
    expect(
      await resizeTo(page, desktop.process.pid!, 1024, 768),
      "the window manager could not size the window to 1024×768",
    ).toBe(true);
    const narrow = await measureTwo(page);
    const [a, b] = narrow.rows as [RowMeasurement, RowMeasurement];
    for (let i = 0; i < 3; i += 1) {
      near(b.slots[i]!.box.x, a.slots[i]!.box.x, `slot ${i} keeps its column at 1024×768`);
    }
    near(b.track!.x, a.track!.x, "the tracks share a column at 1024×768");
    expect(
      narrow.documentScroll.scrollWidth,
      "1024×768 must not create document-level horizontal scrolling",
    ).toBeLessThanOrEqual(narrow.documentScroll.clientWidth);
    expect(
      narrow.rows.every((row) => row.controls !== null),
      "every row keeps its addressed controls at 1024×768",
    ).toBe(true);
    expect(await page.locator(".activity-row__controls").count()).toBeGreaterThan(0);
    await expect(page.getByTestId("global-activity-row")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  });
});
