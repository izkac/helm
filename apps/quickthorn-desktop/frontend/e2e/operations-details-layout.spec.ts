/**
 * Real-webview layout regression for workspace-operations-redesign task 9.1:
 * the transfer details dialog collapsing to a short strip.
 *
 * Its own spec file, with its own desktop, because the shipped operations
 * specs run one test per shared desktop — a second test in the same file
 * intermittently fails to re-attach to `/tmp/quickthorn-playwright.sock`.
 *
 * jsdom lays nothing out and a source-text assertion cannot see this class of
 * bug (one demanded the very `max-height` that caused it), so every number
 * here is measured from the live WebKitGTK view and every expectation is
 * derived from that measurement.
 *
 * Runtime caller: Playwright -> packaged quickthorn-desktop -> queue store -> engine.
 */
import { resolve } from "node:path";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  ASSERT_TIMEOUT_MS,
  ATTACH_TIMEOUT_MS,
  CHILD_ENV,
  createOperationsFixture,
  detailsDialog,
  dismissConflict,
  openSourceAndDest,
  parkCopyOf,
  resizeDesktopWindow,
  waitForMainWindow,
  type OperationsFixture,
} from "./helpers/operations.ts";

let desktop: RunningDesktop | undefined;
let fixture: OperationsFixture | undefined;

test.beforeAll(async () => {
  test.setTimeout(180_000);
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
  fixture = await createOperationsFixture({ withLongName: true });
  desktop = await startDesktopWithFixture(fixture, ATTACH_TIMEOUT_MS, CHILD_ENV);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
});

interface Box {
  top: number;
  right: number;
  bottom: number;
  left: number;
  width: number;
  height: number;
}

interface DetailsGeometry {
  error?: string;
  viewport: { width: number; height: number };
  dialog: Box & { maxHeight: number };
  header: Box;
  footer: Box;
  body: Box & {
    clientHeight: number;
    scrollHeight: number;
    clientWidth: number;
    scrollWidth: number;
    paddingTop: number;
    paddingBottom: number;
    maxHeight: string;
  };
  regions: Record<string, Box | null>;
  footerButtons: Array<Box & { label: string | null }>;
  routeRows: Array<{ path: Box; text: string; copy: Box }>;
  documentScrollWidth: number;
}

/**
 * Live geometry of the open details dialog from the real webview. Each region
 * is scrolled into view before it is measured, so "laid out" means reachable,
 * not merely present in the DOM.
 */
const DETAILS_GEOMETRY_PROBE = `(() => {
  const dialog = document.querySelector("dialog.transfer-details");
  if (!dialog) return { error: "no open transfer-details dialog" };
  const box = (el) => {
    const r = el.getBoundingClientRect();
    return { top: r.top, right: r.right, bottom: r.bottom, left: r.left, width: r.width, height: r.height };
  };
  const body = dialog.querySelector(".transfer-details__body");
  const header = dialog.querySelector(".transfer-details__header");
  const footer = dialog.querySelector(".transfer-details__footer");
  if (!body || !header || !footer) return { error: "dialog chrome missing" };
  const bodyStyle = getComputedStyle(body);
  const dialogStyle = getComputedStyle(dialog);
  const selectors = [
    ["header", ".transfer-details__header"],
    ["route", ".transfer-details__route"],
    ["overall", '.transfer-details__block[aria-label="Overall progress"]'],
    ["currentFile", '.transfer-details__block[aria-label="Current file"], .transfer-details__block[aria-label="Files processed"]'],
    ["tabs", ".transfer-details__tabs-block"],
  ];
  const regions = {};
  for (const [name, selector] of selectors) {
    const el = dialog.querySelector(selector);
    if (!el) { regions[name] = null; continue; }
    el.scrollIntoView({ block: "nearest" });
    regions[name] = box(el);
  }
  body.scrollTop = 0;
  return {
    viewport: { width: window.innerWidth, height: window.innerHeight },
    dialog: { ...box(dialog), maxHeight: parseFloat(dialogStyle.maxHeight) },
    header: box(header),
    footer: box(footer),
    body: {
      ...box(body),
      clientHeight: body.clientHeight,
      scrollHeight: body.scrollHeight,
      clientWidth: body.clientWidth,
      scrollWidth: body.scrollWidth,
      paddingTop: parseFloat(bodyStyle.paddingTop),
      paddingBottom: parseFloat(bodyStyle.paddingBottom),
      maxHeight: bodyStyle.maxHeight,
    },
    regions,
    footerButtons: [...dialog.querySelectorAll(".transfer-details__footer-actions .shell-overlay__btn")].map(
      (el) => ({ label: el.getAttribute("aria-label") ?? el.firstChild.textContent.trim(), ...box(el) }),
    ),
    routeRows: [...dialog.querySelectorAll(".transfer-details__route-row")].map((rowEl) => ({
      path: box(rowEl.querySelector(".transfer-details__route-path")),
      text: (rowEl.querySelector(".transfer-details__route-path").textContent ?? "").trim(),
      copy: box(rowEl.querySelector(".transfer-details__copy")),
    })),
    documentScrollWidth: document.documentElement.scrollWidth,
  };
})()`;

