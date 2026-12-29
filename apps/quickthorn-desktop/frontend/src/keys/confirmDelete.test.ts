import { describe, expect, it } from "vitest";

import type { ApiError } from "../generated/api";
import {
  ConfirmDeleteGate,
  confirmDeleteTargetText,
  confirmableDeleteCommand,
  confirmationRequiredTarget,
  confirmedDeleteArgs,
  openConfirmDeletePrompt,
  type ConfirmDeleteRequest,
} from "./confirmDelete";

/** A refusal shaped exactly like `api.ts`'s `CoreError` — `.api` is the wire
 *  `ApiError`, which is the only thing this module is allowed to read. */
function coreError(api: ApiError): Error & { api: ApiError } {
  const err = new Error(api.action ? `${api.reason} — ${api.action}` : api.reason) as Error & {
    api: ApiError;
  };
  err.name = "CoreError";
  err.api = api;
  return err;
}

/** The refusal core really sends (`CoreError::ConfirmationRequired`, whose
 *  `Display` is the `reason` and whose `target` names every path). */
function confirmationRefusal(target: string): Error & { api: ApiError } {
  return coreError({
    kind: "ConfirmationRequired",
    reason: `permanent delete of \`${target}\` requires confirmation`,
    target,
    action: null,
  });
}

interface Recorder {
  gate: ConfirmDeleteGate;
  calls: { id: string; args: Record<string, unknown> | undefined }[];
  prompts: (ConfirmDeleteRequest | null)[];
  errors: (string | null)[];
  deleted: string[];
  /** Resolve the pending `execute` by hand, to test interleavings. */
  settle: (() => void)[];
}

function recorder(options: { failWith?: Error; manual?: boolean } = {}): Recorder {
  const calls: Recorder["calls"] = [];
  const prompts: Recorder["prompts"] = [];
  const errors: Recorder["errors"] = [];
  const deleted: string[] = [];
  const settle: (() => void)[] = [];
  const gate = new ConfirmDeleteGate(
    (id, args) => {
      calls.push({ id, args });
      if (options.failWith) return Promise.reject(options.failWith);
      if (options.manual) {
        return new Promise<null>((resolve) => settle.push(() => resolve(null)));
      }
      return Promise.resolve(null);
    },
    {
      onPromptChange: (request) => prompts.push(request),
      onError: (message) => errors.push(message),
      onDeleted: (id) => deleted.push(id),
    },
  );
  return { gate, calls, prompts, errors, deleted, settle };
}

const TARGET = "/home/u/work/beta.txt";
const MANY = "/home/u/work/alpha.txt, /home/u/work/beta.txt, /home/u/work/gamma.log";
const TAB = 3;
const OTHER_TAB = 4;

function ask(gate: ConfirmDeleteGate, target = TARGET, tab: number | null = TAB): boolean {
  return gate.request({ commandId: "file.delete_permanent", target }, gate.mark(tab));
}

describe("recognising core's refusal", () => {
  it("reads the target off a typed ConfirmationRequired refusal", () => {
    expect(confirmationRequiredTarget(confirmationRefusal(TARGET))).toBe(TARGET);
  });

  it("keeps every target core named, comma-joined, for a multi-target refusal", () => {
    expect(confirmationRequiredTarget(confirmationRefusal(MANY))).toBe(MANY);
  });

  /**
   * Discriminating fixture: the message text says "requires confirmation"
   * word for word, and the kind is a different one. Matching on text rather
   * than on `ApiErrorKind` would raise a delete-confirmation prompt for a
   * failure that has nothing to do with permanent delete.
   */
  it("does not match a different kind whose message mentions confirmation", () => {
    const impostor = coreError({
      kind: "Vfs",
      reason: "permanent delete of `/home/u/work/beta.txt` requires confirmation",
      target: TARGET,
      action: null,
    });
    expect(confirmationRequiredTarget(impostor)).toBeNull();
  });

  it("ignores failures that are not core refusals at all", () => {
    expect(confirmationRequiredTarget(new Error("boom"))).toBeNull();
    expect(confirmationRequiredTarget(undefined)).toBeNull();
    expect(confirmationRequiredTarget({ kind: "ConfirmationRequired" })).toBeNull();
  });

  /** A refusal of the right kind with no target names nothing — a prompt
   *  that cannot say what it would delete must not be raised. */
  it("declines a ConfirmationRequired refusal that names no target", () => {
    const nameless = coreError({
      kind: "ConfirmationRequired",
      reason: "permanent delete requires confirmation",
      target: null,
      action: null,
    });
    expect(confirmationRequiredTarget(nameless)).toBeNull();
  });

  /** Same rule for a present-but-empty target: an empty prompt would ask
   *  the user to confirm deleting nothing they can see. */
  it("declines a ConfirmationRequired refusal whose target is empty", () => {
    const empty = coreError({
      kind: "ConfirmationRequired",
      reason: "permanent delete requires confirmation",
      target: "",
      action: null,
    });
    expect(confirmationRequiredTarget(empty)).toBeNull();
  });
});

