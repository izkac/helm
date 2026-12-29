/**
 * Unit tests for `segmentedKeyAction` — the pure keyboard-to-intent mapping
 * behind every `appearance-segmented` control in Tools/General (task
 * 02-7-tools-general-polish). Kept out of `setting-controls.test.ts`
 * (guarded) so this task can add coverage without touching a file that
 * existed at the base commit.
 */
import { describe, expect, it } from "vitest";

import { segmentedKeyAction } from "./setting-controls";

describe("segmentedKeyAction", () => {
  it("maps ArrowRight and ArrowDown to +1", () => {
    expect(segmentedKeyAction("ArrowRight")).toBe(1);
    expect(segmentedKeyAction("ArrowDown")).toBe(1);
  });

  it("maps ArrowLeft and ArrowUp to -1", () => {
    expect(segmentedKeyAction("ArrowLeft")).toBe(-1);
    expect(segmentedKeyAction("ArrowUp")).toBe(-1);
  });

  it("maps Enter and Space to confirm", () => {
    expect(segmentedKeyAction("Enter")).toBe("confirm");
    expect(segmentedKeyAction(" ")).toBe("confirm");
  });

  it("maps every other key to null", () => {
    // Discriminating: covers a letter key, an unrelated named key and the
    // empty string — none of these should ever be mistaken for a nav key.
    expect(segmentedKeyAction("a")).toBeNull();
    expect(segmentedKeyAction("Tab")).toBeNull();
    expect(segmentedKeyAction("")).toBeNull();
  });
});