/** True when two laid-out boxes share any area — the spec's "long paths SHALL
 * not overlap actions", checked as real intersection so it holds whether the
 * Copy path button sits beside the path (>=1024px) or stacks under it. */
function overlaps(a: Box, b: Box): boolean {
  return a.left < b.right - 1 && b.left < a.right - 1 && a.top < b.bottom - 1 && b.top < a.bottom - 1;
}

function assertDetailsLaidOut(geometry: DetailsGeometry, at: string): void {
  expect(geometry.error, `${at}: ${geometry.error}`).toBeUndefined();
  const dialog = geometry.dialog;
  expect(dialog.height, `${at}: dialog has no height`).toBeGreaterThan(0);
  expect(dialog.top, `${at}: dialog starts above the window`).toBeGreaterThanOrEqual(-1);
  expect(dialog.bottom, `${at}: dialog runs past the window`).toBeLessThanOrEqual(
    geometry.viewport.height + 1,
  );

  // A copy that waits for an answer moves no file, so it has no current-file
  // region. The other four OPERATIONS.md regions lay out and, once scrolled
  // to, sit inside the dialog rather than spilling out of a collapsed scroll box.
  expect(geometry.regions.currentFile, `${at}: a waiting copy names no current file`).toBeNull();
  for (const name of ["header", "route", "overall", "tabs"]) {
    const region = geometry.regions[name];
    expect(region, `${at}: region ${name} is missing from the dialog`).not.toBeNull();
    expect(region!.height, `${at}: region ${name} laid out at zero height`).toBeGreaterThan(0);
    expect(region!.width, `${at}: region ${name} laid out at zero width`).toBeGreaterThan(0);
    expect(region!.top, `${at}: region ${name} sits above the dialog`).toBeGreaterThanOrEqual(
      dialog.top - 1,
    );
    expect(region!.bottom, `${at}: region ${name} spills below the dialog`).toBeLessThanOrEqual(
      dialog.bottom + 1,
    );
  }

  // The scroll box must take the room the flex column can actually give it:
  // whichever is smaller of the content it has to show and the budget the
  // dialog's own height cap leaves after header and footer. Both sides are
  // measured here; neither is a constant.
  const budget = dialog.maxHeight - geometry.header.height - geometry.footer.height;
  const deserved = Math.min(geometry.body.scrollHeight, budget);
  expect(
    geometry.body.clientHeight,
    `${at}: body collapsed to ${geometry.body.clientHeight}px of a deserved ${deserved}px — ${JSON.stringify(geometry.body)}`,
  ).toBeGreaterThanOrEqual(deserved - 1);
  expect(
    geometry.body.clientHeight - geometry.body.paddingTop - geometry.body.paddingBottom,
    `${at}: body content box collapsed to padding only`,
  ).toBeGreaterThan(0);

  // Footer actions stay reachable inside both the dialog and the window.
  const footerLabels = geometry.footerButtons.map((button) => button.label);
  expect(footerLabels, `${at}: footer must keep Cancel operation`).toContain("Cancel operation");
  expect(footerLabels, `${at}: footer must keep Hide`).toContain("Hide");
  expect(geometry.footerButtons.length, `${at}: footer lost its middle action`).toBeGreaterThanOrEqual(3);
  for (const button of geometry.footerButtons) {
    expect(button.width, `${at}: footer ${button.label} has no width`).toBeGreaterThan(0);
    expect(button.height, `${at}: footer ${button.label} has no height`).toBeGreaterThan(0);
    expect(button.top, `${at}: footer ${button.label} above the window`).toBeGreaterThanOrEqual(-1);
    expect(button.bottom, `${at}: footer ${button.label} below the window`).toBeLessThanOrEqual(
      geometry.viewport.height + 1,
    );
    expect(button.left, `${at}: footer ${button.label} left of the dialog`).toBeGreaterThanOrEqual(
      dialog.left - 1,
    );
    expect(button.right, `${at}: footer ${button.label} clipped at the dialog edge`).toBeLessThanOrEqual(
      dialog.right + 1,
    );
  }

  // Copy path controls survive long paths: never clipped by the dialog edge,
  // never overlapped by the path text beside them.
  expect(geometry.routeRows.length, `${at}: route rows missing`).toBeGreaterThan(0);
  for (const routeRow of geometry.routeRows) {
    expect(routeRow.text.length, `${at}: route row has no path text`).toBeGreaterThan(0);
    expect(routeRow.copy.width, `${at}: Copy path collapsed for ${routeRow.text}`).toBeGreaterThan(0);
    expect(
      routeRow.copy.right,
      `${at}: Copy path clipped at the dialog edge for ${routeRow.text}`,
    ).toBeLessThanOrEqual(dialog.right + 1);
    expect(
      overlaps(routeRow.path, routeRow.copy),
      `${at}: path text overlaps its Copy path button for ${routeRow.text} — ${JSON.stringify(routeRow)}`,
    ).toBe(false);
  }

  // Nothing forces sideways scrolling, in the scroll box or the document.
  expect(geometry.body.scrollWidth, `${at}: dialog body scrolls sideways`).toBeLessThanOrEqual(
    geometry.body.clientWidth + 1,
  );
  expect(geometry.documentScrollWidth, `${at}: document scrolls sideways`).toBeLessThanOrEqual(
    geometry.viewport.width + 1,
  );
}

