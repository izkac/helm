import { describe, expect, it } from "vitest";

import type { RenameTarget } from "./inlineRename";
import {
  beginPaneRename,
  reconcilePaneRename,
  sameCapturedRenameTarget,
  suspendPaneRenameDraft,
  type PaneRenameContinuity,
  type PaneRenameDraft,
} from "./paneRenameDraft";

function target(overrides: Partial<RenameTarget> = {}): RenameTarget {
  return {
    index: 2,
    generation: 50,
    source_id: 8,
    pane: "left",
    tab: 1,
    name: "invoice.pdf",
    is_dir: false,
    entry_token: "oid:000000000000000a0000000000000000000000000000000000000000000000",
    ...overrides,
  };
}

function liveDraft(text?: string): PaneRenameDraft {
  const opened = beginPaneRename(null, target());
  if (opened.draft === null || opened.decision !== null) throw new Error("fixture");
  return { ...opened.draft, text: text ?? opened.draft.text };
}

/**
 * The authoritative answer core gives for one captured target, exactly as
 * `main.tsx`'s `confirmRenameContinuity` builds it from
 * `Query::RenameTargetValidate`. Review round 1, finding 5: these fixtures are
 * **not** a stubbed flag — every assertion below runs the real production
 * check (`sameCapturedRenameTarget`, which `reconcilePaneRename` consumes)
 * against answers core can really produce, and the rejected candidate differs
 * from the accepted one only in the field the rule keys on.
 */
function coreAnswer(
  draft: PaneRenameDraft,
  row: RenameTarget | null,
  overrides: Partial<PaneRenameContinuity> = {},
): PaneRenameContinuity {
  if (row == null) {
    return {
      resolved: false,
      pane: draft.target.pane,
      tab: draft.target.tab,
      generation: draft.target.generation,
      source_id: draft.target.source_id,
      name: draft.target.name,
      entry_token: "",
      index: draft.target.index,
      ...overrides,
    };
  }
  return {
    resolved: true,
    pane: row.pane,
    tab: row.tab,
    name: row.name,
    index: row.index,
    // The same object, re-read under a newer listing generation.
    generation: row.generation,
    source_id: row.source_id,
    entry_token: row.entry_token ?? "",
    ...overrides,
  };
}

/** `main.tsx`'s `confirmRenameContinuity` shape: core's answer → the boolean. */
function coreConfirms(draft: PaneRenameDraft, row: RenameTarget | null): boolean {
  return sameCapturedRenameTarget(draft, coreAnswer(draft, row));
}

