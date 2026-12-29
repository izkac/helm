import { beforeEach, describe, expect, it } from "vitest";

import {
  confirmedPatternArgs,
  DEFAULT_PATTERN,
  initialPattern,
  PATTERN_HISTORY_LIMIT,
  patternHistory,
  patternPromptTitle,
  recordPattern,
  requiresPatternPrompt,
  resetPatternHistory,
} from "./patternPrompt";

beforeEach(() => resetPatternHistory());

describe("pattern dialog (UX-02)", () => {
  it("claims exactly the two pattern selection commands", () => {
    expect(requiresPatternPrompt("select.pattern")).toBe(true);
    expect(requiresPatternPrompt("select.pattern_deselect")).toBe(true);
    expect(requiresPatternPrompt("select.invert")).toBe(false);
    expect(requiresPatternPrompt("nav.quick_filter")).toBe(false);
  });

  it("prefills *.* until a pattern is applied, then the last pattern", () => {
    expect(initialPattern()).toBe(DEFAULT_PATTERN);
    recordPattern("*.txt");
    expect(initialPattern()).toBe("*.txt");
  });

  it("keeps a bounded most-recent-first history without duplicates", () => {
    recordPattern("*.txt");
    recordPattern("*.md");
    recordPattern("*.txt");
    expect(patternHistory()).toEqual(["*.txt", "*.md"]);
    for (let i = 0; i < PATTERN_HISTORY_LIMIT + 3; i += 1) recordPattern(`p${i}`);
    expect(patternHistory()).toHaveLength(PATTERN_HISTORY_LIMIT);
    expect(patternHistory()[0]).toBe(`p${PATTERN_HISTORY_LIMIT + 2}`);
  });

  it("builds PatternArgs from a non-empty pattern only", () => {
    expect(confirmedPatternArgs(" *.txt ")).toEqual({ pattern: "*.txt" });
    expect(confirmedPatternArgs("   ")).toBeNull();
  });

  it("titles select and deselect distinctly", () => {
    expect(patternPromptTitle("select.pattern")).toBe("Select by pattern");
    expect(patternPromptTitle("select.pattern_deselect")).toBe("Deselect by pattern");
  });
});
