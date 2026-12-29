/**
 * `pane-mouse-actions` 3.4: native wheel/arrow/Home/End/PageUp/PageDown and
 * real window resize at 1280x800 and 1024x640 — current-row visibility, page
 * capacity recompute, manual-scroll independence, and bounded window
 * requests, including a small text-scaled (compact-density) layout.
 *
 * Modeled on `pane-operation-reconciliation-native.spec.ts`: real XTest input
 * only, DOM reads only to observe. Groups 1–2 already implement this
 * behavior; this spec proves it through the real webview.
 */
import { mkdir, writeFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import type { TauriPage } from "@srsholmes/tauri-playwright";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  createEmptyListingFixture,
  createSixFileListingFixture,
  createTenThousandFileListingFixture,
  type SmokeFixture,
} from "./helpers/fixture.ts";
import { nativeKeyInput, nativeWheelInput } from "./helpers/nativeInput.ts";
import { resizeDesktopWindow, waitForMainWindow } from "./helpers/operations.ts";

const evidence = fileURLToPath(
  new URL("../../../../docs/reports/pane-audit-2026-09-09/verification/pane-mouse-actions/", import.meta.url),
);

let desktop: RunningDesktop | undefined;
let page: TauriPage | undefined;
let stages: unknown[] = [];

function join(...parts: string[]): string {
  return parts.join("/").replace(/\/{2,}/g, "/");
}

/** Sanitize a test title for use as a filename (titles may contain `/`). */
function evidenceName(title: string): string {
  // Slug, not the raw title: evidence is committed, and `:` (plus `,` and
  // spaces) is invalid or awkward in Windows paths, which would break checkout
  // of this repo on the platform it also ships to.
  return title
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
}

/**
 * Build the fixture a test's title names, then launch the desktop on it —
 * BEFORE the test body (and its `tauriPage` fixture, which independently
 * waits on the same control socket) resolves. Starting the desktop from
 * inside the test body itself is too late: Playwright resolves `tauriPage`
 * before running the test function, so its own socket wait would already be
 * racing against a desktop that has not been spawned yet.
 */
async function launchForTitle(title: string): Promise<SmokeFixture> {
  const fixture = title.startsWith("six-file fixture")
    ? await createSixFileListingFixture()
    : title.startsWith("empty fixture")
      ? await createEmptyListingFixture()
      : await createTenThousandFileListingFixture();
  if (title.startsWith("compact-density")) {
    // "Density is selectable" (desktop-config-ui spec): `[ui] density =
    // "compact"` is the shipped small/dense row setting — write it into the
    // fixture's isolated settings store before launch.
    await writeFile(
      fixture.settingsFile,
      'version = 1\n[ui]\ntheme = "dark"\nfirst_run_seen = true\ndensity = "compact"\n',
      "utf8",
    );
  }
  desktop = await startDesktopWithFixture(fixture, 60_000, { WEBKIT_DISABLE_DMABUF_RENDERER: "1" });
  return fixture;
}

async function geometry(side: "left" | "right") {
  const raw = (await page!.evaluate(`JSON.stringify((() => {
    const scroller = document.querySelector('[data-testid="pane-${side}-rows"]');
    if (!(scroller instanceof HTMLElement)) throw new Error("scroller missing");
    const cursorRow = scroller.querySelector(".row--cursor");
    const firstRow = scroller.querySelector(".row");
    const scrollerRect = scroller.getBoundingClientRect();
    return {
      cursorPosition: cursorRow ? Number(cursorRow.getAttribute("aria-posinset")) : null,
      total: cursorRow ? Number(cursorRow.getAttribute("aria-setsize")) : (firstRow ? Number(firstRow.getAttribute("aria-setsize")) : 0),
      rowHeight: (cursorRow ?? firstRow)?.getBoundingClientRect().height ?? 0,
      viewportHeight: scroller.clientHeight,
      scrollTop: scroller.scrollTop,
      scrollHeight: scroller.scrollHeight,
      renderedRows: scroller.querySelectorAll(".row").length,
      cursorVisible: cursorRow
        ? (() => {
            const r = cursorRow.getBoundingClientRect();
            return r.top >= scrollerRect.top - 0.5 && r.bottom <= scrollerRect.bottom + 0.5;
          })()
        : null,
    };
  })())`)) as string;
  const parsed = JSON.parse(raw) as {
    cursorPosition: number | null;
    total: number;
    rowHeight: number;
    viewportHeight: number;
    scrollTop: number;
    scrollHeight: number;
    renderedRows: number;
    cursorVisible: boolean | null;
  };
  return { ...parsed, cursorIndex: parsed.cursorPosition == null ? null : parsed.cursorPosition - 1 };
}