describe("refresh reconciliation", () => {
  it("reattaches to the same object when core confirms continuity across a bump", () => {
    const draft = liveDraft();
    // The listing landed a batch, so the generation moved on; the object at
    // the captured index is still the same entry.
    const refreshed = target({ generation: 57 });
    const outcome = reconcilePaneRename(draft, refreshed, coreConfirms(draft, refreshed));

    expect(outcome.action).toBe("keep");
    expect(outcome.draft.state).toBe("live");
    expect(outcome.draft.text).toBe("invoice.pdf");
    // The captured basename and text are never rewritten from the listing.
    expect(outcome.draft.text).toBe(draft.text);
    // The refreshed identity is adopted only through the confirmed check.
    expect(outcome.draft.target.generation).toBe(57);
    expect(outcome.draft.target.source_id).toBe(8);
    expect(outcome.draft.target.entry_token).toBe(refreshed.entry_token);
  });

  it("follows the same object to its new index when a sibling arrival shifts rows (UX-08)", () => {
    const draft = liveDraft();
    // A sibling sorted before invoice.pdf arrived: core found the captured
    // token one row further down under the new generation.
    const located = target({ index: 3, generation: 58 });
    const answer = coreAnswer(draft, located);
    expect(answer.index).toBe(3);
    const outcome = reconcilePaneRename(draft, located, sameCapturedRenameTarget(draft, answer));

    expect(outcome.action).toBe("keep");
    expect(outcome.draft.state).toBe("live");
    expect(outcome.draft.target.index).toBe(3);
    expect(outcome.draft.target.generation).toBe(58);
    expect(outcome.draft.target.entry_token).toBe(draft.target.entry_token);
    expect(outcome.draft.text).toBe("invoice.pdf");
  });

  it("suspends with a reason when the row is gone from the listing", () => {
    const outcome = reconcilePaneRename(liveDraft("edited.pdf"), null, false);

    expect(outcome.action).toBe("suspend");
    expect(outcome.draft.state).toBe("suspended");
    // The draft text is kept for copy/discard; it is never retargeted.
    expect(outcome.draft.text).toBe("edited.pdf");
    expect(outcome.draft.target).toEqual(target());
    expect(outcome.reason).toBe("missing");
  });

  it("refuses to reattach when a recycled row shares the index and basename but not the identity", () => {
    const draft = liveDraft();
    // The trap `reconcile.rs` names: same position, same basename, different
    // object — a different source generation, a different listing source and,
    // above all, a different object token.
    const recycled = target({ generation: 57, source_id: 9, entry_token: "oid:beef" });
    const outcome = reconcilePaneRename(draft, recycled, coreConfirms(draft, recycled));

    expect(outcome.action).toBe("suspend");
    expect(outcome.reason).toBe("recycled");
    expect(outcome.draft.text).toBe("invoice.pdf");
    expect(outcome.draft.target).toEqual(target());
  });

  /**
   * The exact case review round 1 found unhandled: the replacement wears the
   * captured basename at the captured index, in the same pane, tab and listing
   * source, and only core's object token says it is a different object. A check
   * that compared `ContextScope.name` (the old production code) accepts it.
   */
  it("suspends when the same basename at the same index is a different object", () => {
    const draft = liveDraft();
    const impostor = target({ generation: 57, entry_token: "oid:cafe" });
    expect(
      coreConfirms(draft, impostor),
      "the fixture must discriminate: only the object token differs",
    ).toBe(false);

    const outcome = reconcilePaneRename(draft, impostor, coreConfirms(draft, impostor));
    expect(outcome.action).toBe("suspend");
    expect(outcome.reason).toBe("recycled");
    expect(outcome.draft.target).toEqual(target());
    expect(outcome.draft.text).toBe("invoice.pdf");
  });

  it.each([
    ["a different basename at the same index", target({ name: "other.pdf" })],
    ["the same basename from another tab", target({ tab: 4 })],
    ["the same basename in the other pane", target({ pane: "right" })],
    ["the same basename with no object token", target({ entry_token: undefined })],
  ])("refuses to reattach after %s", (_label, candidate) => {
    const draft = liveDraft("edited.pdf");
    expect(
      coreConfirms(draft, candidate),
      "the production check must refuse this candidate",
    ).toBe(false);
    const outcome = reconcilePaneRename(draft, candidate, coreConfirms(draft, candidate));

    expect(outcome.action).toBe("suspend");
    expect(outcome.draft.state).toBe("suspended");
    // Nothing about the draft moved to the candidate.
    expect(outcome.draft.target).toEqual(target());
  });

  it("trusts core's refusal even when the candidate looks identical", () => {
    const draft = liveDraft();
    const looksTheSame = target({ generation: 57 });
    // Core answered `same_object: false` for the same row — the shape a
    // superseded slot or a token the listing never minted produces.
    const outcome = reconcilePaneRename(draft, looksTheSame, false);

    expect(outcome.action).toBe("suspend");
    expect(outcome.reason).toBe("recycled");
    expect(outcome.draft.text).toBe("invoice.pdf");
  });

  it("does not move a suspended draft and does not resurrect it", () => {
    const parked = suspendPaneRenameDraft(liveDraft("edited.pdf"), "scrolled");
    const outcome = reconcilePaneRename(parked, target({ generation: 57 }), true);

    expect(outcome.action).toBe("keep");
    expect(outcome.draft).toBe(parked);
    expect(outcome.draft.state).toBe("suspended");
  });
});

describe("the continuity check keys on core's object evidence", () => {
  const draft = liveDraft();

  it("refuses a token minted for a superseded generation", () => {
    // Core refuses a stale generation outright (it answers `same_object:
    // false`), and the check must not reattach on the strength of a token
    // alone.
    expect(
      sameCapturedRenameTarget(
        draft,
        coreAnswer(draft, target({ generation: 57 }), { resolved: false, entry_token: "" }),
      ),
    ).toBe(false);
  });

  it("refuses when core answers a different source", () => {
    expect(
      sameCapturedRenameTarget(draft, coreAnswer(draft, target({ generation: 57, source_id: 9 }))),
    ).toBe(false);
  });

  it("refuses a token that no longer matches, even with every other field equal", () => {
    expect(
      sameCapturedRenameTarget(
        draft,
        coreAnswer(draft, target({ generation: 57, entry_token: "oid:dead" })),
      ),
    ).toBe(false);
  });

  it("accepts the same object re-read under a newer generation", () => {
    expect(sameCapturedRenameTarget(draft, coreAnswer(draft, target({ generation: 57 })))).toBe(
      true,
    );
  });
});
