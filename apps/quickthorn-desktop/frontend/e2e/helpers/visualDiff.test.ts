/**
 * Unit tests for the pure region-comparison math behind the deterministic
 * visual harness. Pixel fixtures are built in code; every expected number is
 * derived from the fixture, not transcribed.
 */
import { describe, expect, it } from "vitest";

import {
  compareRegionImages,
  contrastRatio,
  cropRegion,
  differenceImage,
  overlayImage,
  parseCssColor,
  roundBounds,
  sampleStats,
  type RgbaImage,
} from "./visualDiff.ts";

function solidImage(width: number, height: number, rgba: [number, number, number, number]): RgbaImage {
  const data = new Uint8Array(width * height * 4);
  for (let i = 0; i < width * height; i += 1) {
    data.set(rgba, i * 4);
  }
  return { width, height, data };
}

function withPixel(image: RgbaImage, x: number, y: number, rgba: [number, number, number, number]): RgbaImage {
  const copy: RgbaImage = { width: image.width, height: image.height, data: new Uint8Array(image.data) };
  copy.data.set(rgba, (y * copy.width + x) * 4);
  return copy;
}

describe("compareRegionImages", () => {
  const tolerance = { maxChannelDelta: 4, maxMismatchRatio: 0 };

  it("passes identical images with zero deltas", () => {
    const image = solidImage(8, 6, [200, 100, 50, 255]);
    const result = compareRegionImages(image, image, tolerance);
    expect(result).toEqual({
      maxChannelDelta: 0,
      mismatchPixels: 0,
      totalPixels: 48,
      mismatchRatio: 0,
      pass: true,
    });
  });

  it("passes deltas within tolerance and records the max channel delta", () => {
    const actual = solidImage(4, 4, [100, 100, 100, 255]);
    const expected = withPixel(actual, 2, 1, [103, 100, 96, 255]);
    const result = compareRegionImages(actual, expected, tolerance);
    expect(result.maxChannelDelta).toBe(4);
    expect(result.mismatchPixels).toBe(0);
    expect(result.pass).toBe(true);
  });

  it("fails deltas beyond tolerance and counts the exact mismatching pixels", () => {
    const actual = solidImage(4, 4, [100, 100, 100, 255]);
    let expected = withPixel(actual, 0, 0, [110, 100, 100, 255]);
    expected = withPixel(expected, 3, 3, [100, 100, 130, 255]);
    const result = compareRegionImages(actual, expected, tolerance);
    expect(result.maxChannelDelta).toBe(30);
    expect(result.mismatchPixels).toBe(2);
    expect(result.mismatchRatio).toBeCloseTo(2 / 16, 10);
    expect(result.pass).toBe(false);
  });

  it("rejects content shifted by a few pixels even under a generous ratio", () => {
    // A bright 2x2 block on a dark field, shifted 3 px right — the analogue
    // of the harness's intentionally shifted-region negative proof.
    const dark: [number, number, number, number] = [20, 20, 20, 255];
    const bright: [number, number, number, number] = [230, 230, 230, 255];
    let expected = solidImage(16, 16, dark);
    let actual = solidImage(16, 16, dark);
    for (const [dx, dy] of [[0, 0], [1, 0], [0, 1], [1, 1]] as const) {
      expected = withPixel(expected, 4 + dx, 4 + dy, bright);
      actual = withPixel(actual, 7 + dx, 4 + dy, bright);
    }
    const result = compareRegionImages(actual, expected, {
      maxChannelDelta: 4,
      // 8 mismatching pixels out of 256 = 0.03125 must clear this bound.
      maxMismatchRatio: 0.02,
    });
    expect(result.mismatchPixels).toBe(8);
    expect(result.pass).toBe(false);
  });

  it("honours a nonzero mismatch ratio boundary exactly", () => {
    const actual = solidImage(10, 10, [80, 80, 80, 255]);
    let expected = actual;
    for (let i = 0; i < 5; i += 1) {
      expected = withPixel(expected, i, 0, [90, 90, 90, 255]);
    }
    const passAtFivePercent = compareRegionImages(actual, expected, {
      maxChannelDelta: 4,
      maxMismatchRatio: 0.05,
    });
    expect(passAtFivePercent.mismatchRatio).toBeCloseTo(0.05, 10);
    expect(passAtFivePercent.pass).toBe(true);
    const failBelowFivePercent = compareRegionImages(actual, expected, {
      maxChannelDelta: 4,
      maxMismatchRatio: 0.049,
    });
    expect(failBelowFivePercent.pass).toBe(false);
  });

  it("refuses to compare images of different dimensions", () => {
    expect(() =>
      compareRegionImages(solidImage(4, 4, [0, 0, 0, 255]), solidImage(4, 5, [0, 0, 0, 255]), tolerance),
    ).toThrow(/dimension/i);
  });
});

describe("cropRegion", () => {
  it("extracts the exact sub-rectangle", () => {
    let image = solidImage(6, 4, [10, 20, 30, 255]);
    image = withPixel(image, 3, 2, [200, 210, 220, 255]);
    const crop = cropRegion(image, { x: 2, y: 1, width: 3, height: 2 });
    expect(crop.width).toBe(3);
    expect(crop.height).toBe(2);
    // Source pixel (3,2) is crop-local (1,1): offset (1 * 3 + 1) * 4 = 16.
    expect(Array.from(crop.data.slice(16, 20))).toEqual([200, 210, 220, 255]);
    expect(Array.from(crop.data.slice(0, 4))).toEqual([10, 20, 30, 255]);
  });

  it("rejects bounds outside the image", () => {
    const image = solidImage(6, 4, [0, 0, 0, 255]);
    expect(() => cropRegion(image, { x: 4, y: 0, width: 3, height: 2 })).toThrow(/bounds/i);
    expect(() => cropRegion(image, { x: 0, y: 0, width: 0, height: 2 })).toThrow(/bounds/i);
  });
});

