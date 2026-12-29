import { describe, expect, it } from "vitest";

import type { RenameTarget } from "./inlineRename";
import {
  applyPaneRenameKey,
  beginPaneRename,
  discardPaneRenameDraft,
  paneRenameStatus,
  resumePaneRenameDraft,
  setPaneRenameText,
  settlePaneRename,
  suspendPaneRenameDraft,
  type PaneRenameDraft,
} from "./paneRenameDraft";
import { CoreError } from "../coreError";

function target(overrides: Partial<RenameTarget> = {}): RenameTarget {
  return {
    index: 4,
    generation: 91,
    source_id: 12,
    pane: "left",
    tab: 3,
    name: "quarterly-report.pdf",
    is_dir: false,
    ...overrides,
  };
}

const enter = { key: "Enter", ctrl: false, shift: false, meta: false, isComposing: false };
const escape = { key: "Escape", ctrl: false, shift: false, meta: false, isComposing: false };

function liveDraft(text?: string): PaneRenameDraft {
  const opened = beginPaneRename(null, target());
  if (opened.decision !== null || opened.draft === null || opened.draft.state !== "live") {
    throw new Error("fixture must open a live draft");
  }
  return text === undefined ? opened.draft : setPaneRenameText(opened.draft, text);
}

describe("one draft per workspace", () => {
  it("opens live when nothing is in flight", () => {
    const opened = beginPaneRename(null, target());

    expect(opened.decision).toBeNull();
    expect(opened.draft?.state).toBe("live");
    // The prefill is the row's own name, and the captured identity is kept
    // whole — index, generation, source id, pane and tab.
    expect(opened.draft?.text).toBe("quarterly-report.pdf");
    expect(opened.draft?.target).toEqual(target());
  });

  it("refuses to replace a live draft and asks which one wins", () => {
    const first = liveDraft("renamed.txt");
    const second = beginPaneRename(first, target({ index: 9, name: "other.txt" }));

    expect(second.decision).toBe("resolve-existing");
    // The existing draft is not silently dropped and not retargeted.
    expect(second.draft?.text).toBe("renamed.txt");
    expect(second.draft?.target.index).toBe(4);
    expect(second.draft?.target.name).toBe("quarterly-report.pdf");
  });

  it.each(["suspended", "submitting"] as const)(
    "refuses to replace a %s draft too",
    (state) => {
      const existing = liveDraft("kept.txt");
      const paused: PaneRenameDraft =
        state === "suspended"
          ? suspendPaneRenameDraft(existing, "recycled")
          : applyPaneRenameKey(existing, enter).draft;

      const second = beginPaneRename(paused, target({ index: 2, name: "brand-new.txt" }));
      expect(second.decision).toBe("resolve-existing");
      expect(second.draft?.text).toBe("kept.txt");
    },
  );

  it("silently closes an unchanged draft on click-away", () => {
    // Its text is still the row's own name: there is nothing to lose, and
    // refusing here made every later rename in the session look broken.
    const parked = suspendPaneRenameDraft(liveDraft(), "left-the-row");

    expect(parked.state).toBe("cancelled");
    expect(paneRenameStatus(parked)).toBeNull();
    const second = beginPaneRename(parked, target({ index: 2, name: "brand-new.txt" }));
    expect(second.decision).toBeNull();
    expect(second.draft?.state).toBe("live");
    expect(second.draft?.text).toBe("brand-new.txt");
    expect(second.draft?.target.index).toBe(2);
  });

  it("still protects a live draft nobody typed into", () => {
    const second = beginPaneRename(liveDraft(), target({ index: 2, name: "brand-new.txt" }));
    expect(second.decision).toBe("resolve-existing");
  });
});

