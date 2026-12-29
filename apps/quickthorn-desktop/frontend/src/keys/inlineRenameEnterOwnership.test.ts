import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import { applyPaneRenameKey, beginPaneRename, type PaneRenameDraft } from "../panel/paneRenameDraft";
import type { InlineRenameKeyOutcome, RenameTarget } from "../panel/inlineRename";

/**
 * pane-inline-rename task 3.3 — **Enter owns the rename, not the launcher**.
 *
 * `pane-item-activation` landed `file.activate` on Enter. The inline rename
 * editor is rendered in the same pane and is focused while it is open, so the
 * two could both claim the key. The contract is:
 *
 * 1. Enter inside the editor submits exactly one rename and consumes the key
 *    (the editor path is what the DOM focus enters);
 * 2. the shell must not additionally route that key to the pane's activation
 *    feed;
 * 3. Enter outside the editor still activates — proven in
 *    `activationEnterOwnership.test.ts`, whose "editable text input" case is
 *    the same guard this path relies on.
 *
 * The decision layer is asserted by value; the shell's wiring and its
 * `preventDefault` are pinned against `main.tsx`'s source, the same way
 * `paneRenameShell.source.test.ts` pins the rest of the editor's wiring
 * (vitest's `node` environment cannot mount the shell).
 */
const shell = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
const panel = readFileSync(new URL("../panel/FilePanel.tsx", import.meta.url), "utf8");

function target(): RenameTarget {
  return {
    index: 2,
    generation: 17,
    source_id: 3,
    pane: "left",
    tab: 1,
    name: "runnable.sh",
    is_dir: false,
  };
}

function liveDraft(): PaneRenameDraft {
  const opened = beginPaneRename(null, target());
  if (opened.draft === null || opened.decision !== null) throw new Error("fixture");
  return opened.draft;
}

const enter = { key: "Enter", ctrl: false, shift: false, meta: false, isComposing: false };

/** The one command an Enter may produce, asserted as the decision layer's type. */
const submitCommand: InlineRenameKeyOutcome["command"] = { kind: "submit", name: "runnable.sh" };

describe("Enter inside the inline rename editor", () => {
  it("submits at most one rename command", () => {
    const first = applyPaneRenameKey(liveDraft(), enter);

    expect(first.command).toEqual(submitCommand);
    expect(first.draft.state).toBe("submitting");
    expect(first.draft.submittedText).toBe("runnable.sh");

    // Key repeat, a second press, or an IME commit that follows: still exactly
    // one command, so the launcher can never be handed a second Enter either.
    const repeated = applyPaneRenameKey(first.draft, enter);
    expect(repeated.command).toBeNull();
    expect(repeated.draft.state).toBe("submitting");
  });

  it("is wired from the panel's input to the shell, which prevents the default", () => {
    // The panel forwards the input's keydown to the shell-owned handler; the
    // input is what the DOM focuses, so this is the path Enter actually takes.
    expect(panel).toContain("onKeyDown={(event) => props.onRenameKey?.(event)}");
    expect(shell).toContain("onRenameKey={renameKeyDown}");

    const handler = shell.slice(shell.indexOf("function renameKeyDown"), shell.indexOf("async function submitRenameDraft"));
    expect(handler).not.toBe("");
    // A key the editor consumed is prevented by the shell before anything else
    // can see it — that is what stops the browser event from reaching the
    // pane's activation route.
    expect(handler).toContain("event.preventDefault()");
    // And a key it did not consume is deliberately left alone, so chords still
    // work while the editor is open.
    expect(handler).toContain("if (outcome.command === null)");
  });

  it("does not submit when the key is an IME composition commit", () => {
    const composing = applyPaneRenameKey(liveDraft(), { ...enter, isComposing: true });
    expect(composing.command).toBeNull();
    expect(composing.draft.state).toBe("live");
  });
});