/**
 * `file.delete_permanent` and `file.trash` are the only commands whose args
 * accept `confirmed` (`DeletePermanentArgs` / `TrashArgs`, both denying
 * unknown fields). Re-dispatching `{confirmed: true}` at anything else would
 * be refused as `InvalidArguments` — and the prompt would have said "Delete
 * permanently?" (or "Delete to Trash?") about something that is not a delete.
 */
describe("which command this prompt is for", () => {
  it("claims file.delete_permanent", () => {
    expect(confirmableDeleteCommand("file.delete_permanent")).toBe(true);
  });

  it("claims file.trash too", () => {
    expect(confirmableDeleteCommand("file.trash")).toBe(true);
  });

  it("claims nothing else — not the other file commands", () => {
    expect(confirmableDeleteCommand("file.move")).toBe(false);
    expect(confirmableDeleteCommand("file.copy")).toBe(false);
    expect(confirmableDeleteCommand("file.delete")).toBe(false);
  });
});

describe("the confirmed re-dispatch's args", () => {
  /** `DeletePermanentArgs` denies unknown fields; `confirmed` is the only
   *  field it has, and confirmation is not a target list. */
  it("carries `confirmed: true` and nothing else", () => {
    expect(confirmedDeleteArgs()).toEqual({ confirmed: true });
    expect(Object.keys(confirmedDeleteArgs())).toEqual(["confirmed"]);
  });
});

/**
 * What the prompt puts on screen. The wire carries a single `String`, so a
 * count cannot be derived from it reliably (a file name may itself contain
 * ", "); what can be guaranteed is that nothing is dropped.
 */
describe("what the prompt shows", () => {
  it("shows a multi-target refusal whole — no truncation, no ellipsis", () => {
    const shown = confirmDeleteTargetText(MANY);
    expect(shown).toBe(MANY);
    for (const path of MANY.split(", ")) {
      expect(shown).toContain(path);
    }
    expect(shown).not.toContain("…");
  });

  /** Discriminating on length: a truncating implementation passes a short
   *  fixture and fails only on one longer than its limit. */
  it("shows a very long target list whole", () => {
    const long = Array.from({ length: 200 }, (_, i) => `/home/u/work/file-${i}.txt`).join(", ");
    expect(confirmDeleteTargetText(long)).toBe(long);
    expect(confirmDeleteTargetText(long).length).toBe(long.length);
  });
});

/**
 * The prompt must own focus the moment it appears: the user got here with the
 * keyboard, and a modal they have to click into is worse than the dead chord
 * this replaces.
 */
describe("opening the prompt's dialog", () => {
  function fakeDialog() {
    const calls: string[] = [];
    return {
      calls,
      dialog: {
        showModal: () => calls.push("showModal"),
        focus: () => calls.push("focus"),
      },
    };
  }

  it("shows the dialog modally and gives it focus", () => {
    const { calls, dialog } = fakeDialog();
    openConfirmDeletePrompt(dialog);
    expect(calls).toEqual(["showModal", "focus"]);
  });

  it("focuses the default action instead of the dialog when one is given (UX-14)", () => {
    const { calls, dialog } = fakeDialog();
    openConfirmDeletePrompt(dialog, { focus: () => calls.push("focus-default") });
    expect(calls).toEqual(["showModal", "focus-default"]);
  });

  it("is inert when the dialog has not mounted", () => {
    expect(() => openConfirmDeletePrompt(undefined)).not.toThrow();
  });
});

