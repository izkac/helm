/**
 * Unit tests for `editorStatus` — the pure saved/unsaved status line for the
 * Tools editor field (task 02-7-tools-general-polish). Kept out of
 * `tools.test.ts` (guarded) so this task can add coverage without touching a
 * file that existed at the base commit.
 */
import { describe, expect, it } from "vitest";

import { editorStatus } from "./tools";

describe("editorStatus", () => {
  it("reports the automatic fallback when draft and stored both hold the empty string", () => {
    const stored = "";
    const draft = stored;
    const status = editorStatus(draft, stored);
    expect(status).toContain("Saved");
    expect(status.toLowerCase()).toContain("automatic");
    expect(status.toLowerCase()).toContain("visual");
    expect(status.toLowerCase()).toContain("editor");
  });

  it("reports the stored command when draft matches a non-empty stored value", () => {
    // Discriminating: a real command, not the empty-string special case.
    const stored = "nvim";
    const draft = stored;
    const status = editorStatus(draft, stored);
    expect(status).toContain("Saved");
    expect(status).toContain(stored);
    expect(status).not.toContain("automatic");
  });

  it("reports unsaved when draft differs from stored, regardless of which is empty", () => {
    // Discriminating: neither branch of the equal case can produce this —
    // draft and stored genuinely differ here.
    const stored = "vi";
    const draft = "vim";
    const status = editorStatus(draft, stored);
    expect(status.toLowerCase()).toContain("unsaved");
    expect(status).not.toContain("Saved");

    const status2 = editorStatus("nvim", "");
    expect(status2.toLowerCase()).toContain("unsaved");
  });
});
