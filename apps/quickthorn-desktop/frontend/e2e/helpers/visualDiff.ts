/**
 * Pure pixel math for the deterministic visual-comparison harness.
 *
 * Everything here operates on decoded RGBA buffers so it can be unit-tested
 * without a browser, PNG codec, or filesystem. Encoding/decoding lives in
 * `visualCapture.ts` (ffmpeg, the same decoder used for the reference
 * measurement).
 */
export interface RgbaImage {
  width: number;
  height: number;
  /** RGBA, 4 bytes per pixel, row-major, top-left origin. */
  data: Uint8Array;
}

export interface RegionBounds {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface RegionTolerance {
  /** Per-pixel accept bound: a pixel mismatches when any RGB channel differs by more. */
  maxChannelDelta: number;
  /** Fraction of pixels allowed to mismatch within a region. */
  maxMismatchRatio: number;
}

export interface RegionComparison {
  maxChannelDelta: number;
  mismatchPixels: number;
  totalPixels: number;
  mismatchRatio: number;
  pass: boolean;
}

export interface SurfaceStats {
  medianRgb: [number, number, number];
  minRgb: [number, number, number];
  maxRgb: [number, number, number];
}

function assertSameDimensions(actual: RgbaImage, expected: RgbaImage): void {
  if (actual.width !== expected.width || actual.height !== expected.height) {
    throw new Error(
      `dimension mismatch: actual ${actual.width}x${actual.height}, expected ${expected.width}x${expected.height}`,
    );
  }
}

/**
 * Convert fractional DOM bounds ("[x,y,width,height]") to integer raster
 * bounds, keeping every pixel the box touches: floor the origin, ceil the far
 * edge. The contract's one-CSS-pixel edge tolerance lives here — callers pass
 * raw `getBoundingClientRect()` values.
 */
export function roundBounds(bounds: readonly [number, number, number, number]): RegionBounds {
  const [x, y, width, height] = bounds;
  const left = Math.floor(x);
  const top = Math.floor(y);
  return {
    x: left,
    y: top,
    width: Math.ceil(x + width) - left,
    height: Math.ceil(y + height) - top,
  };
}

export function cropRegion(image: RgbaImage, bounds: RegionBounds): RgbaImage {
  const { x, y, width, height } = bounds;
  if (
    !Number.isInteger(x) || !Number.isInteger(y) || !Number.isInteger(width) || !Number.isInteger(height)
    || width < 1 || height < 1 || x < 0 || y < 0
    || x + width > image.width || y + height > image.height
  ) {
    throw new Error(
      `crop bounds [${x},${y},${width},${height}] outside ${image.width}x${image.height} image`,
    );
  }
  const data = new Uint8Array(width * height * 4);
  for (let row = 0; row < height; row += 1) {
    const source = ((y + row) * image.width + x) * 4;
    data.set(image.data.subarray(source, source + width * 4), row * width * 4);
  }
  return { width, height, data };
}

export function compareRegionImages(
  actual: RgbaImage,
  expected: RgbaImage,
  tolerance: RegionTolerance,
): RegionComparison {
  assertSameDimensions(actual, expected);
  const totalPixels = actual.width * actual.height;
  let maxChannelDelta = 0;
  let mismatchPixels = 0;
  for (let i = 0; i < actual.data.length; i += 4) {
    let pixelDelta = 0;
    for (let c = 0; c < 3; c += 1) {
      const delta = Math.abs(actual.data[i + c]! - expected.data[i + c]!);
      if (delta > pixelDelta) pixelDelta = delta;
    }
    if (pixelDelta > maxChannelDelta) maxChannelDelta = pixelDelta;
    if (pixelDelta > tolerance.maxChannelDelta) mismatchPixels += 1;
  }
  const mismatchRatio = totalPixels === 0 ? 0 : mismatchPixels / totalPixels;
  return {
    maxChannelDelta,
    mismatchPixels,
    totalPixels,
    mismatchRatio,
    pass: mismatchRatio <= tolerance.maxMismatchRatio,
  };
}

/** Absolute per-channel difference, amplified 4x so single-step deltas are visible. */
export function differenceImage(actual: RgbaImage, expected: RgbaImage): RgbaImage {
  assertSameDimensions(actual, expected);
  const data = new Uint8Array(actual.data.length);
  for (let i = 0; i < actual.data.length; i += 4) {
    for (let c = 0; c < 3; c += 1) {
      data[i + c] = Math.min(255, Math.abs(actual.data[i + c]! - expected.data[i + c]!) * 4);
    }
    data[i + 3] = 255;
  }
  return { width: actual.width, height: actual.height, data };
}

/** Dimmed actual with every beyond-tolerance pixel repainted solid red. */
export function overlayImage(
  actual: RgbaImage,
  expected: RgbaImage,
  tolerance: RegionTolerance,
): RgbaImage {
  assertSameDimensions(actual, expected);
  const data = new Uint8Array(actual.data.length);
  for (let i = 0; i < actual.data.length; i += 4) {
    let pixelDelta = 0;
    for (let c = 0; c < 3; c += 1) {
      const delta = Math.abs(actual.data[i + c]! - expected.data[i + c]!);
      if (delta > pixelDelta) pixelDelta = delta;
    }
    if (pixelDelta > tolerance.maxChannelDelta) {
      data.set([255, 0, 0, 255], i);
    } else {
      data.set(
        [
          Math.round(actual.data[i]! * 0.35),
          Math.round(actual.data[i + 1]! * 0.35),
          Math.round(actual.data[i + 2]! * 0.35),
          255,
        ],
        i,
      );
    }
  }
  return { width: actual.width, height: actual.height, data };
}

function channelLuminance(value: number): number {
  const srgb = value / 255;
  return srgb <= 0.04045 ? srgb / 12.92 : Math.pow((srgb + 0.055) / 1.055, 2.4);
}

/** Convert an `oklch(L C H)` computed color to 8-bit sRGB via OKLab. */
function oklchToSrgb(text: string): [number, number, number] {
  const match = /^oklch\(\s*([\d.]+)(%?)\s+([\d.]+)\s+([\d.]+)(?:\s*\/\s*[\d.%]+)?\s*\)$/.exec(text);
  if (!match) {
    throw new Error(`not a supported oklch() color: ${JSON.stringify(text)}`);
  }
  const lightness = match[2] === "%" ? Number(match[1]) / 100 : Number(match[1]);
  const chroma = Number(match[3]);
  const hueRadians = (Number(match[4]) * Math.PI) / 180;
  return oklabToSrgb(lightness, chroma * Math.cos(hueRadians), chroma * Math.sin(hueRadians));
}

function oklabToSrgb(lightness: number, a: number, b: number): [number, number, number] {
  const lPrime = lightness + 0.3963377774 * a + 0.2158037573 * b;
  const mPrime = lightness - 0.1055613458 * a - 0.0638541728 * b;
  const sPrime = lightness - 0.0894841775 * a - 1.291485548 * b;
  const l = lPrime ** 3;
  const m = mPrime ** 3;
  const s = sPrime ** 3;
  const linear = [
    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s,
  ];
  const channels = linear.map((value) => {
    const clamped = Math.min(1, Math.max(0, value));
    const srgb = clamped <= 0.0031308 ? 12.92 * clamped : 1.055 * clamped ** (1 / 2.4) - 0.055;
    return Math.round(srgb * 255);
  });
  return [channels[0]!, channels[1]!, channels[2]!];
}

/**
 * Parse a computed-style color to 8-bit sRGB: `rgb()`, `rgba()`, or `oklch()`
 * (WebKitGTK returns oklch for colors authored in oklch).
 */
export function parseCssColor(text: string): [number, number, number] {
  if (text.startsWith("oklch(")) {
    return oklchToSrgb(text);
  }
  // `color-mix(in oklab, …)` computes to this form.
  const lab = /^oklab\(\s*([\d.e-]+)\s+([\d.e-]+)\s+([\d.e-]+)/.exec(text);
  if (lab) return oklabToSrgb(Number(lab[1]), Number(lab[2]), Number(lab[3]));
  // `color-mix(in srgb, …)` computes to this form, with channels from 0 to 1.
  const mixed = /^color\(srgb\s+([\d.e-]+)\s+([\d.e-]+)\s+([\d.e-]+)/.exec(text);
  if (mixed) {
    const channel = (index: number) => Math.round(Math.min(1, Math.max(0, Number(mixed[index]))) * 255);
    return [channel(1), channel(2), channel(3)];
  }
  const match = /^rgba?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)/.exec(text);
  if (!match) {
    throw new Error(`not a supported color: ${JSON.stringify(text)}`);
  }
  const channels: [number, number, number] = [Number(match[1]), Number(match[2]), Number(match[3])];
  for (const channel of channels) {
    if (channel > 255) {
      throw new Error(`channel out of range in ${JSON.stringify(text)}`);
    }
  }
  return channels;
}

/** WCAG 2.x contrast ratio between two sRGB colors, range [1, 21]. */
export function contrastRatio(
  foreground: readonly [number, number, number],
  background: readonly [number, number, number],
): number {
  const luminance = (rgb: readonly [number, number, number]) =>
    0.2126 * channelLuminance(rgb[0]) + 0.7152 * channelLuminance(rgb[1]) + 0.0722 * channelLuminance(rgb[2]);
  const lighter = Math.max(luminance(foreground), luminance(background));
  const darker = Math.min(luminance(foreground), luminance(background));
  return (lighter + 0.05) / (darker + 0.05);
}

/** Flat-interior surface probe, matching the manifest's median/min/max shape. */
export function sampleStats(image: RgbaImage): SurfaceStats {
  const channels: number[][] = [[], [], []];
  for (let i = 0; i < image.data.length; i += 4) {
    for (let c = 0; c < 3; c += 1) channels[c]!.push(image.data[i + c]!);
  }
  const summarize = (values: number[]): [number, number, number] => {
    const sorted = [...values].sort((a, b) => a - b);
    const mid = sorted[Math.floor(sorted.length / 2)]!;
    return [sorted[0]!, mid, sorted[sorted.length - 1]!];
  };
  const [r, g, b] = channels.map(summarize);
  return {
    medianRgb: [r![1], g![1], b![1]],
    minRgb: [r![0], g![0], b![0]],
    maxRgb: [r![2], g![2], b![2]],
  };
}
