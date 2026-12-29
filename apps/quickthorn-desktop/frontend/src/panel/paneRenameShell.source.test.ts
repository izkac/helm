import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import {
  applyPaneRenameKey,
  beginPaneRename,
  suspendPaneRenameDraft,
  type PaneRenameDraft,
} from "./paneRenameDraft";
import type { RenameTarget } from "./inlineRename";

/**
 * The shell wiring is not renderable under `environment: "node"` (vitest cannot
 * mount a `.tsx`), so the assertions that the *shell* actually carries the draft
 * — rather than a row keeping it — are pinned against `main.tsx`'s source the
 * same way `FilePanel.inlineRename.source.test.ts` pins the panel's markup.
 * The decisions themselves are covered by value in `paneRenameDraft.test.ts`.
 */
const shell = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");

function target(overrides: Partial<RenameTarget> = {}): RenameTarget {
  return {
    index: 6,
    generation: 33,
    source_id: 4,
    pane: "left",
    tab: 2,
    name: "notes.md",
    is_dir: false,
    ...overrides,
  };
}

const enter = { key: "Enter", ctrl: false, shift: false, meta: false, isComposing: false };

function liveDraft(): PaneRenameDraft {
  const opened = beginPaneRename(null, target());
  if (opened.draft === null || opened.decision !== null) throw new Error("fixture");
  return opened.draft;
}

