import { describe, expect, it } from "vitest";

import {
  createPaneSplitterInteraction,
  type SplitterPointerTarget,
} from "./PaneSplitterInteraction";
import {
  DEFAULT_SPLIT_PERCENT,
  KEYBOARD_SPLIT_STEP,
  MAX_SPLIT_PERCENT,
  MIN_SPLIT_PERCENT,
} from "./splitter";

function expectedPointerPercent(clientX: number, left: number, width: number) {
  const percent = Math.round(((clientX - left) / width) * 100);
  return Math.min(MAX_SPLIT_PERCENT, Math.max(MIN_SPLIT_PERCENT, percent));
}

function harness(initialValue = 43) {
  let value = initialValue;
  const previews: number[] = [];
  const completions: number[] = [];
  const captures: number[] = [];
  const releases: number[] = [];
  const captured = new Set<number>();
  const geometry = { left: 137, width: 863 };
  const target: SplitterPointerTarget = {
    parentElement: {
      getBoundingClientRect: () => geometry,
    },
    setPointerCapture(pointerId) {
      captures.push(pointerId);
      captured.add(pointerId);
    },
    hasPointerCapture: (pointerId) => captured.has(pointerId),
    releasePointerCapture(pointerId) {
      releases.push(pointerId);
      captured.delete(pointerId);
    },
  };
  const interaction = createPaneSplitterInteraction({
    getValue: () => value,
    onPreview(percent) {
      value = percent;
      previews.push(percent);
    },
    onComplete: (percent) => completions.push(percent),
  });

  return {
    interaction,
    target,
    geometry,
    previews,
    completions,
    captures,
    releases,
    value: () => value,
  };
}

describe("PaneSplitterInteraction pointer orchestration", () => {
  it("ignores non-left and duplicate starts, captures left, and filters moves", () => {
    const fixture = harness();
    const activePointerId = 719;

    fixture.interaction.onPointerDown({
      button: 2,
      pointerId: 401,
      clientX: 211,
      currentTarget: fixture.target,
    });
    expect(fixture.captures).toEqual([]);

    fixture.interaction.onPointerDown({
      button: 0,
      pointerId: activePointerId,
      clientX: 233,
      currentTarget: fixture.target,
    });
    fixture.interaction.onPointerDown({
      button: 0,
      pointerId: 997,
      clientX: 257,
      currentTarget: fixture.target,
    });
    expect(fixture.captures).toEqual([activePointerId]);

    fixture.interaction.onPointerMove({
      button: 0,
      pointerId: 997,
      clientX: 811,
      currentTarget: fixture.target,
    });
    expect(fixture.previews).toEqual([]);
    expect(fixture.completions).toEqual([]);

    const moveX = 623;
    fixture.interaction.onPointerMove({
      button: 0,
      pointerId: activePointerId,
      clientX: moveX,
      currentTarget: fixture.target,
    });
    expect(fixture.previews).toEqual([
      expectedPointerPercent(
        moveX,
        fixture.geometry.left,
        fixture.geometry.width,
      ),
    ]);
    expect(fixture.completions).toEqual([]);
  });

  it("uses the matching up coordinate, releases, and completes only once", () => {
    const fixture = harness(37);
    const pointerId = 823;
    fixture.interaction.onPointerDown({
      button: 0,
      pointerId,
      clientX: 307,
      currentTarget: fixture.target,
    });

    const moveX = 521;
    fixture.interaction.onPointerMove({
      button: 0,
      pointerId,
      clientX: moveX,
      currentTarget: fixture.target,
    });
    const upX = 748;
    fixture.interaction.onPointerUp({
      button: 0,
      pointerId,
      clientX: upX,
      currentTarget: fixture.target,
    });

    const movePercent = expectedPointerPercent(
      moveX,
      fixture.geometry.left,
      fixture.geometry.width,
    );
    const finalPercent = expectedPointerPercent(
      upX,
      fixture.geometry.left,
      fixture.geometry.width,
    );
    expect(fixture.previews).toEqual([movePercent, finalPercent]);
    expect(fixture.releases).toEqual([pointerId]);
    expect(fixture.completions).toEqual([finalPercent]);

    fixture.interaction.onPointerUp({
      button: 0,
      pointerId,
      clientX: 901,
      currentTarget: fixture.target,
    });
    expect(fixture.previews).toEqual([movePercent, finalPercent]);
    expect(fixture.releases).toEqual([pointerId]);
    expect(fixture.completions).toEqual([finalPercent]);
  });

  it("cancels with the last preview and releases each active pointer once", () => {
    const fixture = harness(46);
    const pointerId = 631;
    fixture.interaction.onPointerDown({
      button: 0,
      pointerId,
      clientX: 383,
      currentTarget: fixture.target,
    });
    const moveX = 677;
    fixture.interaction.onPointerMove({
      button: 0,
      pointerId,
      clientX: moveX,
      currentTarget: fixture.target,
    });
    fixture.interaction.onPointerCancel({
      button: 0,
      pointerId,
      clientX: 999,
      currentTarget: fixture.target,
    });

    const lastPreview = expectedPointerPercent(
      moveX,
      fixture.geometry.left,
      fixture.geometry.width,
    );
    expect(fixture.previews).toEqual([lastPreview]);
    expect(fixture.releases).toEqual([pointerId]);
    expect(fixture.completions).toEqual([lastPreview]);

    fixture.interaction.onPointerCancel({
      button: 0,
      pointerId,
      clientX: 999,
      currentTarget: fixture.target,
    });
    expect(fixture.releases).toEqual([pointerId]);
    expect(fixture.completions).toEqual([lastPreview]);
  });
});