describe("suspend and resume", () => {
  it("suspends on click-away, keeping the text and the captured target", () => {
    const suspended = suspendPaneRenameDraft(liveDraft("edited name"), "left-the-row");

    expect(suspended.state).toBe("suspended");
    expect(suspended.reason).toBe("left-the-row");
    expect(suspended.text).toBe("edited name");
    // Identity survives: resume must go back to the same object, not the row
    // index's current occupant.
    expect(suspended.target).toEqual(target());
  });

  it("resumes the same draft rather than opening a new one", () => {
    const suspended = suspendPaneRenameDraft(liveDraft("edited name"), "scrolled");
    const resumed = resumePaneRenameDraft(suspended);

    expect(resumed.state).toBe("live");
    expect(resumed.reason).toBeNull();
    expect(resumed.text).toBe("edited name");
    expect(resumed.target).toEqual(target());
  });

  it("treats Escape on a live editor as a cancel decision, not a silent suspend", () => {
    const outcome = applyPaneRenameKey(liveDraft(), escape);

    // Escape is the explicit cancel: the draft leaves the editing state and the
    // shell is told, so nothing is left suspended behind the user's back.
    expect(outcome.draft.state).toBe("cancelled");
    expect(outcome.command).toEqual({ kind: "cancel" });
  });

  it("keeps a suspended draft suspended through Escape until an explicit decision", () => {
    const suspended = suspendPaneRenameDraft(liveDraft("kept"), "pane-navigation");
    const outcome = applyPaneRenameKey(suspended, escape);

    // A suspended draft has no editor on screen; Escape must not become the
    // discard the spec forbids.
    expect(outcome.draft.state).toBe("suspended");
    expect(outcome.draft.text).toBe("kept");
    expect(outcome.command).toBeNull();
  });
});

describe("discard", () => {
  it("clears a suspended draft only on the explicit decision", () => {
    const suspended = suspendPaneRenameDraft(liveDraft("kept"), "tab-closed");
    // Suspension itself never discards: the text and the target are still there.
    expect(suspended.text).toBe("kept");
    expect(suspended.target).toEqual(target());
    expect(discardPaneRenameDraft()).toEqual({ draft: null, command: null });
  });
});

describe("submission", () => {
  it("submits at most once: a repeat Enter on a submitting draft is inert", () => {
    const first = applyPaneRenameKey(liveDraft("new-name.txt"), enter);
    expect(first.command).toEqual({ kind: "submit", name: "new-name.txt" });

    const second = applyPaneRenameKey(first.draft, enter);
    expect(second.command).toBeNull();
    expect(second.draft).toEqual(first.draft);
  });
});

describe("status copy", () => {
  it("names the suspension reason and keeps Resume and Discard actionable", () => {
    const suspended = suspendPaneRenameDraft(liveDraft("draft.txt"), "recycled");
    const status = paneRenameStatus(suspended);

    expect(status?.text).toContain("draft.txt");
    expect(status?.text).toMatch(/refresh|changed|no longer|recycled/i);
    expect(status?.canResume).toBe(true);
    expect(status?.canDiscard).toBe(true);
  });

  it("has no status for a workspace with no draft", () => {
    expect(paneRenameStatus(null)).toBeNull();
  });
});

describe("refusal keeps the draft", () => {
  it("returns to editing with the entered text and an inline message", () => {
    const submitting = applyPaneRenameKey(liveDraft("bad/name"), enter).draft;
    const refused = settlePaneRename(submitting, { kind: "InvalidPath" });

    expect(refused.state).toBe("live");
    expect(refused.text).toBe("bad/name");
    expect(refused.target).toEqual(target());
    expect(refused.error).not.toBeNull();
    expect(refused.error).toMatch(/kept/i);
  });

  it("maps a typed core refusal into the shared inline copy", () => {
    const stale = settlePaneRename(
      applyPaneRenameKey(liveDraft("x"), enter).draft,
      new CoreError({
        kind: "ContextScopeStale",
        reason: "the listing moved",
        target: null,
        action: null,
      }),
    );

    expect(stale.state).toBe("live");
    // The message is the shared table's, not this module's own invention: the
    // same kind must read the same whether the editor's guard or core raised it.
    expect(stale.error).toBe(
      "This item is no longer in the pane. Refresh and choose it again; the text is kept here.",
    );
  });
});