describe("the shell owns the one draft", () => {
  it("keeps the draft in shell state rather than on a positional row", () => {
    expect(shell).toContain("const [renameDraft, setRenameDraft] = createSignal<PaneRenameDraft | null>(null)");
    // The draft is projected into the panel, and the panel's editor only
    // renders when the captured identity still resolves to the row.
    expect(shell).toContain("renaming={paneRenameEditorFor(renameDraft())}");
    expect(panel).toContain("isRenameRow(captured, {");
    expect(panel).toContain("generation: captured.generation,");
  });

  it("wires the editor's keys and text to the shell, not to the row", () => {
    expect(shell).toContain("onRenameKey={renameKeyDown}");
    expect(shell).toContain("onRenameText={renameTextChanged}");
    // The input's value is the draft's text — the shell's one copy.
    expect(panel).toContain("value={props.renaming?.text ?? entry().row.name}");
  });

  it("suspends on a scroll that would recycle the edited row", () => {
    // The scroller's own handler stays pinned to `fetchWindow` (the chrome
    // wiring audit owns that shape), so the recycle is witnessed by the editor
    // leaving the DOM instead: scrolling the captured row out of the rendered
    // window unmounts it.
    expect(shell).toContain("onRenameEditorUnmounted={() => renameScrolled()}");
    expect(panel).toContain("onRenameEditorUnmounted?.()");
    expect(panel).toContain("new MutationObserver");
    // The audit-pinned handler is untouched.
    expect(panel).toContain("onScroll={() => void fetchWindow()}");
  });

  it("suspends rather than discards when the pointer leaves the row", () => {
    expect(shell).toContain('suspendRename("left-the-row")');
    expect(shell).toContain('suspendRename("pane-navigation")');
    expect(shell).toContain('suspendRename("tab-closed")');
    // The editor's own clicks stop at the input.
    expect(panel).toContain("onClick={(event) => event.stopPropagation()}");
  });

  it("exposes Resume and Discard as real buttons", () => {
    expect(shell).toContain("Resume rename");
    expect(shell).toContain("Discard");
    expect(shell).toContain("resumeInlineRename");
    expect(shell).toContain("discardInlineRename");
    expect(shell).toContain("paneRenameStatus(renameDraft())");
  });

  it("reconciles a refresh through a read-only object-identity query", () => {
    // The pane reports the row its window holds at the captured index; the
    // shell asks core before adopting it.
    expect(shell).toContain("onRenameRowResolved={noteRenameRow}");
    // The captured index is absolute and the window is a bounded slice, so the
    // pane resolves it through the shared addressing helper rather than reading
    // it out of the slice.
    expect(panel).toContain("addressListingRow(");
    expect(panel).toContain(
      'address.kind === "missing" ? null : renameTarget(captured.index, address.row)',
    );
    expect(shell).toContain("reconcilePaneRename(");
    // Review round 1, finding 4: validation must not mutate cursor, marks or
    // selection, so it uses the read-only query instead of the mutating
    // `select.context_prepare`.
    expect(shell).toContain("RenameTargetValidate:");
    const confirm = shell.indexOf("async function confirmRenameContinuity");
    expect(confirm, "the shell must have one continuity check").toBeGreaterThan(-1);
    const confirmBody = shell.slice(confirm, confirm + 2200);
    expect(
      confirmBody,
      "the refresh reconciliation path must not mutate the selection",
    ).not.toContain("select.context_prepare");
    expect(confirmBody).toContain("RenameTargetValidate:");
    // The decision is the production identity check, keyed on core's token —
    // never on the basename.
    expect(shell).toContain("sameCapturedRenameTarget(current, answer)");
    expect(shell).not.toContain("result.ContextScope.name === draft.target.name");
  });

  it("reveals the captured row instead of calling it missing when it scrolled away", () => {
    // The row leaving the rendered window is not evidence it is gone: the pane
    // reports nothing for it, and the shell's own reveal call moves the listing
    // back so the editor can exist again.
    expect(panel).toContain("addressListingRow(");
    expect(panel).toContain("if (address.kind === \"reveal\") {");
    // The revealer travels over the same pane/tab registration as the resolver.
    expect(panel).toContain("onCleanup(publisher(props.side, props.tab, resolve, revealListingIndex))");
    expect(panel).toContain("function revealListingIndex(index: number)");
    expect(shell).toContain("revealRenameRow(target.pane, target.tab, target.index)");
    expect(shell).toContain(
      "revealRenameRow(draft.target.pane, draft.target.tab, draft.target.index)",
    );
    // Resume returns to the draft's own tab (and pane) first, through the
    // existing tabstrip path.
    expect(shell).toContain("await activateTab(draft.target.tab)");
    expect(shell).toContain("workspaceShowsTab(draft.target.pane, draft.target.tab)");
  });

  it("captures the context menu's own row, not the cursor row", () => {
    // A right-click never moves the cursor, so Rename on a non-cursor row must
    // take its identity from the pane that renders that row.
    expect(shell).toContain("resolveRenameTarget(intent.side, intent.tab, intent.index)");
    expect(shell).toContain("if (requiresInlineRename(id))");
    expect(shell).toContain("registerRenameRowResolver={registerRenameRowResolver}");
    expect(panel).toContain("props.registerRenameRowResolver");
    expect(panel).toContain("onCleanup(publisher(props.side, props.tab, resolve, revealListingIndex))");
  });

  it("routes Shift+F6 and shell chrome through one inline-rename entry point", () => {
    // Both the chord path and the fn-bar/palette/context-menu path land here.
    expect(shell).toContain("onNeedsRename: () => openInlineRenameFromChrome()");
    expect(shell).toContain("onNeedsRename: () => {");
    expect(shell).toContain("openInlineRenameFromChrome");
    // Opening never dispatches on its own: submit is the only gateway call,
    // and it carries the captured identity.
    expect(shell).toContain('coreCommands.execute("file.rename"');
    expect(shell).toContain("index: target.index");
    expect(shell).toContain("generation: target.generation");
    expect(shell).toContain("source_id: target.source_id");
  });

  it("forgets the last-reported row when a draft opens or resumes", () => {
    // A report is evidence for the draft that was live when it arrived. The
    // second editor in a session must not be judged against the first one's
    // row: that report can carry an older listing generation, and asking core
    // to confirm a superseded generation refuses a row the user is looking at.
    expect(shell).toContain("function forgetRenameRow()");
    const open = shell.indexOf("function openInlineRename(");
    expect(open, "the shell must have one open entry point").toBeGreaterThan(-1);
    expect(shell.slice(open, open + 1200)).toContain("forgetRenameRow();");
    const resume = shell.indexOf("async function resumeInlineRename(");
    expect(resume, "the shell must have one resume entry point").toBeGreaterThan(-1);
    expect(shell.slice(resume, resume + 2200)).toContain("forgetRenameRow();");
  });

  /**
   * Review round 1: the previous version of this test asserted a call that
   * lives in the mkdir/create dialog path (`submitNamedCommand`), so it did not
   * test the editor at all. The editor does send whatever the user typed —
   * including an empty name — and CORE refuses it, which is the spec's
   * behaviour ("Invalid names and preflight collisions SHALL retain the draft
   * with an accessible error"). This pins that chain instead of pretending
   * there is a frontend guard.
   */
  it("submits the editor's raw text and lets core refuse an empty name", () => {
    const submit = shell.indexOf("async function submitRenameDraft");
    expect(submit, "the shell must have one rename submission").toBeGreaterThan(-1);
    const body = shell.slice(submit, submit + 1800);
    // No frontend guard: the typed name goes to core verbatim.
    expect(body).not.toMatch(/trim\(\)\.length|name\.length === 0|if \(name === ""\)/);
    expect(body).toContain('coreCommands.execute("file.rename"');
    expect(body).toContain("name,");
    // A refusal from core is what keeps the draft, with the entered text.
    expect(shell).toContain("settlePaneRename(current, err)");
    // The named-command guard the old assertion really named is still there,
    // on the dialog path where it belongs.
    expect(shell).toMatch(/confirmedNameArgs\(rawName\)/);
  });

  it("follows the submitted job to a real outcome instead of claiming success", () => {
    // Review round 1, finding 3: the state NAME is not enough. `quickthorn-ops`
    // reports a one-target rename that failed or was skipped as
    // `CompletedWithErrors`, so the shell hands the whole report over and the
    // draft module decides on the counters.
    expect(shell).toContain("settlePaneRenameJob(draft, {");
    expect(shell).toContain("state: job.state as PaneRenameJobState");
    expect(shell).toContain("failure_count: job.failure_count");
    expect(shell).toContain("skipped: job.skipped");
    // The existing queue card owns conflict resolution — no second surface.
    expect(shell).toContain("queue.job(draft.job)()");
    expect(shell).not.toContain("renameConflict");
    // A preflight refusal keeps the draft and shows the inline error.
    expect(shell).toContain("settlePaneRename(current, err)");
  });
});

