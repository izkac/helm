import { describe, expect, it } from "vitest";

import {
  boxSignature,
  cssAlpha,
  dedupeBoxes,
  isOpaqueFill,
  maxChannelDelta,
  measureSeparation,
  SIDES,
  type ProbedBox,
  type Side,
} from "./overlaySeparation.ts";

const NOISE_FLOOR = 4;

function edge(color = "rgb(0, 0, 0)", width = 0, style = "none") {
  return { color, width, style };
}

function box(overrides: Partial<ProbedBox> = {}): ProbedBox {
  const borders = Object.fromEntries(SIDES.map((side) => [side, edge()])) as Record<Side, ReturnType<typeof edge>>;
  return {
    tag: "div",
    classes: "probe",
    testid: null,
    rect: [10, 10, 100, 20],
    fill: "rgb(254, 254, 254)",
    backdrop: "rgb(254, 254, 254)",
    backdropOwner: "dialog.shell-overlay",
    backdropIsDialog: true,
    borders,
    outline: edge(),
    adjacent: {},
    boxShadow: "none",
    interiorSides: [...SIDES],
    ...overrides,
  };
}

function bordered(color: string, width = 1) {
  return Object.fromEntries(SIDES.map((side) => [side, edge(color, width, "solid")])) as Record<
    Side,
    ReturnType<typeof edge>
  >;
}

describe("cssAlpha", () => {
  it("reads the alpha WebKit emits for each colour syntax", () => {
    expect(cssAlpha("rgba(0, 0, 0, 0)")).toBe(0);
    expect(cssAlpha("transparent")).toBe(0);
    expect(cssAlpha("rgb(254, 254, 254)")).toBe(1);
    expect(cssAlpha("rgba(11, 22, 32, 0.5)")).toBe(0.5);
    expect(cssAlpha("oklch(0.997 0 264)")).toBe(1);
    expect(cssAlpha("oklch(0 0 0 / 0.24)")).toBeCloseTo(0.24, 5);
    expect(cssAlpha("oklch(0 0 0 / 24%)")).toBeCloseTo(0.24, 5);
  });

  it("refuses a colour it cannot read rather than guessing opaque", () => {
    expect(() => cssAlpha("color(display-p3 1 0 0 / 0.5)")).toThrow(/cannot read alpha/);
  });

  it("gates filled panels on opacity", () => {
    expect(isOpaqueFill("rgba(0, 0, 0, 0)")).toBe(false);
    expect(isOpaqueFill("oklch(0.997 0 264)")).toBe(true);
  });
});

describe("maxChannelDelta", () => {
  it("is the worst single channel, not an average", () => {
    expect(maxChannelDelta([10, 20, 30], [10, 20, 38])).toBe(8);
  });
});