type Geometry = Awaited<ReturnType<typeof geometry>>;

/** `geometry()`, but waits for the cursor to actually be visible first — a
 * settled cursor INDEX can still be one paint behind a settled scrollTop. */
async function settledGeometry(side: "left" | "right"): Promise<Geometry> {
  let latest: Geometry | undefined;
  await expect
    .poll(
      async () => {
        latest = await geometry(side);
        return latest.cursorVisible ?? true; // no cursor at all: nothing to wait for
      },
      { timeout: 10_000 },
    )
    .toBe(true);
  return latest!;
}

async function capacity(side: "left" | "right"): Promise<number> {
  const g = await geometry(side);
  expect(g.rowHeight, "row height must be measurable to derive capacity").toBeGreaterThan(0);
  return Math.ceil(g.viewportHeight / g.rowHeight);
}

async function activeSide(): Promise<"left" | "right"> {
  const side = await page!.getAttribute('.pane[data-active="true"]', "data-side");
  expect(side).toMatch(/^(left|right)$/);
  return side as "left" | "right";
}

async function resize(width: number, height: number) {
  const ok = await resizeDesktopWindow(page!, desktop!.process.pid!, width, height);
  expect(ok, `window resize to ${width}x${height} must succeed`).toBe(true);
}

async function capture(label: string) {
  const screenshot = `${evidenceName(test.info().title)}-${label}.png`;
  await page!.screenshot({ path: join(evidence, screenshot), fullPage: true });
  const side = await activeSide();
  stages.push({ label, screenshot, active: side, geometry: await geometry(side) });
}