describe("raising the prompt", () => {
  it("names exactly what core named, and dispatches nothing yet", () => {
    const r = recorder();

    expect(ask(r.gate, MANY)).toBe(true);

    expect(r.gate.pending()).toEqual({ commandId: "file.delete_permanent", target: MANY });
    expect(r.prompts.at(-1)).toEqual({ commandId: "file.delete_permanent", target: MANY });
    expect(r.calls).toEqual([]);
  });

  /**
   * The concrete hazard: the prompt is raised *by* the permanent-delete
   * chord, so a second refusal must not replace the open prompt's target
   * (which is what an accept then deletes) nor stack a second prompt.
   */
  it("refuses a second refusal while a prompt is already open, and says so", () => {
    const r = recorder();
    ask(r.gate);

    const second = ask(r.gate, MANY);

    expect(second).toBe(false);
    expect(r.gate.pending()?.target).toBe(TARGET);
    expect(r.calls).toEqual([]);
    // A keypress that round-tripped to core and vanished with no statusbar
    // text reads as a frozen window.
    expect(r.errors.at(-1)).toContain(TARGET);
  });

  /**
   * Accepting closes the prompt before it dispatches, so chords reach the
   * panes again while the confirmed delete is still in flight — a second
   * permanent delete pressed in that window is refused by core against a
   * directory that is mid-delete. That refusal must not raise a prompt over
   * the delete the user already confirmed.
   */
  it("refuses a refusal that arrives while a confirmed delete is still in flight", async () => {
    const r = recorder({ manual: true });
    ask(r.gate);
    const accepting = r.gate.accept();
    expect(r.gate.pending()).toBeNull();

    const raised = ask(r.gate, MANY);

    expect(raised).toBe(false);
    expect(r.gate.pending()).toBeNull();
    expect(r.calls).toHaveLength(1);
    expect(r.errors.at(-1)).toBeTruthy();

    r.settle.forEach((done) => done());
    await accepting;
  });
});

describe("dismissing", () => {
  it("closes the prompt and dispatches nothing at all", () => {
    const r = recorder();
    ask(r.gate);

    r.gate.dismiss();

    expect(r.gate.pending()).toBeNull();
    expect(r.prompts.at(-1)).toBeNull();
    expect(r.calls).toEqual([]);
    expect(r.deleted).toEqual([]);
  });

  /** Nothing open, nothing said: a spurious `onPromptChange(null)` would
   *  close a prompt that some other path is about to raise. */
  it("is inert when no prompt is open", () => {
    const r = recorder();
    r.gate.dismiss();
    expect(r.calls).toEqual([]);
    expect(r.prompts).toEqual([]);
  });
});

describe("accepting", () => {
  it("re-issues the same command id with `confirmed: true`", async () => {
    const r = recorder();
    ask(r.gate);

    await r.gate.accept();

    expect(r.calls).toEqual([{ id: "file.delete_permanent", args: { confirmed: true } }]);
    expect(r.gate.pending()).toBeNull();
    expect(r.deleted).toEqual(["file.delete_permanent"]);
  });

  /** Enter is held / pressed twice before the round trip lands. One prompt,
   *  one permanent delete — never two queued jobs. */
  it("dispatches once even when accepted repeatedly before it settles", async () => {
    const r = recorder({ manual: true });
    ask(r.gate);

    const first = r.gate.accept();
    const second = r.gate.accept();
    expect(r.calls).toHaveLength(1);

    r.settle.forEach((done) => done());
    await Promise.all([first, second]);

    expect(r.calls).toEqual([{ id: "file.delete_permanent", args: { confirmed: true } }]);
    expect(r.deleted).toEqual(["file.delete_permanent"]);
  });

  it("is inert when no prompt is open", async () => {
    const r = recorder();
    await r.gate.accept();
    expect(r.calls).toEqual([]);
  });

  it("reports a refusal of the confirmed re-dispatch instead of claiming success", async () => {
    const r = recorder({ failWith: new Error("nothing is chosen") });
    ask(r.gate);

    await r.gate.accept();

    expect(r.errors.at(-1)).toBe("nothing is chosen");
    expect(r.deleted).toEqual([]);
    expect(r.gate.pending()).toBeNull();
  });
});

/**
 * `file.delete_permanent` takes no target list on the wire by design
 * (`DeletePermanentArgs` carries `confirmed` alone), so a confirmed
 * re-dispatch deletes whatever core resolves *then*. These are the guards
 * that keep that equal to what the prompt named.
 */
