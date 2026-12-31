/**
 * Transfer-details dialog: motion continuity and footer control alignment —
 * workspace-operations-redesign task 9.4.
 *
 * Two defects the user saw in a live run, neither observable in jsdom:
 *
 * 1. The in-progress row's spinner "twitches": the Files table is rebuilt on
 *    every authoritative refresh, so the spin animation restarts from zero
 *    several times a second instead of turning smoothly. Measured as element
 *    IDENTITY plus animation clock: a marker property is written onto the live
 *    `<svg>` and onto its row, and after two refreshes have demonstrably
 *    landed both must still be there and `Element.getAnimations()` must still
 *    report the same animation with a clock that advanced. A rebuilt element
 *    loses the marker and restarts its clock, so this cannot pass on a no-op.
 * 2. The footer's Pause glyph sits on the text baseline instead of centred
 *    beside its label, because the shared overlay button is a plain button
 *    box. Measured as the glyph's centre against its button's centre.
 *
 * Runtime caller: Playwright → packaged quickthorn-desktop → queue store → engine.
 */
import { mkdir, writeFile } from "node:fs/promises";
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
  detailsDialog,
  openSourceAndDest,
  selectNames,
  startCopy,
  waitForActivity,
  waitForMainWindow,
  type OperationsFixture,
} from "./helpers/operations.ts";
import { verifyBinaryFrontendAssets } from "./helpers/visualCapture.ts";

/**
 * One genuinely large file plus a long tail of small ones.
 *
 * The large file keeps `Observation.current_item` on ONE row for seconds, so
 * "is this the same element as before?" is a question with an answer; the
 * tail keeps the job running long past the measurement so refreshes keep
 * arriving. The app's own speed limit makes that last on a fast disk too.
 */
const BIG_DIR_NAME = "big-files";
const BIG_FILE_NAME = "big-current.bin";
const BIG_FILE_BYTES = 128 * 1024 * 1024;
/** Holds the large file for about half a minute. */
const SPEED_LIMIT = 4 * 1024 * 1024;
const FILLER_FILE_COUNT = 1200;

async function writeBigFiles(sourceDir: string): Promise<void> {
  const dir = join(sourceDir, BIG_DIR_NAME);
  await mkdir(dir, { recursive: true });
  await writeFile(join(dir, BIG_FILE_NAME), Buffer.alloc(BIG_FILE_BYTES, 0x62));
  const filler = Buffer.alloc(4096, 0x66);
  const writes: Promise<void>[] = [];
  for (let i = 0; i < FILLER_FILE_COUNT; i += 1) {
    writes.push(writeFile(join(dir, `filler-${String(i).padStart(5, "0")}.bin`), filler));
  }
  await Promise.all(writes);
}

/** Marks every Files row and the animating icon, and reports its clock. */
const MARK_SPINNER = `(() => {
  const rows = [...document.querySelectorAll("dialog.transfer-details .transfer-details__table tbody tr")];
  if (rows.length === 0) return { error: "the Files table has no rows yet" };
  const icon = document.querySelector("dialog.transfer-details .transfer-details__table-icon--active");
  if (!icon) return { error: "no in-progress row icon in the Files table" };
  const path = (icon.closest("tr")?.cells?.[0]?.textContent ?? "").trim();
  if (!path.includes("big-current"))
    return { error: "the engine is not on the long-running file yet (on: " + path + ")" };
  const animations = icon.getAnimations();
  if (animations.length === 0) return { error: "the in-progress row icon is not animating" };
  for (const row of rows) row.__quickthornRowMark = "marked";
  icon.__quickthornSpinnerMark = "marked";
  return {
    rowCount: rows.length,
    animationName: getComputedStyle(icon).animationName,
    currentTime: animations[0].currentTime,
    activePath: (icon.closest("tr")?.cells?.[0]?.textContent ?? "").trim(),
  };
})()`;

/** Reads the markers back. Rebuilt elements carry neither mark nor clock. */
const READ_SPINNER = `(() => {
  const rows = [...document.querySelectorAll("dialog.transfer-details .transfer-details__table tbody tr")];
  const icon = document.querySelector("dialog.transfer-details .transfer-details__table-icon--active");
  const animations = icon ? icon.getAnimations() : [];
  return {
    rowCount: rows.length,
    survivingRows: rows.filter((row) => row.__quickthornRowMark === "marked").length,
    iconSurvived: !!icon && icon.__quickthornSpinnerMark === "marked",
    animating: animations.length > 0,
    animationName: icon ? getComputedStyle(icon).animationName : "",
    currentTime: animations.length > 0 ? animations[0].currentTime : null,
    activePath: (icon?.closest("tr")?.cells?.[0]?.textContent ?? "").trim(),
  };
})()`;

/** The Overall block's byte text — it changes on every authoritative refresh. */
const OVERALL_TEXT = `(() => {
  const block = document.querySelector('dialog.transfer-details .transfer-details__block[aria-label="Overall progress"]');
  return block ? (block.textContent ?? "").trim() : "";
})()`;

interface FooterButton {
  label: string | null;
  action: string | null;
  display: string;
  button: { x: number; y: number; w: number; h: number; cx: number; cy: number; right: number; bottom: number };
  icon: { x: number; y: number; w: number; h: number; cx: number; cy: number; right: number; bottom: number } | null;
}

