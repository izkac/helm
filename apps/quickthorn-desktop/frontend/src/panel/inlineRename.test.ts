import { describe, expect, it } from "vitest";

import {
  createInlineRenameDraft,
  editingKey,
  initialSelection,
  isRenameRow,
  type InlineRenameDraft,
  type InlineRenameKey,
  type RenameTarget,
} from "./inlineRename";
import { fileNameParts } from "./fileNameParts";

/**
 * The captured row identity core now accepts. Every field differs between the
 * two fixture targets, so "this draft belongs to that row" is a real
 * comparison rather than one that passes because two rows happen to share an
 * index.
 */
function target(overrides: Partial<RenameTarget> = {}): RenameTarget {
  return {
    index: 3,
    generation: 41,
    source_id: 7,
    pane: "left",
    tab: 2,
    name: "report.pdf",
    is_dir: false,
    ...overrides,
  };
}

function key(overrides: Partial<InlineRenameKey> = {}): InlineRenameKey {
  return { key: "a", ctrl: false, shift: false, meta: false, isComposing: false, ...overrides };
}

/** A draft mid-edit, as the prefill left it. */
function editing(name = "report.pdf", isDir = false): InlineRenameDraft {
  return createInlineRenameDraft(target({ name, is_dir: isDir }));
}

function selectionOf(draft: InlineRenameDraft): string {
  return draft.text.slice(draft.selection.start, draft.selection.end);
}

describe("inline rename prefill", () => {
  it.each([
    // [name, is_dir, initially selected text]
    ["report.pdf", false, "report"],
    ["readme", false, "readme"],
    [".bashrc", false, ".bashrc"],
    ["trailing.", false, "trailing."],
    [".config.json", false, ".config"],
    ["report.tar.gz", false, "report.tar"],
    ["a.b", true, "a.b"],
  ])("prefills %s and selects only its stem", (name, isDir, selected) => {
    const draft = editing(name, isDir);
    expect(draft.text).toBe(name);
    expect(selectionOf(draft)).toBe(selected);
  });

  it("derives the selection from the shared filename split, not a second rule", () => {
    for (const name of ["report.pdf", ".bashrc", ".config.json", "report.tar.gz", "trailing."]) {
      const stem = fileNameParts({ name, is_dir: false }).stem;
      expect(initialSelection({ name, is_dir: false })).toEqual({
        start: 0,
        end: stem.length,
        anchor: 0,
      });
    }
  });

  it("starts in the editing state under the captured identity", () => {
    const draft = editing();
    expect(draft.state).toBe("editing");
    expect(draft.identity).toEqual(target());
    expect(draft.submittedText).toBeNull();
  });
});

describe("inline rename submit and cancel", () => {
  it("Enter submits once and is consumed by the editor", () => {
    const draft = editing();
    const applied = editingKey(draft, key({ key: "Enter" }));

    expect(applied.key).toEqual({ kind: "text" });
    expect(applied.command).toEqual({ kind: "submit", name: "report.pdf" });
    expect(applied.draft.state).toBe("submitting");
    expect(applied.draft.submittedText).toBe("report.pdf");

    // The key is consumed on the second press too — it just cannot submit
    // again, which is the "at most one rename" contract under key repeat.
    const repeated = editingKey(applied.draft, key({ key: "Enter" }));
    expect(repeated.key).toEqual({ kind: "text" });
    expect(repeated.command).toBeNull();
    expect(repeated.draft.state).toBe("submitting");
  });

  it("Escape cancels with no submit even after the text changed", () => {
    let draft = editing();
    for (const character of "renamed") {
      draft = editingKey(draft, key({ key: character })).draft;
    }

    const applied = editingKey(draft, key({ key: "Escape" }));
    expect(applied.command).toEqual({ kind: "cancel" });
    expect(applied.draft.state).toBe("cancelled");
    expect(applied.draft.submittedText).toBeNull();

    // A cancelled editor is inert: nothing typed afterwards can reach core.
    const after = editingKey(applied.draft, key({ key: "Enter" }));
    expect(after.command).toBeNull();
    expect(after.draft.submittedText).toBeNull();
  });

  it("never submits a rename with Shift+Enter or a modified Enter", () => {
    for (const pressed of [
      key({ key: "Enter", shift: true }),
      key({ key: "Enter", ctrl: true }),
      key({ key: "Enter", meta: true }),
    ]) {
      const applied = editingKey(editing(), pressed);
      expect(applied.command).toBeNull();
      expect(applied.draft.state).toBe("editing");
    }
  });
});

