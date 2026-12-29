import { rm, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { createSmokeFixture, type SmokeFixture } from "./helpers/fixture.ts";
import { expect, test } from "./fixtures.ts";

const ASSERT_TIMEOUT_MS = 20_000;
const SAFE_ROWS = 1;

let desktop: RunningDesktop | undefined;
let fixture: SmokeFixture | undefined;

test.beforeAll(async () => {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");

  fixture = await createSmokeFixture();
  const addedNames = Array.from({ length: 240 }, (_, index) =>
    `scroll-margin-${String(index).padStart(3, "0")}.txt`
  );
  for (const name of addedNames) {
    await writeFile(join(fixture.root, name), `${name}\n`, "utf8");
  }
  fixture.entryNames.push(...addedNames);

  desktop = await startDesktopWithFixture(fixture);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
  if (fixture) await rm(fixture.isolation, { recursive: true, force: true });
  desktop = undefined;
  fixture = undefined;
});

test.describe("cursor scroll margin in the real WebKit product", () => {
  test.use({ mode: "tauri" });

  test("rapid Arrow bursts follow the cursor by at most one row and reverse naturally", async ({
    tauriPage,
  }) => {
    test.setTimeout(120_000);
    if (!desktop || !fixture) throw new Error("quickthorn-desktop fixture did not start");

    const page = await tauriPage.waitForWindow((window) => window.label === "main" || window.visible, {
      timeout: 30_000,
    });
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    const activeSide = await page.getAttribute('.pane[data-active="true"]', "data-side");
    expect(activeSide, "exactly one pane must own keyboard navigation").toMatch(/^(left|right)$/);
    const scroller = page.getByTestId(`pane-${activeSide}-rows`);
    const cursor = scroller.locator(".row--cursor");
    const firstRow = scroller.locator(".row").first();
    await expect(firstRow, "the large fixture must render its first row").toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await firstRow.click();
    await expect(cursor, "the active pane must project the core cursor").toHaveCount(1, {
      timeout: ASSERT_TIMEOUT_MS,
    });

    type Geometry = {
      cursorIndex: number;
      rowHeight: number;
      viewportHeight: number;
      scrollTop: number;
      total: number;
    };
    const geometry = async (): Promise<Geometry> => {
      const measured = await scroller.evaluate((element) => {
        const cursorRow = element.querySelector(".row--cursor");
        if (!(element instanceof HTMLElement) || !(cursorRow instanceof HTMLElement)) {
          throw new Error("active pane scroller or cursor row is missing");
        }
        return {
          cursorPosition: Number(cursorRow.getAttribute("aria-posinset")),
          rowHeight: cursorRow.getBoundingClientRect().height,
          viewportHeight: element.clientHeight,
          scrollTop: element.scrollTop,
          total: Number(cursorRow.getAttribute("aria-setsize")),
        };
      });
      expect(measured.cursorPosition).toBeGreaterThan(0);
      expect(measured.rowHeight).toBeGreaterThan(0);
      expect(measured.viewportHeight).toBeGreaterThan(measured.rowHeight * (SAFE_ROWS * 2 + 1));
      expect(measured.total).toBeGreaterThan(
        Math.ceil(measured.viewportHeight / measured.rowHeight) + SAFE_ROWS,
      );
      return {
        cursorIndex: measured.cursorPosition - 1,
        rowHeight: measured.rowHeight,
        viewportHeight: measured.viewportHeight,
        scrollTop: measured.scrollTop,
        total: measured.total,
      };
    };
    const settlePaint = async () => {
      await scroller.evaluate(
        () => new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(done))),
      );
    };
    const settleBurstCadence = async () => {
      await scroller.evaluate(
        () => new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(
          () => requestAnimationFrame(() => requestAnimationFrame(done)),
        ))),
      );
    };
    const visualGeometry = async () =>
      scroller.evaluate((element) => {
        const cursorRow = element.querySelector(".row--cursor");
        if (!(element instanceof HTMLElement) || !(cursorRow instanceof HTMLElement)) {
          throw new Error("visual cursor geometry is missing");
        }
        const scrollerRect = element.getBoundingClientRect();
        const cursorRect = cursorRow.getBoundingClientRect();
        const viewportTop = scrollerRect.top + element.clientTop;
        const viewportBottom = viewportTop + element.clientHeight;
        return {
          rowHeight: cursorRect.height,
          gapAbove: cursorRect.top - viewportTop,
          gapBelow: viewportBottom - cursorRect.bottom,
        };
      });
    const pressAndWait = async (key: "ArrowDown" | "ArrowUp", expectedIndex: number) => {
      await page.keyboard.press(key);
      await expect(
        cursor,
        `${key} must land the core cursor at zero-based index ${expectedIndex}`,
      ).toHaveAttribute("aria-posinset", String(expectedIndex + 1), {
        timeout: ASSERT_TIMEOUT_MS,
      });
      await settlePaint();
    };
    type LandingSample = {
      gapAbove: number;
      gapBelow: number;
      position: number;
      rowHeight: number;
      scrollTop: number;
      total: number;
    };
    type LandingRecorderSnapshot = {
      missedAfterPaint: number[];
      retained: number[];
      samples: LandingSample[];
    };
    const startLandingRecorder = async () => {
      await scroller.evaluate((element) => {
        if (!(element instanceof HTMLElement)) throw new Error("cursor recorder scroller is missing");
        type RecorderState = LandingRecorderSnapshot & {
          observer: MutationObserver;
          pending: number;
        };
        type RecorderElement = HTMLElement & { __e2eCursorLandingRecorder?: RecorderState };
        const recorderElement = element as RecorderElement;
        recorderElement.__e2eCursorLandingRecorder?.observer.disconnect();

        const state: RecorderState = {
          missedAfterPaint: [],
          observer: undefined as unknown as MutationObserver,
          pending: 0,
          retained: [],
          samples: [],
        };
        const retain = (activeId: string | null) => {
          if (activeId == null) return;
          const row = document.getElementById(activeId);
          if (!(row instanceof HTMLElement)) {
            throw new Error(`landed cursor option ${activeId} is not mounted`);
          }
          const position = Number(row.getAttribute("aria-posinset"));
          if (!Number.isInteger(position) || position <= 0) {
            throw new Error(`landed cursor option ${activeId} has no aria-posinset`);
          }
          if (state.retained.at(-1) === position) return;
          state.retained.push(position);
          state.pending += 1;
          requestAnimationFrame(() => requestAnimationFrame(() => {
            try {
              if (element.getAttribute("aria-activedescendant") !== activeId) {
                state.missedAfterPaint.push(position);
                return;
              }
              const paintedRow = document.getElementById(activeId);
              if (!(paintedRow instanceof HTMLElement)) {
                state.missedAfterPaint.push(position);
                return;
              }
              const scrollerRect = element.getBoundingClientRect();
              const cursorRect = paintedRow.getBoundingClientRect();
              const viewportTop = scrollerRect.top + element.clientTop;
              const viewportBottom = viewportTop + element.clientHeight;
              state.samples.push({
                gapAbove: cursorRect.top - viewportTop,
                gapBelow: viewportBottom - cursorRect.bottom,
                position,
                rowHeight: cursorRect.height,
                scrollTop: element.scrollTop,
                total: Number(paintedRow.getAttribute("aria-setsize")),
              });
            } finally {
              state.pending -= 1;
            }
          }));
        };
        state.observer = new MutationObserver((records) => {
          const attributeRecords = records.filter(
            (record) => record.attributeName === "aria-activedescendant",
          );
          // For a coalesced A→B→C callback, the second record's old value is B.
          // Retain those intermediate destinations before retaining final C.
          for (let index = 1; index < attributeRecords.length; index += 1) {
            retain(attributeRecords[index]?.oldValue ?? null);
          }
          retain(element.getAttribute("aria-activedescendant"));
        });
        state.observer.observe(element, {
          attributeFilter: ["aria-activedescendant"],
          attributeOldValue: true,
          attributes: true,
        });
        recorderElement.__e2eCursorLandingRecorder = state;
      });
    };
    const stopLandingRecorder = async (): Promise<LandingRecorderSnapshot> =>
      scroller.evaluate((element) => {
        type RecorderState = LandingRecorderSnapshot & {
          observer: MutationObserver;
          pending: number;
        };
        type RecorderElement = HTMLElement & { __e2eCursorLandingRecorder?: RecorderState };
        const state = (element as RecorderElement).__e2eCursorLandingRecorder;
        if (state == null) throw new Error("cursor landing recorder was not started");
        state.observer.disconnect();
        if (state.pending !== 0) {
          throw new Error(`cursor landing recorder still has ${state.pending} paint samples pending`);
        }
        return {
          missedAfterPaint: [...state.missedAfterPaint],
          retained: [...state.retained],
          samples: state.samples.map((sample) => ({ ...sample })),
        };
      });
    const runBurst = async (
      key: "ArrowDown" | "ArrowUp",
      start: Geometry,
      moveCount: number,
      reversed: boolean,
    ): Promise<Geometry> => {
      const delta = key === "ArrowDown" ? 1 : -1;
      const expectedPositions = Array.from(
        { length: moveCount },
        (_, index) => start.cursorIndex + delta * (index + 1) + 1,
      );
      await startLandingRecorder();
      // Queue the burst from the keyboard at paint cadence. This is fast
      // repeated input and never waits for a core cursor round trip, while
      // still giving each landed projection a chance to be painted.
      for (let step = 0; step < moveCount; step += 1) {
        await page.keyboard.press(key);
        await settleBurstCadence();
      }
      const expectedFinalPosition = expectedPositions.at(-1);
      if (expectedFinalPosition == null) throw new Error("cursor burst must contain a move");
      await expect(cursor, `${key} burst must land its final core cursor`).toHaveAttribute(
        "aria-posinset",
        String(expectedFinalPosition),
        { timeout: ASSERT_TIMEOUT_MS },
      );
      await settlePaint();
      const recorded = await stopLandingRecorder();
      expect(recorded.retained, `${key} recorder must retain every distinct landing`).toEqual(
        expectedPositions,
      );
      expect(
        recorded.missedAfterPaint,
        `${key} landings must remain current long enough to sample after paint`,
      ).toEqual([]);
      expect(recorded.samples.map((sample) => sample.position)).toEqual(expectedPositions);
      let previousScrollTop = start.scrollTop;
      let followedCursor = false;
      for (const [index, sample] of recorded.samples.entries()) {
        const sampleTolerance = sample.rowHeight / 100;
        expect(sample.position).toBeGreaterThan(SAFE_ROWS);
        expect(sample.position).toBeLessThanOrEqual(sample.total - SAFE_ROWS);
        const scrollDelta = sample.scrollTop - previousScrollTop;
        if (key === "ArrowDown") {
          expect(
            scrollDelta,
            `Down landing ${sample.position} must not move the viewport upward`,
          ).toBeGreaterThanOrEqual(-sampleTolerance);
          expect(
            scrollDelta,
            `Down landing ${sample.position} must not jump more than one row`,
          ).toBeLessThanOrEqual(sample.rowHeight + sampleTolerance);
        } else {
          expect(
            scrollDelta,
            `Up landing ${sample.position} must not move the viewport downward`,
          ).toBeLessThanOrEqual(sampleTolerance);
          expect(
            scrollDelta,
            `Up landing ${sample.position} must not jump more than one row`,
          ).toBeGreaterThanOrEqual(-sample.rowHeight - sampleTolerance);
        }

        const cursorIndex = sample.position - 1;
        const gapBeforeReveal = key === "ArrowDown"
          ? previousScrollTop + start.viewportHeight - (cursorIndex + 1) * sample.rowHeight
          : cursorIndex * sample.rowHeight - previousScrollTop;
        if (gapBeforeReveal >= SAFE_ROWS * sample.rowHeight - sampleTolerance) {
          expect(
            Math.abs(scrollDelta),
            `${key} landing ${sample.position} inside the one-row safe region must not scroll`,
          ).toBeLessThanOrEqual(sampleTolerance);
        }

        const actualGap = key === "ArrowDown" ? sample.gapBelow : sample.gapAbove;
        if (Math.abs(scrollDelta) > sampleTolerance) {
          followedCursor = true;
          expect(
            actualGap,
            `${key} following must leave one full row beside landing ${sample.position}`,
          ).toBeGreaterThanOrEqual(SAFE_ROWS * sample.rowHeight - sampleTolerance);
          expect(
            Math.abs(actualGap - SAFE_ROWS * sample.rowHeight),
            `${key} following must use the minimum one-row boundary`,
          ).toBeLessThanOrEqual(sampleTolerance);
        }
        if (reversed && index === 0) {
          expect(
            Math.abs(scrollDelta),
            `first ${key} landing after reversal must leave scrollTop unchanged`,
          ).toBeLessThanOrEqual(sampleTolerance);
        }
        previousScrollTop = sample.scrollTop;
      }
      expect(followedCursor, `${key} burst must cross its one-row safe edge`).toBe(true);
      console.log(`${key} landed cursor gaps ${JSON.stringify(recorded.samples)}`);
      return geometry();
    };

    const initial = await geometry();
    const tolerance = initial.rowHeight / 100;
    expect(initial.scrollTop).toBeLessThanOrEqual(tolerance);

    const marginPx = SAFE_ROWS * initial.rowHeight;
    const firstDownScrollIndex = Math.floor(
      (initial.scrollTop + initial.viewportHeight - marginPx) / initial.rowHeight,
    );
    expect(firstDownScrollIndex).toBeGreaterThan(initial.cursorIndex);
    expect(firstDownScrollIndex).toBeLessThan(initial.total - SAFE_ROWS);

    for (let index = initial.cursorIndex + 1; index < firstDownScrollIndex; index += 1) {
      await pressAndWait("ArrowDown", index);
    }
    const downSafe = await geometry();
    expect(
      Math.abs(downSafe.scrollTop - initial.scrollTop),
      "scrollTop changed while the cursor remained inside the one-row safe region",
    ).toBeLessThanOrEqual(tolerance);

    await pressAndWait("ArrowDown", firstDownScrollIndex);
    const downTriggered = await geometry();
    const expectedDownScroll =
      (firstDownScrollIndex + 1) * downTriggered.rowHeight +
      SAFE_ROWS * downTriggered.rowHeight -
      downTriggered.viewportHeight;
    expect(
      downTriggered.scrollTop,
      "downward navigation must scroll after crossing the one-row safe edge",
    ).toBeGreaterThan(initial.scrollTop + tolerance);
    expect(Math.abs(downTriggered.scrollTop - expectedDownScroll)).toBeLessThanOrEqual(tolerance);
    expect(
      downTriggered.viewportHeight -
        ((downTriggered.cursorIndex + 1) * downTriggered.rowHeight - downTriggered.scrollTop),
      "the first downward scroll must leave one full row below the cursor",
    ).toBeGreaterThanOrEqual(SAFE_ROWS * downTriggered.rowHeight - tolerance);

    const burstMoves = Math.ceil(downTriggered.viewportHeight / downTriggered.rowHeight)
      + SAFE_ROWS + 2;
    const afterDownBurst = await runBurst("ArrowDown", downTriggered, burstMoves, false);
    const afterUpBurst = await runBurst("ArrowUp", afterDownBurst, burstMoves, true);
    const afterReversedDownBurst = await runBurst("ArrowDown", afterUpBurst, burstMoves, true);

    const rows = scroller.locator(".row");
    const heldStartPosition = Number(await rows.first().getAttribute("aria-posinset"));
    const heldRowCount = await rows.count();
    const visibleWindowRows =
      Math.ceil(afterReversedDownBurst.viewportHeight / afterReversedDownBurst.rowHeight) + 1;
    const manualFirstVisibleIndex = heldStartPosition - 1 + heldRowCount - visibleWindowRows + 1;
    const manualCursorIndex = manualFirstVisibleIndex - (SAFE_ROWS * 2 + 1);
    expect(manualCursorIndex).toBeGreaterThan(afterReversedDownBurst.cursorIndex);
    expect(manualFirstVisibleIndex + visibleWindowRows).toBeLessThan(
      afterReversedDownBurst.total,
    );

    for (
      let index = afterReversedDownBurst.cursorIndex + 1;
      index <= manualCursorIndex;
      index += 1
    ) {
      await pressAndWait("ArrowDown", index);
    }
    const beforeManualScroll = await geometry();
    expect(beforeManualScroll.cursorIndex).toBe(manualCursorIndex);

    const manualTarget = await scroller.evaluate((element) => {
      const renderedRows = Array.from(element.querySelectorAll(".row"));
      const firstRow = renderedRows[0];
      if (!(element instanceof HTMLElement) || !(firstRow instanceof HTMLElement)) {
        throw new Error("manual-scroll target geometry is missing");
      }
      const rowHeight = firstRow.getBoundingClientRect().height;
      const heldStart = Number(firstRow.getAttribute("aria-posinset")) - 1;
      const visibleRows = Math.ceil(element.clientHeight / rowHeight) + 1;
      const firstVisible = heldStart + renderedRows.length - visibleRows + 1;
      return {
        firstVisible,
        heldStart,
        heldRows: renderedRows.length,
        scrollTop: firstVisible * rowHeight,
        maxScrollTop: element.scrollHeight - element.clientHeight,
      };
    });
    expect(manualTarget.heldStart).toBeLessThanOrEqual(beforeManualScroll.cursorIndex);
    expect(manualTarget.heldStart + manualTarget.heldRows).toBeGreaterThan(
      beforeManualScroll.cursorIndex,
    );
    expect(manualTarget.firstVisible - beforeManualScroll.cursorIndex).toBeGreaterThan(
      SAFE_ROWS,
    );
    expect(manualTarget.scrollTop).toBeGreaterThanOrEqual(0);
    expect(manualTarget.scrollTop).toBeLessThanOrEqual(manualTarget.maxScrollTop);

    const manualScrollTop = await scroller.evaluate((element) => {
      const renderedRows = Array.from(element.querySelectorAll(".row"));
      const firstRow = renderedRows[0];
      if (!(element instanceof HTMLElement) || !(firstRow instanceof HTMLElement)) {
        throw new Error("manual-scroll bounded-window probe is missing");
      }
      const initialPosition = firstRow.getAttribute("aria-posinset");
      const observer = new MutationObserver(() => {
        const nextPosition = firstRow.getAttribute("aria-posinset");
        if (nextPosition !== initialPosition) {
          element.dataset.e2eBoundedRefetchPosition = nextPosition ?? "missing";
          observer.disconnect();
        }
      });
      observer.observe(firstRow, { attributes: true, attributeFilter: ["aria-posinset"] });

      const rowHeight = firstRow.getBoundingClientRect().height;
      const heldStart = Number(initialPosition) - 1;
      const visibleRows = Math.ceil(element.clientHeight / rowHeight) + 1;
      const firstVisible = heldStart + renderedRows.length - visibleRows + 1;
      const scrollTop = firstVisible * rowHeight;
      element.scrollTop = scrollTop;
      element.dispatchEvent(new Event("scroll"));
      return scrollTop;
    });
    expect(Math.abs(manualScrollTop - manualTarget.scrollTop)).toBeLessThanOrEqual(tolerance);
    await expect(
      scroller,
      "manual scrolling must force a replacement bounded window before snap-back is checked",
    ).toHaveAttribute("data-e2e-bounded-refetch-position", /\d+/, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await settlePaint();

    const afterManualRefetch = await geometry();
    const refetchedPosition = await scroller.getAttribute("data-e2e-bounded-refetch-position");
    expect(
      afterManualRefetch.cursorIndex,
      "a bounded window refresh must preserve the core cursor index",
    ).toBe(beforeManualScroll.cursorIndex);
    expect(
      Math.abs(afterManualRefetch.scrollTop - manualScrollTop),
      `same-cursor bounded-window refresh must leave manual scrollTop alone ` +
        `(target=${manualScrollTop}, actual=${afterManualRefetch.scrollTop}, ` +
        `cursor=${afterManualRefetch.cursorIndex}, heldStart=${heldStartPosition}, ` +
        `heldRows=${heldRowCount}, refetchedPosition=${refetchedPosition})`,
    ).toBeLessThanOrEqual(tolerance);

    const filter = page.getByTestId(`pane-${activeSide}-quick-filter`);
    await page.keyboard.press("Control+f");
    await expect(filter, "quick-filter command must focus the active pane filter").toBeFocused({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await page.keyboard.type("zzzzzzzzzzzz");
    await expect(filter).toHaveValue("zzzzzzzzzzzz", { timeout: ASSERT_TIMEOUT_MS });
    await expect(page.getByTestId(`pane-${activeSide}-status`)).toHaveText("0 matches", {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect(
      scroller,
      "a committed filter that hides the core cursor must project no active descendant",
    ).not.toHaveAttribute("aria-activedescendant", /.+/, { timeout: ASSERT_TIMEOUT_MS });
    await expect(cursor, "the filtered projection must contain no cursor row").toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });

    await page.keyboard.press("Escape");
    await expect(filter).toHaveValue("", { timeout: ASSERT_TIMEOUT_MS });
    await expect(scroller, "Escape must restore focus after clearing the filter").toBeFocused({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect(
      cursor,
      "clearing the filter must restore the same core-owned cursor index",
    ).toHaveAttribute("aria-posinset", String(beforeManualScroll.cursorIndex + 1), {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await settlePaint();

    const afterFilterClear = await geometry();
    const afterFilterClearVisual = await visualGeometry();
    expect(
      afterFilterClear.scrollTop,
      "restoring the same cursor after an actual null projection must reveal it",
    ).toBeGreaterThan(tolerance);
    expect(
      afterFilterClearVisual.gapBelow,
      `restored cursor must keep one visible row below ` +
        `(gap=${afterFilterClearVisual.gapBelow}, row=${afterFilterClearVisual.rowHeight}, ` +
        `scroll=${afterFilterClear.scrollTop})`,
    ).toBeGreaterThanOrEqual(SAFE_ROWS * afterFilterClearVisual.rowHeight - tolerance);
  });
});
