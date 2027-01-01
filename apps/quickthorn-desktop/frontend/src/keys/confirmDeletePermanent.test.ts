import { describe, expect, it } from "vitest";

import { ConfirmDeleteGate, offersPermanentDelete } from "./confirmDelete";

/** "Delete permanently" on a trash prompt: the fast way out of a huge trash. */
function gateRecording() {
  const calls: { id: string; args: unknown }[] = [];
  const deleted: string[] = [];
  const errors: (string | null)[] = [];
  const gate = new ConfirmDeleteGate(
    (id, args) => {
      calls.push({ id, args });
      return Promise.resolve(null);
    },
    {
      onPromptChange: () => {},
      onError: (message) => errors.push(message),
      onDeleted: (id) => deleted.push(id),
    },
  );
  return { gate, calls, deleted, errors };
}

describe("Delete permanently from a trash prompt", () => {
  it("is offered on trash prompts only", () => {
    expect(offersPermanentDelete("file.trash")).toBe(true);
    expect(offersPermanentDelete("file.delete_permanent")).toBe(false);
  });

  it("re-issues the same chosen set as a confirmed permanent delete", async () => {
    const { gate, calls, deleted } = gateRecording();
    gate.request({ commandId: "file.trash", target: "22671 items in /S/Test" }, gate.mark(1));

    await gate.acceptPermanent();

    expect(calls).toEqual([{ id: "file.delete_permanent", args: { confirmed: true } }]);
    expect(deleted).toEqual(["file.delete_permanent"]);
    expect(gate.pending()).toBeNull();
  });

  it("is refused like any stale confirmation when the listing moved", async () => {
    const { gate, calls, errors } = gateRecording();
    gate.request({ commandId: "file.trash", target: "22671 items in /S/Test" }, gate.mark(1));
    gate.noteListingInvalidated(1);

    await gate.acceptPermanent();

    expect(calls).toEqual([]);
    expect(errors.at(-1)).toContain("was not confirmed");
    expect(errors.at(-1)).not.toMatch(/permanent/i);
  });

  it("does nothing on a permanent-delete prompt", async () => {
    const { gate, calls } = gateRecording();
    gate.request({ commandId: "file.delete_permanent", target: "/a" }, gate.mark(1));

    await gate.acceptPermanent();

    expect(calls).toEqual([]);
    expect(gate.pending()).not.toBeNull();
  });
});
