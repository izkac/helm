import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import type { ApiError } from "../generated/api";
import {
  ConfirmDeleteGate,
  confirmDeleteReasonText,
  confirmDeleteWording,
  offersPermanentDelete,
  confirmableDeleteCommand,
  confirmationRequiredReason,
  type ConfirmDeleteRequest,
} from "./confirmDelete";

/**
 * `file.trash` confirmation (delta: os-trash / desktop-config-ui — group 3).
 *
 * `confirmDelete.test.ts` is guarded and could not be extended in place (its
 * own "claims nothing else — not trash" assertion is now stale — see this
 * unit's final report). These tests cover the trash-specific behaviour
 * net-new: both ids being confirmable, `reason` extraction/plumbing, and the
 * command-keyed wording, none of which the guarded suite exercises.
 */

/** Same shape as `confirmDelete.test.ts`'s own `coreError` helper. */
function coreError(api: ApiError): Error & { api: ApiError } {
  const err = new Error(api.action ? `${api.reason} — ${api.action}` : api.reason) as Error & {
    api: ApiError;
  };
  err.name = "CoreError";
  err.api = api;
  return err;
}

const TARGET = "/home/u/work/beta.txt";
const FALLBACK_REASON =
  "`/home/u/work/beta.txt` cannot go to the trash and would be permanently deleted; confirm to proceed";

function trashRefusal(target: string, reason: string): Error & { api: ApiError } {
  return coreError({ kind: "ConfirmationRequired", reason, target, action: null });
}

describe("file.trash is confirmable alongside file.delete_permanent", () => {
  it("claims file.trash", () => {
    expect(confirmableDeleteCommand("file.trash")).toBe(true);
  });

  it("still claims file.delete_permanent", () => {
    expect(confirmableDeleteCommand("file.delete_permanent")).toBe(true);
  });

  /** Discriminating: a third file command must not inherit this by accident. */
  it("still claims nothing else", () => {
    expect(confirmableDeleteCommand("file.move")).toBe(false);
    expect(confirmableDeleteCommand("file.copy")).toBe(false);
    expect(confirmableDeleteCommand("file.delete")).toBe(false);
  });
});

describe("extracting core's reason", () => {
  it("reads the reason off a typed ConfirmationRequired refusal", () => {
    expect(confirmationRequiredReason(trashRefusal(TARGET, FALLBACK_REASON))).toBe(
      FALLBACK_REASON,
    );
  });

  /** Discriminating fixture: kind differs from ConfirmationRequired even
   *  though the reason text is the same string. */
  it("does not read a reason off a different refusal kind", () => {
    const impostor = coreError({ kind: "Vfs", reason: FALLBACK_REASON, target: TARGET, action: null });
    expect(confirmationRequiredReason(impostor)).toBeNull();
  });

  it("ignores failures that are not core refusals at all", () => {
    expect(confirmationRequiredReason(new Error("boom"))).toBeNull();
    expect(confirmationRequiredReason(undefined)).toBeNull();
  });

  it("declines an empty reason", () => {
    expect(confirmationRequiredReason(trashRefusal(TARGET, ""))).toBeNull();
  });
});

describe("the reason the prompt shows", () => {
  // Scoped to file.trash (F-group-3 review, fix round 1): the
  // permanent-delete prompt must render exactly what it rendered before
  // `reason` existed — core's PermanentDelete wording restates the prompt's
  // own title/warning, so showing it too would be a redundant paragraph.
  it("shows a present reason whole, unabridged, for file.trash", () => {
    expect(confirmDeleteReasonText("file.trash", FALLBACK_REASON)).toBe(FALLBACK_REASON);
  });

  it("hides core's internal ordinary-trash refusal sentence (UX-14)", () => {
    expect(confirmDeleteReasonText("file.trash", "delete to trash of `/C/Users/me/a.txt` requires confirmation")).toBeNull();
    expect(confirmDeleteReasonText("file.trash", "delete to trash of `/C/a, /C/b` requires confirmation")).toBeNull();
  });

  it("shows nothing for an absent reason on file.trash", () => {
    expect(confirmDeleteReasonText("file.trash", undefined)).toBeNull();
  });

  it("shows nothing for an empty reason on file.trash", () => {
    expect(confirmDeleteReasonText("file.trash", "")).toBeNull();
  });

  /** Discriminating: a present, non-empty reason must still be suppressed
   *  for file.delete_permanent — the failure mode this fix round exists to
   *  close (a redundant "permanent delete of X requires confirmation"
   *  paragraph under a prompt that already says "Delete permanently?"). */
  it("shows nothing for file.delete_permanent even when a reason is present", () => {
    expect(confirmDeleteReasonText("file.delete_permanent", FALLBACK_REASON)).toBeNull();
  });
});