test.describe("transfer details dialog — laid-out regions at the supported viewports", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("lays out every region at both supported viewports", async ({ tauriPage }) => {
    test.setTimeout(240_000);
    if (!desktop || !fixture) throw new Error("operations fixture did not start");
    const page = await waitForMainWindow(tauriPage);
    await openSourceAndDest(page, fixture);

    // Park a copy of the long-named file: a real held job, and a route whose
    // From path is long enough to press on the Copy path control the user saw
    // clipped at the dialog's right edge.
    await parkCopyOf(
      page,
      fixture,
      [fixture.longName],
      fixture.longName,
      Buffer.from("occupied-by-destination-long\n", "utf8"),
    );
    await dismissConflict(page);
    await page.locator('.activity-row__control[data-action="details"]').click();
    await expect(detailsDialog(page)).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await detailsDialog(page).locator(".transfer-details__disclosure").click();

    for (const [width, height] of [
      [1280, 800],
      [1024, 768],
    ] as const) {
      expect(
        await resizeDesktopWindow(page, desktop.process.pid, width, height),
        `the window manager could not size the window to ${width}x${height}`,
      ).toBe(true);
      const geometry = (await page.evaluate(DETAILS_GEOMETRY_PROBE)) as DetailsGeometry;
      console.log(`details geometry @ ${width}x${height}: ${JSON.stringify(geometry)}`);
      assertDetailsLaidOut(geometry, `${width}x${height}`);
    }
  });
});
