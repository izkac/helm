/**
 * Unit tests for the Keymap polish helpers (`keymapCommandCountLabel`,
 * `keymapCaptureHint`) and the preset-tile descriptions. Kept out of
 * `keymap.test.ts` (that file existed at the session base commit) so this
 * coverage does not edit a guarded test.
 */
import { describe, expect, it } from "vitest";

import {
  KEYMAP_PRESET_OPTIONS,
  keymapCaptureHint,
  keymapCommandCountLabel,
} from "./keymap";

describe("keymapCommandCountLabel", () => {
  it("counts the whole registry when nothing is filtered", () => {
    expect(keymapCommandCountLabel(128, 128, false)).toBe("128 commands");
  });

  it("says '1 command', not '1 commands'", () => {
    expect(keymapCommandCountLabel(1, 1, false)).toBe("1 command");
  });

  it("reads a filtered count as a share of the whole, so 0 is a miss and not an empty keymap", () => {
    // Discriminating: both halves are named, and the shown count differs
    // from the total — a label that printed only `shown` would pass the
    // unfiltered cases above and hide exactly this one.
    expect(keymapCommandCountLabel(3, 128, true)).toBe("3 of 128");
    expect(keymapCommandCountLabel(0, 128, true)).toBe("0 of 128");
  });
});

describe("keymapCaptureHint", () => {
  it("names the command being rebound and the single-chord rule", () => {
    const hint = keymapCaptureHint("Cursor Down");
    expect(hint).toContain("Cursor Down");
    expect(hint).toMatch(/Esc/);
    expect(hint).toMatch(/first chord/i);
  });

  it("falls back to a neutral target rather than an empty gap in the sentence", () => {
    // The armed banner can render one frame before the reloaded list settles
    // under the highlight; "Press a shortcut for  — Esc cancels" would read
    // as a rendering bug.
    expect(keymapCaptureHint("   ")).toContain("this command");
    expect(keymapCaptureHint("")).toContain("this command");
  });
});

describe("KEYMAP_PRESET_OPTIONS descriptions", () => {
  it("gives every preset a non-empty description that is not just the label", () => {
    for (const option of KEYMAP_PRESET_OPTIONS) {
      expect(option.description.length).toBeGreaterThan(0);
      expect(option.description).not.toBe(option.label);
    }
  });
});
