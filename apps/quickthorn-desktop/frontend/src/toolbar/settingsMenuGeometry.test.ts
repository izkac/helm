import { describe, expect, it } from "vitest";

import {
  SETTINGS_POPOVER_INSET_PX,
  SETTINGS_POPOVER_WIDTH_PX,
  clampSettingsPopoverBounds,
} from "./settingsMenuGeometry";

describe("clampSettingsPopoverBounds", () => {
  it("right-aligns with the trigger at the preferred 350px width", () => {
    const bounds = clampSettingsPopoverBounds({
      trigger: { left: 900, top: 0, right: 1020, bottom: 32 },
      viewport: { width: 1280, height: 800 },
    });
    expect(bounds.width).toBe(SETTINGS_POPOVER_WIDTH_PX);
    expect(bounds.left).toBe(1020 - SETTINGS_POPOVER_WIDTH_PX);
    expect(bounds.top).toBe(36);
    expect(bounds.maxHeight).toBe(800 - SETTINGS_POPOVER_INSET_PX - bounds.top);
  });

  it("clamps inside a 12px inset on a 960×720 window", () => {
    const bounds = clampSettingsPopoverBounds({
      trigger: { left: 820, top: 0, right: 948, bottom: 32 },
      viewport: { width: 960, height: 720 },
    });
    expect(bounds.left).toBeGreaterThanOrEqual(SETTINGS_POPOVER_INSET_PX);
    expect(bounds.left + bounds.width).toBeLessThanOrEqual(960 - SETTINGS_POPOVER_INSET_PX);
    expect(bounds.top).toBeGreaterThanOrEqual(SETTINGS_POPOVER_INSET_PX);
    expect(bounds.top + Math.min(400, bounds.maxHeight)).toBeLessThanOrEqual(
      720 - SETTINGS_POPOVER_INSET_PX,
    );
  });

  it("shrinks width and max-height for a short narrow window rather than clipping", () => {
    const bounds = clampSettingsPopoverBounds({
      trigger: { left: 200, top: 0, right: 310, bottom: 28 },
      viewport: { width: 320, height: 240 },
    });
    expect(bounds.width).toBe(320 - SETTINGS_POPOVER_INSET_PX * 2);
    expect(bounds.left).toBe(SETTINGS_POPOVER_INSET_PX);
    expect(bounds.maxHeight).toBeGreaterThan(0);
    expect(bounds.top + bounds.maxHeight).toBeLessThanOrEqual(240 - SETTINGS_POPOVER_INSET_PX);
  });
});