describe("PaneSplitterInteraction keyboard orchestration", () => {
  it.each([
    ["ArrowLeft", 44, 44 - KEYBOARD_SPLIT_STEP],
    ["ArrowRight", 44, 44 + KEYBOARD_SPLIT_STEP],
    ["Home", 44, MIN_SPLIT_PERCENT],
    ["End", 44, MAX_SPLIT_PERCENT],
    ["Enter", 44, DEFAULT_SPLIT_PERCENT],
  ] as const)(
    "handles %s with one preview and completion",
    (key, start, expected) => {
      const fixture = harness(start);
      let prevented = 0;
      let stopped = 0;
      fixture.interaction.onKeyDown({
        key,
        preventDefault: () => {
          prevented += 1;
        },
        stopPropagation: () => {
          stopped += 1;
        },
      });

      expect(prevented).toBe(1);
      expect(stopped, "the file list must not act on the same key").toBe(1);
      expect(fixture.previews).toEqual([expected]);
      expect(fixture.completions).toEqual([expected]);
    },
  );

  it("leaves unrelated keys entirely untouched", () => {
    const fixture = harness(58);
    let prevented = 0;
    let stopped = 0;
    fixture.interaction.onKeyDown({
      key: "PageDown",
      preventDefault: () => {
        prevented += 1;
      },
      stopPropagation: () => {
        stopped += 1;
      },
    });

    expect(prevented).toBe(0);
    expect(stopped).toBe(0);
    expect(fixture.previews).toEqual([]);
    expect(fixture.completions).toEqual([]);
    expect(fixture.value()).toBe(58);
  });
});

describe("PaneSplitterInteraction double-click reset (UX-24)", () => {
  it("restores the even split and persists it like a completed drag", () => {
    const fixture = harness(68);
    fixture.interaction.onDoubleClick();
    expect(fixture.previews).toEqual([DEFAULT_SPLIT_PERCENT]);
    expect(fixture.completions).toEqual([DEFAULT_SPLIT_PERCENT]);
    expect(fixture.value()).toBe(DEFAULT_SPLIT_PERCENT);
  });

  it("wins over the two clicks that precede it", () => {
    // A double-click is down/up/down/up/dblclick: each click completes a
    // zero-length drag at the splitter's own position; the reset lands last.
    const fixture = harness(68);
    const at = fixture.geometry.left + (fixture.geometry.width * 68) / 100;
    for (const pointerId of [1, 2]) {
      fixture.interaction.onPointerDown({ button: 0, pointerId, clientX: at, currentTarget: fixture.target });
      fixture.interaction.onPointerUp({ button: 0, pointerId, clientX: at, currentTarget: fixture.target });
    }
    fixture.interaction.onDoubleClick();
    expect(fixture.completions.at(-1)).toBe(DEFAULT_SPLIT_PERCENT);
    expect(fixture.value()).toBe(DEFAULT_SPLIT_PERCENT);
  });
});