describe("one draft per workspace, by value", () => {
  it("keeps the first draft when a second rename starts", () => {
    const first = liveDraft();
    const second = beginPaneRename(first, target({ index: 0, name: "other.txt" }));

    expect(second.decision).toBe("resolve-existing");
    expect(second.draft?.target.index).toBe(6);
    expect(second.draft?.text).toBe("notes.md");
  });

  it("leaves a suspended draft parked through an unrelated refresh", () => {
    const parked = suspendPaneRenameDraft({ ...liveDraft(), text: "edited.md" }, "scrolled");
    // Suspension is not discard: identity and text both survive for Resume.
    expect(parked.state).toBe("suspended");
    expect(parked.text).toBe("edited.md");
    expect(parked.target).toEqual(target());
  });

  it("has exactly one submit per live draft", () => {
    const submitted = applyPaneRenameKey(liveDraft(), enter);
    expect(submitted.command).toEqual({ kind: "submit", name: "notes.md" });
    expect(applyPaneRenameKey(submitted.draft, enter).command).toBeNull();
  });
});

describe("UX-08: a sibling arrival never strands the draft", () => {
  it("asks core about an empty captured index instead of parking the draft as missing", () => {
    const compact = shell.replace(/\s+/g, "");
    expect(compact).toContain("voidconfirmRenameContinuity(draft,null);");
    expect(compact).not.toContain("reconcilePaneRename(draft,null,false)");
  });

  it("reattaches to where core found the object, not to the reported row", () => {
    const confirm = shell.slice(shell.indexOf("async function confirmRenameContinuity"));
    const compact = confirm.replace(/\s+/g, "");
    expect(compact).toContain("index:identity.index??row.index");
    expect(compact).toContain("index:answer.index,generation:answer.generation,entry_token:answer.entry_token");
    // A confirmation that changes nothing must not re-trigger itself.
    expect(compact).toContain(
      "if(confirmed&&current.target.index===answer.index&&current.target.generation===answer.generation&&current.target.entry_token===answer.entry_token){return;}",
    );
  });
});