describe("inline rename owns keys while composing or editing", () => {
  it("does not submit Enter that confirms an active IME composition", () => {
    const draft = editing();
    const applied = editingKey(draft, key({ key: "Enter", isComposing: true }));

    expect(applied.key).toEqual({ kind: "text" });
    expect(applied.command).toBeNull();
    expect(applied.draft.state).toBe("editing");
    // The candidate text the IME is about to commit is left alone.
    expect(applied.draft.text).toBe("report.pdf");
  });

  it("leaves every other composed key to the input method", () => {
    const draft = editing();
    for (const pressed of ["a", "Backspace", "ArrowLeft", "Escape"]) {
      const applied = editingKey(draft, key({ key: pressed, isComposing: true }));
      expect(applied.key).toEqual({ kind: "text" });
      expect(applied.command).toBeNull();
      expect(applied.draft).toEqual(draft);
    }
  });

  it.each([
    "Delete",
    "Backspace",
    "ArrowLeft",
    "ArrowRight",
    "Home",
    "End",
    "Ctrl+A",
    "Ctrl+C",
    "Ctrl+X",
    "Ctrl+V",
  ])("%s stays a text action and never reaches a file command", (label) => {
    const ctrl = label.startsWith("Ctrl+");
    const applied = editingKey(editing(), key({ key: ctrl ? label.slice(5) : label, ctrl }));

    expect(applied.key).toEqual({ kind: "text" });
    // No file-level intent is ever produced by an editing shortcut.
    expect(applied.command).toBeNull();
    expect(applied.draft.state).toBe("editing");
  });

  it("leaves a chord the editor does not own to the shell", () => {
    const draft = editing();
    for (const label of ["F6", "F5", "Tab"]) {
      const applied = editingKey(draft, key({ key: label }));
      expect(applied.key).toEqual({ kind: "command", id: label });
      expect(applied.command).toBeNull();
      expect(applied.draft).toEqual(draft);
    }
  });
});

describe("inline rename text editing", () => {
  it("replaces the selected stem when typing", () => {
    const applied = editingKey(editing("report.pdf"), key({ key: "x" }));

    expect(applied.draft.text).toBe("x.pdf");
    expect(applied.draft.selection).toEqual({ start: 1, end: 1, anchor: 1 });
    expect(applied.command).toBeNull();
  });

  it("backspaces and deletes around the caret", () => {
    const draft: InlineRenameDraft = {
      ...editing(),
      text: "a.txt",
      selection: { start: 0, end: 0, anchor: 0 },
    };
    const deleted = editingKey(draft, key({ key: "Delete" })).draft;
    expect(deleted.text).toBe(".txt");
    expect(deleted.selection).toEqual({ start: 0, end: 0, anchor: 0 });

    // Backspace at offset 0 has nothing to remove and must not panic or wrap
    // into the extension.
    const backspaced = editingKey(deleted, key({ key: "Backspace" })).draft;
    expect(backspaced.text).toBe(".txt");
    expect(backspaced.selection).toEqual({ start: 0, end: 0, anchor: 0 });
  });

  it("moves the caret with Home and End and extends with Shift+Arrow", () => {
    const atStart = editingKey(editing("report.pdf"), key({ key: "Home" })).draft;
    expect(atStart.selection).toEqual({ start: 0, end: 0, anchor: 0 });

    const atEnd = editingKey(atStart, key({ key: "End" })).draft;
    expect(atEnd.selection).toEqual({ start: 10, end: 10, anchor: 10 });

    const extended = editingKey(atEnd, key({ key: "ArrowLeft", shift: true })).draft;
    expect(selectionOf(extended)).toBe("f");
  });

  it("selects all on Ctrl+A and keeps the text for copy", () => {
    const all = editingKey(editing("report.pdf"), key({ key: "a", ctrl: true })).draft;
    expect(all.selection).toEqual({ start: 0, end: 10, anchor: 0 });
    expect(all.text).toBe("report.pdf");
  });
});

/**
 * Which row renders the editor is decided by `isRenameRow` — the production
 * predicate `FilePanel.tsx` calls per row — not by a basename or a rendered
 * position. (This replaced a same-shaped check on a dead `draftMatchesTarget`
 * export review round 1 found had no production caller.)
 */
describe("inline rename draft identity", () => {
  it("matches only the captured row, not an index or a basename", () => {
    const captured = target();
    expect(isRenameRow(captured, captured)).toBe(true);

    // A recycled `<Index>` row: same basename, same block of the view,
    // different listing identity.
    expect(isRenameRow(captured, target({ generation: 42 }))).toBe(false);
    expect(isRenameRow(captured, target({ source_id: 8 }))).toBe(false);
    expect(isRenameRow(captured, target({ tab: 9 }))).toBe(false);
    expect(isRenameRow(captured, target({ pane: "right" }))).toBe(false);
    expect(isRenameRow(captured, target({ index: 4 }))).toBe(false);
  });

  it("does not let a different row adopt the editor", () => {
    const captured = target();
    const other = target({ index: 9, name: "other.txt" });

    expect(isRenameRow(captured, other)).toBe(false);
    // The same basename at another position is still not the captured row.
    expect(isRenameRow(captured, target({ index: 9 }))).toBe(false);
    expect(isRenameRow(captured, captured)).toBe(true);
  });
});
