import { describe, expect, it } from "vitest";

import { createDrawerResizeInteraction, type DrawerResizePointerTarget } from "./DrawerResizeInteraction";
import {
  DEFAULT_HEIGHT_RATIO,
  KEYBOARD_HEIGHT_STEP_PX,
  MAX_HEIGHT_RATIO,
  MIN_DRAWER_HEIGHT_PX,
  MIN_PANE_HEIGHT_PX,
} from "./drawerResize";

function expectedMax(clientHeight: number): number {
  return Math.max(MIN_DRAWER_HEIGHT_PX, Math.min(clientHeight * MAX_HEIGHT_RATIO, clientHeight - MIN_PANE_HEIGHT_PX));
}

function expectedClamp(px: number, clientHeight: number): number {
  return Math.min(expectedMax(clientHeight), Math.max(MIN_DRAWER_HEIGHT_PX, Math.round(px)));
}

function expectedPointerHeight(clientY: number, containerBottom: number, clientHeight: number): number {
  return expectedClamp(containerBottom - clientY, clientHeight);
}

function harness(initialPx: number, clientHeight = 900) {
  let value = initialPx;
  const previews: number[] = [];
  const completions: number[] = [];
  const captures: number[] = [];
  const releases: number[] = [];
  const captured = new Set<number>();
  const geometry = { bottom: 700 };
  const target: DrawerResizePointerTarget = {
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
  const interaction = createDrawerResizeInteraction({
    getValue: () => value,
    getClientHeight: () => clientHeight,
    onPreview(px) {
      value = px;
      previews.push(px);
    },
    onComplete: (px) => completions.push(px),
  });

  return { interaction, target, geometry, previews, completions, captures, releases, value: () => value };
}

describe("DrawerResizeInteraction pointer orchestration", () => {
  it("ignores non-left and duplicate starts, captures left, and filters moves", () => {
    const fixture = harness(defaultHeight());
    const activePointerId = 51;

    fixture.interaction.onPointerDown({ button: 2, pointerId: 1, clientY: 400, currentTarget: fixture.target });
    expect(fixture.captures).toEqual([]);

    fixture.interaction.onPointerDown({ button: 0, pointerId: activePointerId, clientY: 400, currentTarget: fixture.target });
    fixture.interaction.onPointerDown({ button: 0, pointerId: 88, clientY: 420, currentTarget: fixture.target });
    expect(fixture.captures).toEqual([activePointerId]);

    fixture.interaction.onPointerMove({ button: 0, pointerId: 88, clientY: 450, currentTarget: fixture.target });
    expect(fixture.previews).toEqual([]);

    const moveY = 500;
    fixture.interaction.onPointerMove({ button: 0, pointerId: activePointerId, clientY: moveY, currentTarget: fixture.target });
    expect(fixture.previews).toEqual([expectedPointerHeight(moveY, fixture.geometry.bottom, 900)]);
  });

  it("uses the matching up coordinate, releases, and completes only once", () => {
    const fixture = harness(defaultHeight());
    const pointerId = 12;
    fixture.interaction.onPointerDown({ button: 0, pointerId, clientY: 500, currentTarget: fixture.target });

    const moveY = 480;
    fixture.interaction.onPointerMove({ button: 0, pointerId, clientY: moveY, currentTarget: fixture.target });
    const upY = 460;
    fixture.interaction.onPointerUp({ button: 0, pointerId, clientY: upY, currentTarget: fixture.target });

    const movePx = expectedPointerHeight(moveY, fixture.geometry.bottom, 900);
    const finalPx = expectedPointerHeight(upY, fixture.geometry.bottom, 900);
    expect(fixture.previews).toEqual([movePx, finalPx]);
    expect(fixture.releases).toEqual([pointerId]);
    expect(fixture.completions).toEqual([finalPx]);

    fixture.interaction.onPointerUp({ button: 0, pointerId, clientY: 300, currentTarget: fixture.target });
    expect(fixture.completions).toEqual([finalPx]);
  });

  it("cancels with the last preview and releases each active pointer once", () => {
    const fixture = harness(defaultHeight());
    const pointerId = 7;
    fixture.interaction.onPointerDown({ button: 0, pointerId, clientY: 500, currentTarget: fixture.target });
    const moveY = 470;
    fixture.interaction.onPointerMove({ button: 0, pointerId, clientY: moveY, currentTarget: fixture.target });
    fixture.interaction.onPointerCancel({ button: 0, pointerId, clientY: 100, currentTarget: fixture.target });

    const lastPreview = expectedPointerHeight(moveY, fixture.geometry.bottom, 900);
    expect(fixture.previews).toEqual([lastPreview]);
    expect(fixture.releases).toEqual([pointerId]);
    expect(fixture.completions).toEqual([lastPreview]);
  });
});

describe("DrawerResizeInteraction keyboard orchestration", () => {
  it.each([
    ["ArrowUp", 400, expectedClamp(400 + KEYBOARD_HEIGHT_STEP_PX, 900)],
    ["ArrowDown", 400, expectedClamp(400 - KEYBOARD_HEIGHT_STEP_PX, 900)],
    ["Home", 400, MIN_DRAWER_HEIGHT_PX],
    ["End", 400, expectedMax(900)],
  ] as const)("handles %s with one preview and completion", (key, start, expected) => {
    const fixture = harness(start);
    let prevented = 0;
    fixture.interaction.onKeyDown({ key, preventDefault: () => (prevented += 1) });

    expect(prevented).toBe(1);
    expect(fixture.previews).toEqual([expected]);
    expect(fixture.completions).toEqual([expected]);
  });

  it("leaves unrelated keys entirely untouched", () => {
    const fixture = harness(500);
    let prevented = 0;
    fixture.interaction.onKeyDown({ key: "PageDown", preventDefault: () => (prevented += 1) });

    expect(prevented).toBe(0);
    expect(fixture.previews).toEqual([]);
    expect(fixture.completions).toEqual([]);
    expect(fixture.value()).toBe(500);
  });
});

function defaultHeight(): number {
  return Math.round(900 * DEFAULT_HEIGHT_RATIO);
}