test.describe("native viewport resize, wheel and paging", () => {
  test.use({ mode: "tauri" });
  test.beforeEach(async () => {
    test.setTimeout(180_000);
    if (!process.env.QUICKTHORN_DESKTOP_BIN || !process.env.DISPLAY) {
      throw new Error("Select the exact e2e binary and an isolated DISPLAY");
    }
    await mkdir(evidence, { recursive: true });
    await launchForTitle(test.info().title);
  });

  test.afterEach(async () => {
    if (page) await capture(test.info().status === "passed" ? "final" : "failure");
    await writeFile(
      join(evidence, `${evidenceName(test.info().title)}.json`),
      JSON.stringify(
        { status: test.info().status, errors: test.info().errors, stages, display: process.env.DISPLAY, binary: desktop?.binary, date: new Date().toISOString() },
        null,
        2,
      ),
    );
    if (desktop) await stopDesktop(desktop.process);
    desktop = undefined;
    page = undefined;
    stages = [];
  });

  test("10,000-file fixture: End stays visible across resize, and PageUp uses the new capacity", async ({
    tauriPage,
  }) => {
    const fixture = desktop!.fixture;
    page = await waitForMainWindow(tauriPage);
    await resize(1280, 800);
    const side = await activeSide();

    await nativeKeyInput({ key: "End" });
    await expect
      .poll(async () => (await geometry(side)).cursorIndex)
      .toBe(fixture.entryNames.length - 1);
    // A settled cursor index can still be one paint behind a settled
    // scrollTop — poll visibility too rather than reading geometry once.
    await expect
      .poll(async () => (await geometry(side)).cursorVisible, {
        timeout: 10_000,
      })
      .toBe(true);
    let g = await geometry(side);
    const oldCapacity = await capacity(side);
    await capture("end-at-1280x800");

    await resize(1024, 640);
    g = await geometry(side);
    expect(g.cursorIndex).toBe(fixture.entryNames.length - 1);
    await expect
      .poll(async () => (await geometry(side)).cursorVisible, {
        timeout: 10_000,
      })
      .toBe(true);
    const newCapacity = await capacity(side);
    expect(newCapacity, "shrinking the window must shrink measured capacity").toBeLessThan(oldCapacity);
    await capture("end-still-visible-at-1024x640");

    const before = (await geometry(side)).cursorIndex!;
    await nativeKeyInput({ key: "Prior" });
    await expect.poll(async () => (await geometry(side)).cursorIndex).not.toBe(before);
    const after = (await geometry(side)).cursorIndex!;
    const jump = before - after;
    expect(jump, "PageUp must move upward").toBeGreaterThan(0);
    expect(
      Math.abs(jump - newCapacity),
      `PageUp's jump (${jump}) must track the NEW capacity (${newCapacity}), not the old one (${oldCapacity})`,
    ).toBeLessThanOrEqual(2);
    expect(Math.abs(jump - oldCapacity)).toBeGreaterThan(2);
    await expect
      .poll(async () => (await geometry(side)).cursorVisible, {
        timeout: 10_000,
      })
      .toBe(true);
    await capture("pageup-after-resize");
  });

  test("wheel-scrolling the inactive pane away from its cursor survives resize independently", async ({
    tauriPage,
  }) => {
    page = await waitForMainWindow(tauriPage);
    await resize(1280, 800);
    const active = await activeSide();
    const inactive = active === "left" ? "right" : "left";

    // A freshly opened tab has no cursor in core (`Tab::new`), so at launch
    // NEITHER pane shows `.row--cursor`. Place the active pane's cursor with a
    // native key first: the scenario is that this row keeps its highlight
    // while the other pane is wheeled and the window is resized. The inactive
    // pane still has no cursor, so its manual scroll position is tracked
    // directly rather than a cursor-visibility flag.
    await nativeKeyInput({ key: "Down" });
    await expect.poll(async () => (await geometry(active)).cursorIndex).not.toBeNull();
    const activeCursor = await settledGeometry(active);
    await capture("active-cursor-placed");

    let inactiveGeometry = await geometry(inactive);
    expect(inactiveGeometry.scrollTop, "the inactive pane starts unscrolled").toBe(0);

    const pointJson = (await page.evaluate(`JSON.stringify((() => {
      const rect = document.querySelector('[data-testid="pane-${inactive}-rows"]').getBoundingClientRect();
      return [rect.left + rect.width / 2, rect.top + rect.height / 2];
    })())`)) as string;
    const parsedPoint = JSON.parse(pointJson) as [number, number];
    const scale = (await page.evaluate("window.devicePixelRatio")) as number;
    await nativeWheelInput({ target: parsedPoint, direction: "down", ticks: 30, scale });

    await expect
      .poll(async () => (await geometry(inactive)).scrollTop, { timeout: 20_000 })
      .toBeGreaterThan(0);
    inactiveGeometry = await geometry(inactive);
    const manualScrollTop = inactiveGeometry.scrollTop;
    expect(
      (await geometry(active)).cursorIndex,
      "wheeling the inactive pane must leave the active pane's cursor row highlighted",
    ).toBe(activeCursor.cursorIndex);
    await capture("wheel-scrolled-inactive-pane");

    await resize(1024, 640);
    const afterResize = await geometry(inactive);
    const maxScrollTop = Math.max(0, afterResize.scrollHeight - afterResize.viewportHeight);
    const expectedClamped = Math.min(manualScrollTop, maxScrollTop);
    expect(
      Math.abs(afterResize.scrollTop - expectedClamped),
      `manual scroll position must be kept, clamped only as needed (had ${manualScrollTop}, max ${maxScrollTop}, now ${afterResize.scrollTop})`,
    ).toBeLessThanOrEqual(afterResize.rowHeight + 1);
    expect(
      afterResize.scrollTop,
      "resize must NOT snap back to 0 (the manually-scrolled-away cursor's row)",
    ).toBeGreaterThan(0);
    await capture("resize-kept-manual-scroll");

    // No click: the active pane's cursor row still carries `.row--cursor`
    // after the other pane was wheeled and the window resized.
    expect(await activeSide(), "scrolling the inactive pane must not steal the active pane").toBe(active);
    const activeAfterResize = await settledGeometry(active);
    expect(
      activeAfterResize.cursorIndex,
      "the active pane's cursor row must keep .row--cursor after inactive-pane wheel and resize",
    ).toBe(activeCursor.cursorIndex);

    // Keyboard focus stayed in the active pane: a native Down moves ITS
    // cursor, and the inactive pane keeps its manual position.
    const inactiveBeforeDown = (await geometry(inactive)).scrollTop;
    await nativeKeyInput({ key: "Down" });
    await expect.poll(async () => (await geometry(active)).cursorIndex).toBe(activeCursor.cursorIndex! + 1);
    expect((await geometry(inactive)).scrollTop, "moving the active cursor must not scroll the inactive pane").toBe(
      inactiveBeforeDown,
    );
    expect(await activeSide(), "scrolling the inactive pane must not steal keyboard focus").toBe(active);
    await capture("active-pane-unchanged");
  });

  for (const kind of ["six-file", "empty"] as const) {
    test(`${kind} fixture: resize then paging keeps the cursor valid and the window bounded`, async ({
      tauriPage,
    }) => {
      const fixture = desktop!.fixture;
      page = await waitForMainWindow(tauriPage);
      await resize(1280, 800);
      const side = await activeSide();

      for (const [w, h] of [[1280, 800], [1024, 640]] as const) {
        await resize(w, h);
        for (const key of ["Prior", "Next", "Home", "End"]) {
          await nativeKeyInput({ key });
          const g = await settledGeometry(side);
          if (fixture.entryNames.length === 0) {
            expect(g.cursorIndex, `${key} at ${w}x${h} on an empty listing must have no cursor`).toBeNull();
          } else {
            expect(g.cursorIndex, `${key} at ${w}x${h} must keep a valid cursor`).toBeGreaterThanOrEqual(0);
            expect(g.cursorIndex).toBeLessThan(fixture.entryNames.length);
            expect(g.cursorVisible, `${key} at ${w}x${h} must land on a visible row`).toBe(true);
          }
          // Bounded window request: rendered rows must track the small
          // fixture/viewport, never the raw total or an unbounded fetch.
          expect(
            g.renderedRows,
            `${key} at ${w}x${h} must not render more rows than the fixture plus overscan`,
          ).toBeLessThanOrEqual(fixture.entryNames.length + 20);
          stages.push({ label: `${kind}-${w}x${h}-${key}`, geometry: g });
        }
      }
      await capture("done");
    });
  }

  test("arrows, Home/End and PageUp/PageDown at both sizes record visibility and active pane", async ({
    tauriPage,
  }) => {
    page = await waitForMainWindow(tauriPage);
    const side = await activeSide();

    for (const [w, h] of [[1280, 800], [1024, 640]] as const) {
      await resize(w, h);
      for (const key of ["Down", "Down", "Up", "End", "Prior", "Next", "Home"]) {
        await nativeKeyInput({ key });
        const g = await settledGeometry(side);
        expect(g.cursorIndex).not.toBeNull();
        expect(g.cursorVisible, `${key} at ${w}x${h} must leave the cursor visible`).toBe(true);
        expect(await activeSide(), `${key} must not change the active pane`).toBe(side);
        stages.push({ label: `${w}x${h}-${key}`, geometry: g, active: side });
      }
    }
    await capture("recorded");
  });

  test("compact-density (small text-scaled) layout: End stays visible across resize at 1024x640", async ({
    tauriPage,
  }) => {
    const fixture = desktop!.fixture;
    page = await waitForMainWindow(tauriPage);
    await resize(1280, 800);
    const side = await activeSide();
    // Compare against the shipped stylesheet, not a typed number: the default
    // grid is the one rule declaring `--row-height` outside a `data-density`
    // override (the bundler merges the base `:root` token block into a
    // selector list, so it is found by what it declares), and compact is the
    // `data-density="compact"` override the settings file selected.
    const density = JSON.parse((await page.evaluate(`JSON.stringify((() => {
      const defaults = [];
      for (const sheet of Array.from(document.styleSheets)) {
        for (const rule of Array.from(sheet.cssRules)) {
          const value = rule.style ? rule.style.getPropertyValue('--row-height').trim() : '';
          if (value && !String(rule.selectorText).includes('data-density')) defaults.push(parseFloat(value));
        }
      }
      return {
        attribute: document.documentElement.getAttribute('data-density'),
        token: parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--row-height')),
        defaults,
      };
    })())`)) as string) as { attribute: string | null; token: number; defaults: number[] };
    expect(density.attribute, "the settings file must select compact density").toBe("compact");
    expect(density.defaults, "exactly one base rule must define the default row grid").toHaveLength(1);
    const defaultRowHeight = density.defaults[0]!;
    const compactGeometry = await geometry(side);
    expect(compactGeometry.rowHeight, "rows must render at the live compact token").toBe(density.token);
    expect(
      compactGeometry.rowHeight,
      `compact density must render a shorter row than the ${defaultRowHeight}px default grid`,
    ).toBeLessThan(defaultRowHeight);

    await nativeKeyInput({ key: "End" });
    await expect
      .poll(async () => (await geometry(side)).cursorIndex)
      .toBe(fixture.entryNames.length - 1);
    await settledGeometry(side);
    await capture("compact-end-at-1280x800");

    await resize(1024, 640);
    const g = await settledGeometry(side);
    expect(g.cursorIndex).toBe(fixture.entryNames.length - 1);
    await capture("compact-end-still-visible-at-1024x640");
  });
});