describe("differenceImage", () => {
  it("is black for identical inputs and amplifies deltas", () => {
    const actual = solidImage(3, 2, [100, 100, 100, 255]);
    expect(Array.from(differenceImage(actual, actual).data)).toEqual(
      new Array(3 * 2 * 4).fill(0).map((_, i) => (i % 4 === 3 ? 255 : 0)),
    );
    const expected = withPixel(actual, 1, 1, [110, 95, 100, 255]);
    const diff = differenceImage(actual, expected);
    const offset = (1 * 3 + 1) * 4;
    expect(Array.from(diff.data.slice(offset, offset + 4))).toEqual([40, 20, 0, 255]);
  });
});

describe("overlayImage", () => {
  it("marks beyond-tolerance pixels red over a dimmed actual", () => {
    const tolerance = { maxChannelDelta: 4, maxMismatchRatio: 0 };
    const actual = solidImage(2, 2, [100, 100, 100, 255]);
    const expected = withPixel(actual, 1, 0, [140, 100, 100, 255]);
    const overlay = overlayImage(actual, expected, tolerance);
    expect(Array.from(overlay.data.slice(4, 8))).toEqual([255, 0, 0, 255]);
    const dimmed = Array.from(overlay.data.slice(0, 4));
    expect(dimmed[3]).toBe(255);
    expect(dimmed[0]).toBeLessThan(100);
    expect(dimmed[0]).toBeGreaterThan(0);
  });
});

describe("contrastRatio", () => {
  it("computes WCAG ratios for known pairs", () => {
    expect(contrastRatio([0, 0, 0], [255, 255, 255])).toBeCloseTo(21, 5);
    expect(contrastRatio([255, 255, 255], [0, 0, 0])).toBeCloseTo(21, 5);
    expect(contrastRatio([18, 52, 86], [18, 52, 86])).toBeCloseTo(1, 10);
    // #767676 on white is the commonly cited 4.54:1 boundary pair; #595959 ≈ 7.0:1.
    expect(contrastRatio([118, 118, 118], [255, 255, 255])).toBeCloseTo(4.54, 1);
    expect(contrastRatio([89, 89, 89], [255, 255, 255])).toBeCloseTo(7.0, 1);
    // Colored pairs pin the WCAG channel coefficients: red ≈ 4.0, green ≈ 1.37, blue ≈ 8.59.
    expect(contrastRatio([255, 0, 0], [255, 255, 255])).toBeCloseTo(4.0, 1);
    expect(contrastRatio([0, 255, 0], [255, 255, 255])).toBeCloseTo(1.372, 2);
    expect(contrastRatio([0, 0, 255], [255, 255, 255])).toBeCloseTo(8.59, 1);
  });
});

describe("roundBounds", () => {
  it("floors the origin and ceils the far edge within one CSS pixel", () => {
    // ceil(15.796875 + 748.5) - 15 = 765 - 15 = 750; ceil(290.25 + 33) - 290 = 34.
    expect(roundBounds([15.796875, 290.25, 748.5, 33])).toEqual({
      x: 15,
      y: 290,
      width: 750,
      height: 34,
    });
    expect(roundBounds([14, 56, 1508, 58])).toEqual({ x: 14, y: 56, width: 1508, height: 58 });
  });
});

describe("parseCssColor", () => {
  it("parses rgb() and rgba() colors from computed styles", () => {
    expect(parseCssColor("rgb(18, 52, 86)")).toEqual([18, 52, 86]);
    expect(parseCssColor("rgba(249, 250, 251, 0.5)")).toEqual([249, 250, 251]);
    expect(parseCssColor("rgb(0,0,255)")).toEqual([0, 0, 255]);
  });

  it("converts oklch() computed colors to sRGB", () => {
    expect(parseCssColor("oklch(1 0 0)")).toEqual([255, 255, 255]);
    expect(parseCssColor("oklch(0 0 0)")).toEqual([0, 0, 0]);
    // Achromatic mid-gray keeps channels equal.
    expect(parseCssColor("oklch(0.5 0 0)")).toEqual([99, 99, 99]);
    // The night surface observed from the live webview: oklch(0.25 0.02 258)
    // converts to a dark navy ≈ rgb(28, 34, 43) (hand-derived via OKLab).
    const navy = parseCssColor("oklch(0.25 0.02 258)");
    for (const [channel, expected] of navy.map((c, i) => [c, [28, 34, 43][i]!] as const)) {
      expect(Math.abs(channel - expected)).toBeLessThanOrEqual(2);
    }
  });

  it("rejects non-color strings", () => {
    expect(() => parseCssColor("transparent")).toThrow(/color/i);
    expect(() => parseCssColor("rgb(1, 2)")).toThrow(/rgb/i);
    expect(() => parseCssColor("rgb(300, 0, 0)")).toThrow(/range/i);
    expect(() => parseCssColor("oklch(0.5 0.1)")).toThrow(/oklch/i);
  });
});

describe("sampleStats", () => {
  it("reports per-channel median, min and max over the region", () => {
    const image: RgbaImage = {
      width: 3,
      height: 1,
      data: new Uint8Array([
        10, 200, 30, 255,
        20, 100, 40, 255,
        15, 150, 35, 255,
      ]),
    };
    expect(sampleStats(image)).toEqual({
      medianRgb: [15, 150, 35],
      minRgb: [10, 100, 30],
      maxRgb: [20, 200, 40],
    });
  });
});