describe("staleness — a command executed", () => {
  it("does not raise a prompt whose target another command may already have moved", () => {
    const r = recorder();
    const mark = r.gate.mark(TAB);
    // A cursor/selection command dispatched before the delete lands after
    // core had already resolved (and named) the delete's targets.
    r.gate.noteExecution();

    const raised = r.gate.request({ commandId: "file.delete_permanent", target: TARGET }, mark);

    expect(raised).toBe(false);
    expect(r.gate.pending()).toBeNull();
    expect(r.calls).toEqual([]);
    expect(r.errors.at(-1)).toContain(TARGET);
  });

  it("refuses to confirm once another command has executed under the open prompt", async () => {
    const r = recorder();
    ask(r.gate);
    r.gate.noteExecution();

    await r.gate.accept();

    expect(r.calls).toEqual([]);
    expect(r.deleted).toEqual([]);
    expect(r.gate.pending()).toBeNull();
    expect(r.errors.at(-1)).toContain(TARGET);
  });

  /** Discriminating counterpart to both cases above: with nothing else
   *  executed, the very same sequence confirms and dispatches. */
  it("confirms normally when nothing else executed in between", async () => {
    const r = recorder();
    expect(ask(r.gate)).toBe(true);

    await r.gate.accept();

    expect(r.calls).toEqual([{ id: "file.delete_permanent", args: { confirmed: true } }]);
  });

  /** The confirmed delete is itself an execution; the shell noting it must
   *  not poison the *next* prompt. */
  it("lets a fresh prompt be raised after an earlier delete executed", async () => {
    const r = recorder();
    ask(r.gate);
    await r.gate.accept();
    r.gate.noteExecution();

    expect(ask(r.gate, MANY)).toBe(true);
    expect(r.gate.pending()?.target).toBe(MANY);
  });
});

/**
 * The witness `noteExecution` cannot see: core's listing ids
 * (`quickthorn_core::listing::EntryId`) are bare slot indices, and a watch `Rescan`
 * rebuilds a tab's table without preserving them
 * (`crates/quickthorn-core/src/session.rs:1305`). The reconciliation that clears
 * a stale cursor/selection (`Tab::sync_enumeration_epoch`) is lazy — only
 * command bodies reach it — while `Workspace::chosen_paths` reads the
 * unreconciled tab. So a rescan under an open prompt can silently re-point
 * the chosen set at unrelated rows with no command having executed.
 *
 * A listing invalidation is the shell's only witness of that, so it must
 * refuse the confirmation too.
 */
describe("staleness — the listing was invalidated", () => {
  it("refuses to confirm when the prompt's tab was invalidated while it was open", async () => {
    const r = recorder();
    ask(r.gate);

    r.gate.noteListingInvalidated(TAB);
    await r.gate.accept();

    expect(r.calls).toEqual([]);
    expect(r.deleted).toEqual([]);
    expect(r.gate.pending()).toBeNull();
    expect(r.errors.at(-1)).toContain(TARGET);
  });

  it("does not raise a prompt whose tab was invalidated while core was answering", () => {
    const r = recorder();
    const mark = r.gate.mark(TAB);
    r.gate.noteListingInvalidated(TAB);

    const raised = r.gate.request({ commandId: "file.delete_permanent", target: TARGET }, mark);

    expect(raised).toBe(false);
    expect(r.calls).toEqual([]);
    expect(r.errors.at(-1)).toContain(TARGET);
  });

  /**
   * Discriminating fixture: the *other* pane churning must not disarm the
   * prompt, or a busy background directory makes the chord unusable again —
   * the defect this whole group exists to fix. Only the tab whose chosen set
   * a delete would resolve against counts.
   */
  it("ignores an invalidation of a tab the prompt is not about", async () => {
    const r = recorder();
    ask(r.gate);

    r.gate.noteListingInvalidated(OTHER_TAB);
    await r.gate.accept();

    expect(r.calls).toEqual([{ id: "file.delete_permanent", args: { confirmed: true } }]);
    expect(r.deleted).toEqual(["file.delete_permanent"]);
  });

  /** When the shell could not say which tab the delete concerned, every
   *  invalidation counts — an unknown tab must fail safe, not fail open. */
  it("treats any invalidation as disqualifying when the tab is unknown", async () => {
    const r = recorder();
    expect(ask(r.gate, TARGET, null)).toBe(true);

    r.gate.noteListingInvalidated(OTHER_TAB);
    await r.gate.accept();

    expect(r.calls).toEqual([]);
    expect(r.errors.at(-1)).toContain(TARGET);
  });
});