describe("measureSeparation", () => {
  it("separates by fill alone when the step clears the noise floor", () => {
    const reading = measureSeparation(
      box({ fill: "rgb(238, 240, 243)", backdrop: "rgb(254, 254, 254)" }),
      { indistinguishableFillDelta: NOISE_FLOOR },
    );
    expect(reading.fillDelta).toBe(16);
    expect(reading.separated).toBe(true);
    expect(reading.scoreFrom).toBe("fill");
    expect(reading.undelimitedSides).toEqual(SIDES.slice());
    expect(reading.score).toBeCloseTo(reading.fillContrast, 10);
  });

  it("separates an identical fill by its hairline, and scores the weaker of the two edges", () => {
    const reading = measureSeparation(
      box({
        fill: "rgb(254, 254, 254)",
        backdrop: "rgb(254, 254, 254)",
        borders: bordered("rgb(219, 225, 231)"),
      }),
      { indistinguishableFillDelta: NOISE_FLOOR },
    );
    expect(reading.fillDelta).toBe(0);
    expect(reading.fillContrast).toBeCloseTo(1, 10);
    expect(reading.separated).toBe(true);
    expect(reading.scoreFrom).toBe("delimiter");
    expect(reading.delimiters).toHaveLength(4);
    expect(reading.score).toBeCloseTo(1.3066, 3);
  });

  it("calls an identical fill with no drawn interior edge unseparated", () => {
    const reading = measureSeparation(
      box({ fill: "rgb(10, 20, 29)", backdrop: "rgb(11, 22, 32)" }),
      { indistinguishableFillDelta: NOISE_FLOOR },
    );
    expect(reading.fillDelta).toBe(3);
    expect(reading.separated).toBe(false);
    expect(reading.undelimitedSides).toEqual(SIDES.slice());
  });

  it("needs a hairline only on the sides that are actually interior", () => {
    const strip = box({
      fill: "rgb(10, 20, 29)",
      backdrop: "rgb(11, 22, 32)",
      interiorSides: ["top"],
      borders: {
        top: edge("rgb(34, 43, 53)", 1, "solid"),
        right: edge(),
        bottom: edge(),
        left: edge(),
      },
    });
    const reading = measureSeparation(strip, { indistinguishableFillDelta: NOISE_FLOOR });
    expect(reading.separated).toBe(true);
    expect(reading.delimiters.map((d) => d.edge)).toEqual(["top"]);
    expect(reading.delimiters.map((d) => d.from)).toEqual(["border"]);
  });

  it("accepts an outline where a border is absent", () => {
    const reading = measureSeparation(
      box({ outline: edge("rgb(34, 43, 53)", 2, "solid") }),
      { indistinguishableFillDelta: NOISE_FLOOR },
    );
    expect(reading.separated).toBe(true);
    expect(reading.delimiters.every((d) => d.from === "outline")).toBe(true);
  });

  it("credits a hairline a neighbour draws on the edge, and names its owner", () => {
    const scroller = box({
      fill: "rgb(10, 20, 29)",
      backdrop: "rgb(11, 22, 32)",
      interiorSides: ["top", "bottom"],
      adjacent: {
        top: { color: "rgb(34, 43, 53)", width: 1, style: "solid", owner: "div.viewer-overlay__toolbar" },
        bottom: { color: "rgb(34, 43, 53)", width: 1, style: "solid", owner: "p.viewer-overlay__status" },
      },
    });
    const reading = measureSeparation(scroller, { indistinguishableFillDelta: NOISE_FLOOR });
    expect(reading.separated).toBe(true);
    expect(reading.delimiters.map((d) => d.from)).toEqual(["adjacent", "adjacent"]);
    expect(reading.delimiters[0]!.owner).toBe("div.viewer-overlay__toolbar");
  });

  it("prefers a neighbour's persistent hairline over the box's own focus outline", () => {
    const reading = measureSeparation(
      box({
        outline: edge("rgb(170, 93, 0)", 2, "solid"),
        interiorSides: ["top"],
        adjacent: {
          top: { color: "rgb(219, 225, 231)", width: 1, style: "solid", owner: "div.toolbar" },
        },
      }),
      { indistinguishableFillDelta: NOISE_FLOOR },
    );
    expect(reading.delimiters.map((d) => d.from)).toEqual(["adjacent"]);
  });

  it("prefers the box's own border over a neighbour's when both fall on the edge", () => {
    const reading = measureSeparation(
      box({
        borders: bordered("rgb(219, 225, 231)"),
        adjacent: {
          top: { color: "rgb(0, 0, 0)", width: 1, style: "solid", owner: "div.other" },
        },
      }),
      { indistinguishableFillDelta: NOISE_FLOOR },
    );
    expect(reading.delimiters.every((d) => d.from === "border")).toBe(true);
  });

  it("ignores a transparent border: a hairline nobody can see draws nothing", () => {
    const reading = measureSeparation(
      box({ borders: bordered("rgba(0, 0, 0, 0)") }),
      { indistinguishableFillDelta: NOISE_FLOOR },
    );
    expect(reading.separated).toBe(false);
    expect(reading.delimiters).toEqual([]);
  });

  it("re-measures against an overridden backdrop, which is how the pre-change reading is taken", () => {
    const sunkenWell = box({ fill: "rgb(10, 20, 29)", backdrop: "rgb(11, 22, 32)" });
    const now = measureSeparation(sunkenWell, { indistinguishableFillDelta: NOISE_FLOOR });
    const before = measureSeparation(sunkenWell, {
      indistinguishableFillDelta: NOISE_FLOOR,
      backdropOverride: "rgb(16, 27, 37)",
    });
    expect(before.fillDelta).toBe(8);
    expect(before.separated).toBe(true);
    expect(now.score).toBeLessThan(before.score);
  });
});

describe("dedupeBoxes", () => {
  it("collapses identical treatments and counts them", () => {
    const rows = [box(), box({ rect: [10, 40, 100, 20] }), box({ fill: "rgb(238, 240, 243)" })];
    const deduped = dedupeBoxes(rows);
    expect(deduped).toHaveLength(2);
    expect(deduped[0]!.count).toBe(2);
    expect(deduped[1]!.count).toBe(1);
  });

  it("keys on treatment, not on class order or position", () => {
    expect(boxSignature(box({ classes: "b a" }))).toBe(boxSignature(box({ classes: "a  b" })));
  });
});