describe("wording is keyed on the command id", () => {
  it("file.trash makes Enter -> Trash explicit and never claims permanence", () => {
    const wording = confirmDeleteWording("file.trash");
    expect(wording.title).toBe("Delete to Trash?");
    expect(wording.badge).toBe("Recoverable · Trash");
    expect(wording.acceptLabel).toBe("Move to Trash");
    expect(wording.warning).toContain("Enter");
    expect(wording.warning.toLowerCase()).toContain("trash");
    expect(wording.hint).toContain("Enter");
    expect(wording.hint.toLowerCase()).toContain("trash");
    expect(wording.warning.toLowerCase()).not.toContain("cannot be undone");
    expect(wording.warning.toLowerCase()).not.toContain("permanent");
    expect(wording.danger).toBe(false);
  });

  // A network share has no Trash: core names such items in its reason, and the
  // dialog must not promise "Recoverable" above it. The wording covers a mixed
  // selection too, so it speaks of the items the reason names.
  it.each([
    "`/share/a.txt` cannot go to the OS trash and would be permanently deleted; confirmation is required",
    "`/share/Trash/a.txt` cannot go to the OS trash and would be permanently deleted; confirmation is required",
  ])("file.trash says the delete is permanent where there is no Trash: %s", (reason) => {
    const wording = confirmDeleteWording("file.trash", reason);
    expect(wording.title).toBe("Delete permanently?");
    expect(wording.badge).toBe("Permanent · No Trash here");
    expect(wording.warning).toContain("cannot be undone");
    expect(wording.warning).toContain("any other selected items go to Trash");
    expect(wording.acceptLabel).toBe("Delete");
    expect(wording.danger).toBe(true);
    expect(confirmDeleteReasonText("file.trash", reason)).toBe(reason);
    expect(offersPermanentDelete("file.trash", reason)).toBe(false);
  });

  it("file.delete_permanent makes Enter -> permanent delete unmistakable", () => {
    const wording = confirmDeleteWording("file.delete_permanent");
    expect(wording.title).toBe("Delete permanently?");
    expect(wording.badge).toBe("Permanent · Skips Trash");
    expect(wording.acceptLabel).toBe("Delete permanently");
    expect(wording.warning).toContain("Enter");
    expect(wording.warning).toContain("cannot be undone");
    expect(wording.warning.toLowerCase()).toContain("permanently");
    expect(wording.hint).toContain("Enter");
    expect(wording.hint.toLowerCase()).toContain("permanently");
    expect(wording.danger).toBe(true);
  });

  /** Discriminating: the two wordings must actually differ across every visual/copy slot. */
  it("the two commands' wordings differ", () => {
    const trash = confirmDeleteWording("file.trash");
    const permanent = confirmDeleteWording("file.delete_permanent");
    expect(trash).not.toEqual(permanent);
    expect(trash.acceptLabel).not.toBe(permanent.acceptLabel);
    expect(trash.badge).not.toBe(permanent.badge);
    expect(trash.hint).not.toBe(permanent.hint);
  });
});

describe("the gate carries reason through to the prompt request unchanged", () => {
  function recorder() {
    const prompts: (ConfirmDeleteRequest | null)[] = [];
    const gate = new ConfirmDeleteGate(
      async () => null,
      {
        onPromptChange: (request) => prompts.push(request),
        onError: () => {},
        onDeleted: () => {},
      },
    );
    return { gate, prompts };
  }

  it("raises a file.trash prompt naming the fallback reason whole", () => {
    const { gate, prompts } = recorder();

    const raised = gate.request(
      { commandId: "file.trash", target: TARGET, reason: FALLBACK_REASON },
      gate.mark(3),
    );

    expect(raised).toBe(true);
    expect(gate.pending()).toEqual({
      commandId: "file.trash",
      target: TARGET,
      reason: FALLBACK_REASON,
    });
    expect(prompts.at(-1)).toEqual({
      commandId: "file.trash",
      target: TARGET,
      reason: FALLBACK_REASON,
    });
  });

  it("re-issues file.trash confirmed on accept, same as a permanent delete", async () => {
    const calls: { id: string; args: Record<string, unknown> | undefined }[] = [];
    const deleted: string[] = [];
    const gate = new ConfirmDeleteGate(
      (id, args) => {
        calls.push({ id, args });
        return Promise.resolve(null);
      },
      { onPromptChange: () => {}, onError: () => {}, onDeleted: (id) => deleted.push(id) },
    );
    gate.request({ commandId: "file.trash", target: TARGET, reason: FALLBACK_REASON }, gate.mark(3));

    await gate.accept();

    expect(calls).toEqual([{ id: "file.trash", args: { confirmed: true } }]);
    expect(deleted).toEqual(["file.trash"]);
  });

  it("dismissing a file.trash prompt dispatches nothing", () => {
    const { gate } = recorder();
    gate.request({ commandId: "file.trash", target: TARGET, reason: FALLBACK_REASON }, gate.mark(3));

    gate.dismiss();

    expect(gate.pending()).toBeNull();
  });
});

/**
 * The shell's prompt wiring, asserted structurally — `environment: "node"`
 * cannot render `main.tsx`, and the real-webview e2e cannot see this either:
 * the Playwright shim's synthetic events and locator answers were caught
 * reporting a dismissed-looking UI under a deliberately no-op `onDismiss`
 * (both the dialog-count and re-arm probes passed against the broken
 * wiring). A prompt whose Cancel never reaches `gate.dismiss()` leaves
 * `pending()` set and every workspace chord suppressed — so the wiring line
 * itself is the contract, in the same source-reading idiom as
 * `quickview.test.ts` and `PaneSplitter.test.ts`.
 */
describe("main.tsx wires the prompt to the gate", () => {
  const mainSource = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");

  it("Cancel reaches ConfirmDeleteGate.dismiss()", () => {
    expect(mainSource).toContain("onDismiss={() => confirmDeleteGate.dismiss()}");
  });

  it("Accept reaches ConfirmDeleteGate.accept()", () => {
    expect(mainSource).toContain("onAccept={() => void confirmDeleteGate.accept()}");
  });
});