const FOOTER_PROBE = `(() => {
  const box = (el) => {
    if (!el) return null;
    const r = el.getBoundingClientRect();
    return { x: r.x, y: r.y, w: r.width, h: r.height, cx: r.x + r.width / 2, cy: r.y + r.height / 2, right: r.right, bottom: r.bottom };
  };
  return [...document.querySelectorAll("dialog.transfer-details .transfer-details__footer-actions .shell-overlay__btn")].map((el) => ({
    label: el.getAttribute("aria-label"),
    action: el.getAttribute("data-action"),
    display: getComputedStyle(el).display,
    button: box(el),
    icon: box(el.querySelector("svg")),
  }));
})()`;

async function overallText(page: Page): Promise<string> {
  return (await page.evaluate(OVERALL_TEXT)) as string;
}

let desktop: RunningDesktop | undefined;
let fixture: OperationsFixture | undefined;

test.beforeAll(async () => {
  test.setTimeout(180_000);
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
  fixture = await createOperationsFixture({ speedLimit: SPEED_LIMIT });
  await writeBigFiles(fixture.sourceDir);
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

test.describe("transfer details — the spinner keeps turning and the footer glyphs sit centred", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("the in-progress row survives authoritative refreshes and the Pause glyph is centred", async ({
    tauriPage,
  }) => {
    test.setTimeout(360_000);
    if (!desktop || !fixture) throw new Error("operations fixture did not start");
    const page = await waitForMainWindow(tauriPage);
    await openSourceAndDest(page, fixture);

    await selectNames(page, [BIG_DIR_NAME]);
    await startCopy(page);
    await waitForActivity(page, "single");
    await page.locator('.activity-row__control[data-action="details"]').click();
    await expect(detailsDialog(page)).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await detailsDialog(page).locator(".transfer-details__disclosure").click();

    // Wait until the Files table really is showing an animating in-progress
    // row, then mark it.
    let marked: {
      error?: string;
      animationName?: string;
      currentTime?: number;
      rowCount?: number;
      activePath?: string;
    } = {};
    await expect(async () => {
      marked = (await page.evaluate(MARK_SPINNER)) as typeof marked;
      expect(marked.error, `${marked.error}`).toBeUndefined();
    }).toPass({ timeout: COPY_TIMEOUT_MS, intervals: [200, 400] });
    expect(marked.animationName, "the in-progress row icon must carry a real spin animation").not.toBe(
      "none",
    );
    expect(marked.rowCount, "the Files table listed no rows to keep").toBeGreaterThan(0);

    // Two authoritative refreshes, observed rather than assumed: the Overall
    // block's text is recomputed from each one.
    const before = await overallText(page);
    expect(before.length, "the dialog reported no overall progress").toBeGreaterThan(0);
    let seen = before;
    for (let refresh = 0; refresh < 2; refresh += 1) {
      const previous = seen;
      await expect(async () => {
        seen = await overallText(page);
        expect(seen, "no authoritative refresh landed").not.toBe(previous);
      }).toPass({ timeout: COPY_TIMEOUT_MS, intervals: [100, 250] });
    }

    const after = (await page.evaluate(READ_SPINNER)) as {
      rowCount: number;
      survivingRows: number;
      iconSurvived: boolean;
      animating: boolean;
      animationName: string;
      currentTime: number | null;
      activePath: string;
    };
    expect(
      after.survivingRows,
      `the Files table rows were destroyed and rebuilt by an authoritative refresh — ${after.survivingRows} of ${marked.rowCount} kept`,
    ).toBe(marked.rowCount);
    expect(
      after.activePath,
      "the engine moved to a different file mid-measurement, so identity cannot be compared",
    ).toBe(marked.activePath);
    expect(
      after.iconSurvived,
      "the in-progress row icon was destroyed and rebuilt, so its spin restarted from zero",
    ).toBe(true);
    expect(after.animating, "the in-progress row icon stopped animating").toBe(true);
    expect(after.animationName, "the spin animation must survive the refresh").toBe(marked.animationName);
    expect(
      after.currentTime,
      `the spin clock restarted instead of advancing (${marked.currentTime} → ${after.currentTime})`,
    ).toBeGreaterThan(marked.currentTime!);

    // The footer's glyphs: centred inside their button, not dropped onto the
    // text baseline. Both numbers are measured from this run.
    const footer = (await page.evaluate(FOOTER_PROBE)) as FooterButton[];
    expect(footer.length, "the dialog footer lost its actions").toBeGreaterThanOrEqual(3);
    const withGlyph = footer.filter((button) => button.icon !== null);
    expect(
      withGlyph.length,
      `no footer action carries a glyph to align — ${JSON.stringify(footer.map((b) => b.label))}`,
    ).toBeGreaterThan(0);
    for (const button of withGlyph) {
      expect(
        button.display,
        `${button.label}: a plain button box drops its glyph onto the text baseline`,
      ).toMatch(/flex/);
      expect(
        Math.abs(button.icon!.cy - button.button.cy),
        `${button.label}: the glyph is off the button's centre line — ${JSON.stringify(button)}`,
      ).toBeLessThanOrEqual(1);
      expect(button.icon!.y, `${button.label}: the glyph escapes the button box`).toBeGreaterThanOrEqual(
        button.button.y - 1,
      );
      expect(button.icon!.bottom, `${button.label}: the glyph escapes the button box`).toBeLessThanOrEqual(
        button.button.bottom + 1,
      );
    }
  });
});
