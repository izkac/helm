import { beforeEach, describe, expect, it, vi } from "vitest";

import type { ApiError, ChordResolution } from "../generated/api";

// The boundary is mocked, not the logic: what is under test is the sequence
// state machine — when a chord is accumulated, when it is cleared, and what
// gets dispatched — which is the only key-handling the frontend is allowed to
// have. Resolution itself belongs to core and is tested there.
const queryMock = vi.fn();
const executeMock = vi.fn();
vi.mock("../api", () => ({
  query: (...args: unknown[]) => queryMock(...args),
}));
vi.mock("../coreCommandGateway", () => ({
  execute: (...args: unknown[]) => executeMock(...args),
  executeFavoriteActivation: async (args: Record<string, unknown>, chord?: string) => ({
    response: await executeMock("hotlist.go", args, chord),
    context: args.context ?? { source: { pane: "right", tab: 27, route_generation: 4 }, other: { pane: "left", tab: 3, route_generation: 12 } },
  }),
}));

const { ChordResolver } = await import("./resolver");

function resolves(resolution: ChordResolution) {
  queryMock.mockResolvedValueOnce({ ChordResolution: resolution });
}

function press(key: string, mods: Record<string, boolean> = {}) {
  return { key, ctrlKey: false, altKey: false, shiftKey: false, ...mods };
}

function heldPress(key: string, code: string) {
  return { ...press(key), code };
}

it("settles a selection preview only after its actual command succeeds or refuses", async () => {
  const settled = vi.fn(); const resolver = new ChordResolver({onWillExecute:() => settled});
  let finish!: () => void;
  executeMock.mockImplementationOnce(() => new Promise<void>(resolve => {finish=resolve;}));
  resolves({Command:{id:"select.toggle",args:{}}});
  const pending = resolver.feed(press("Insert"));
  await vi.waitFor(() => expect(executeMock).toHaveBeenCalledTimes(1));
  expect(settled).not.toHaveBeenCalled(); finish(); await pending;
  expect(settled.mock.calls).toEqual([[true]]);
  executeMock.mockRejectedValueOnce(new Error("fixture refusal"));
  resolves({Command:{id:"select.toggle_size",args:{}}});
  expect(await resolver.feed(press(" "))).toMatchObject({kind:"failed"});
  expect(settled.mock.calls).toEqual([[true],[false]]);
});

it("settles every absorbed movement preview when its combined dispatch lands", async () => {
  const completions: ReturnType<typeof vi.fn>[] = [];
  const releases: Array<() => void> = [];
  executeMock.mockImplementation(() => new Promise<void>(resolve => releases.push(resolve)));
  const resolver = new ChordResolver({onWillExecute:() => { const done=vi.fn(); completions.push(done); return done; }});
  resolves({Command:{id:"cursor.down",args:{}}});
  const event = heldPress("ArrowDown","ArrowDown");
  const first = resolver.feed(event);
  await vi.waitFor(() => expect(releases).toHaveLength(1));
  const second = resolver.feed(event), third = resolver.feed(event);
  await vi.waitFor(() => expect(completions).toHaveLength(3));
  releases[0]!(); await vi.waitFor(() => expect(releases).toHaveLength(2));
  expect(completions[0]).toHaveBeenCalledWith(true);
  expect(completions[1]).not.toHaveBeenCalled(); expect(completions[2]).not.toHaveBeenCalled();
  releases[1]!(); await Promise.all([first,second,third]);
  for (const done of completions) expect(done.mock.calls).toEqual([[true]]);
});

it("forwards the actual resolved candidate as binding origin before clearing its sequence", async () => {
  const resolver = new ChordResolver();
  resolves("Pending");
  await resolver.feed(press("k", { ctrlKey: true }));
  resolves({ Command: { id: "nav.parent", args: {} } });
  await resolver.feed(press("j", { altKey: true }));
  expect(executeMock).toHaveBeenCalledWith("nav.parent", {}, "Ctrl+K, Alt+J");
  expect(resolver.sequence).toEqual([]);
});

beforeEach(() => {
  queryMock.mockReset();
  executeMock.mockReset();
  executeMock.mockResolvedValue(undefined);
});

describe("feeding chords to core", () => {
  it("dispatches the command core resolved", async () => {
    resolves({ Command: { id: "nav.parent", args: {} } });
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("Backspace"));

    expect(queryMock).toHaveBeenCalledWith({ ResolveChord: { sequence: ["Backspace"] } });
    expect(executeMock).toHaveBeenCalledWith("nav.parent", {}, "Backspace");
    expect(outcome).toEqual({ kind: "executed", id: "nav.parent" });
    expect(resolver.sequence).toEqual([]);
  });

  /**
   * The multi-key case core exists to support. The frontend holds the
   * *sequence*, never a keymap — and it holds it only because core said
   * "Pending".
   */
  it("accumulates a pending prefix and resolves it on the next key", async () => {
    const resolver = new ChordResolver();

    resolves("Pending");
    const first = await resolver.feed(press("k", { ctrlKey: true }));
    expect(first).toEqual({ kind: "pending", sequence: ["Ctrl+K"] });
    expect(resolver.sequence).toEqual(["Ctrl+K"]);
    expect(executeMock).not.toHaveBeenCalled();

    resolves({ Command: { id: "some.command", args: {} } });
    const second = await resolver.feed(press("s", { ctrlKey: true }));

    // The whole sequence is re-sent, which is what lets core own the state
    // machine rather than the frontend replicating it.
    expect(queryMock).toHaveBeenLastCalledWith({
      ResolveChord: { sequence: ["Ctrl+K", "Ctrl+S"] },
    });
    expect(second).toEqual({ kind: "executed", id: "some.command" });
    expect(resolver.sequence).toEqual([]);
  });

  /**
   * A user who typed a prefix and then something unrelated has abandoned the
   * sequence. Holding on would make the *next* key resolve against a stale
   * prefix — a keyboard that acts on something typed several keystrokes ago.
   */
  it("clears the sequence when a chord turns out to be unbound", async () => {
    const resolver = new ChordResolver();
    resolves("Pending");
    await resolver.feed(press("k", { ctrlKey: true }));

    resolves("Unbound");
    const outcome = await resolver.feed(press("z"));

    expect(outcome).toEqual({ kind: "unbound", sequence: ["Ctrl+K", "Z"] });
    expect(resolver.sequence).toEqual([]);
    expect(executeMock).not.toHaveBeenCalled();
  });

  it("does nothing at all for a bare modifier", async () => {
    const resolver = new ChordResolver();
    const outcome = await resolver.feed(press("Control", { ctrlKey: true }));

    expect(outcome).toEqual({ kind: "ignored" });
    expect(queryMock).not.toHaveBeenCalled();
  });

  /**
   * Regression: core defaults a missing `PageArgs.rows` to 1 — "PgDn moves
   * one row", indistinguishable from broken. The page size is viewport
   * geometry, which only the frontend knows, so the resolver injects the
   * active pane's visible row count when the binding carried no `rows`.
   */
  it("injects the measured page size into cursor.page_down", async () => {
    resolves({ Command: { id: "cursor.page_down", args: undefined } });
    const resolver = new ChordResolver({ pageRows: () => 36 });

    const outcome = await resolver.feed(press("PageDown"));

    expect(executeMock).toHaveBeenCalledWith("cursor.page_down", { rows: 36 }, "PgDn");
    expect(outcome).toEqual({ kind: "executed", id: "cursor.page_down", rows: 36 });
  });

  it("measures the pane addressed by a row-less page command", async () => {
    resolves({ Command: { id: "cursor.page_down", args: { pane: "right" } } });
    const pageRows = vi.fn((pane?: "left" | "right") =>
      pane === "right" ? 31 : 7,
    );
    const resolver = new ChordResolver({ pageRows });

    const outcome = await resolver.feed(press("PageDown"));

    expect(pageRows).toHaveBeenCalledWith("right");
    expect(executeMock).toHaveBeenCalledWith("cursor.page_down", {
      pane: "right",
      rows: 31,
    }, "PgDn");
    expect(outcome).toEqual({
      kind: "executed",
      id: "cursor.page_down",
      pane: "right",
      rows: 31,
    });
  });

  it("keeps an explicit rows from the binding over the measured page size", async () => {
    resolves({ Command: { id: "cursor.page_up", args: { rows: 5 } } });
    const resolver = new ChordResolver({ pageRows: () => 36 });

    await resolver.feed(press("PageUp"));

    expect(executeMock).toHaveBeenCalledWith("cursor.page_up", { rows: 5 }, "PgUp");
  });

  it("leaves page commands alone when no page size is measurable yet", async () => {
    resolves({ Command: { id: "cursor.page_down", args: undefined } });
    const resolver = new ChordResolver({ pageRows: () => undefined });

    await resolver.feed(press("PageDown"));

    expect(executeMock).toHaveBeenCalledWith("cursor.page_down", undefined, "PgDn");
  });

  it("does not inject page rows into non-page commands", async () => {
    resolves({ Command: { id: "cursor.down", args: undefined } });
    const resolver = new ChordResolver({ pageRows: () => 36 });

    await resolver.feed(press("ArrowDown"));

    expect(executeMock).toHaveBeenCalledWith("cursor.down", undefined, "Down");
  });

  it("reports an unbound chord without dispatching anything", async () => {
    resolves("Unbound");
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("q"));

    expect(outcome).toEqual({ kind: "unbound", sequence: ["Q"] });
    expect(executeMock).not.toHaveBeenCalled();
  });

  /**
   * A failed resolution must not strand a half-typed sequence: the next key
   * would then resolve against a prefix the user has no way to see or clear.
   */
  it("clears the sequence when resolution itself fails", async () => {
    const resolver = new ChordResolver();
    resolves("Pending");
    await resolver.feed(press("k", { ctrlKey: true }));

    queryMock.mockRejectedValueOnce(new Error("bridge is gone"));
    const outcome = await resolver.feed(press("s", { ctrlKey: true }));

    expect(outcome).toEqual({ kind: "failed", message: "bridge is gone" });
    expect(resolver.sequence).toEqual([]);
  });

  it("reports a command that failed to execute, having cleared the sequence", async () => {
    resolves({ Command: { id: "nav.enter", args: {} } });
    executeMock.mockRejectedValueOnce(new Error("no such tab"));
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("Enter"));

    expect(outcome).toEqual({ kind: "failed", message: "no such tab" });
    expect(resolver.sequence).toEqual([]);
  });

  it("abandons a partial sequence on reset", async () => {
    const resolver = new ChordResolver();
    resolves("Pending");
    await resolver.feed(press("k", { ctrlKey: true }));
    expect(resolver.sequence).toEqual(["Ctrl+K"]);

    resolver.reset();
    expect(resolver.sequence).toEqual([]);
  });

  /**
   * Two panes must not share a pending prefix. Making the sequence instance
   * state rather than a module variable is what prevents it, so it is worth
   * one test.
   */
  it("keeps sequences separate between resolvers", async () => {
    const one = new ChordResolver();
    const two = new ChordResolver();

    resolves("Pending");
    await one.feed(press("k", { ctrlKey: true }));

    expect(one.sequence).toEqual(["Ctrl+K"]);
    expect(two.sequence).toEqual([]);
  });
});

describe("name-requiring file commands", () => {
  it("returns needsName for file.mkdir without executing", async () => {
    resolves({ Command: { id: "file.mkdir", args: {} } });
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("F7"));

    expect(outcome).toEqual({ kind: "needsName", id: "file.mkdir" });
    expect(executeMock).not.toHaveBeenCalled();
    expect(resolver.sequence).toEqual([]);
  });

  it("returns needsRename for file.rename without executing", async () => {
    resolves({ Command: { id: "file.rename", args: {} } });
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("F6", { shiftKey: true }));

    // Shift+F6 opens the row's inline editor (`pane-inline-rename`), not the
    // generic NameArgs dialog: the draft carries the captured row identity.
    expect(outcome).toEqual({ kind: "needsRename", id: "file.rename" });
    expect(executeMock).not.toHaveBeenCalled();
  });

  // UX-02: Alt+F5 / Num + / Num - carry no argument; they open a dialog.
  it.each([
    ["file.pack", press("F5", { altKey: true })],
    ["select.pattern", heldPress("+", "NumpadAdd")],
    ["select.pattern_deselect", heldPress("-", "NumpadSubtract")],
  ] as const)("returns needsName for %s without executing", async (id, event) => {
    resolves({ Command: { id, args: {} } });
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(event);

    expect(outcome).toEqual({ kind: "needsName", id });
    expect(executeMock).not.toHaveBeenCalled();
    expect(resolver.sequence).toEqual([]);
  });

  it("returns needsName for file.create without executing", async () => {
    resolves({ Command: { id: "file.create", args: {} } });
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("F4", { shiftKey: true }));

    expect(outcome).toEqual({ kind: "needsName", id: "file.create" });
    expect(executeMock).not.toHaveBeenCalled();
    expect(resolver.sequence).toEqual([]);
  });

  it("executes file.copy immediately without a name prompt", async () => {
    resolves({ Command: { id: "file.copy", args: {} } });
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("F5"));

    expect(executeMock).toHaveBeenCalledWith("file.copy", {}, "F5");
    expect(outcome).toEqual({ kind: "executed", id: "file.copy" });
  });

  it("executes file.move and file.delete_permanent without a name prompt", async () => {
    const resolver = new ChordResolver();

    resolves({ Command: { id: "file.move", args: {} } });
    expect(await resolver.feed(press("F6"))).toEqual({
      kind: "executed",
      id: "file.move",
    });
    expect(executeMock).toHaveBeenCalledWith("file.move", {}, "F6");

    resolves({ Command: { id: "file.delete_permanent", args: {} } });
    expect(await resolver.feed(press("Delete", { shiftKey: true }))).toEqual({
      kind: "executed",
      id: "file.delete_permanent",
    });
    expect(executeMock).toHaveBeenCalledWith("file.delete_permanent", {}, "Shift+Delete");
  });
});

/**
 * Permanent delete (tasks 7.1-7.3). The shell has no opinion about whether a
 * delete needs confirming — it dispatches, and only core's typed refusal
 * turns the outcome into a prompt.
 */
describe("permanent delete confirmation", () => {
  /** The shipped `Shift+Delete` binding carries no args at all. */
  function resolvesBareDelete() {
    queryMock.mockResolvedValueOnce({
      ChordResolution: { Command: { id: "file.delete_permanent" } },
    });
  }

  function refusal(target: string) {
    const err = new Error(`permanent delete of \`${target}\` requires confirmation`) as Error & {
      api: ApiError;
    };
    err.name = "CoreError";
    err.api = {
      kind: "ConfirmationRequired",
      reason: err.message,
      target,
      action: null,
    };
    return err;
  }

  it("turns core's typed refusal into needsConfirmation naming core's target", async () => {
    resolvesBareDelete();
    executeMock.mockRejectedValueOnce(refusal("/w/left/beta.txt"));
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("Delete", { shiftKey: true }));

    // The chord dispatched with no args — core reads that as unconfirmed.
    expect(executeMock).toHaveBeenCalledWith("file.delete_permanent", undefined, "Shift+Delete");
    expect(outcome).toEqual({
      kind: "needsConfirmation",
      id: "file.delete_permanent",
      target: "/w/left/beta.txt",
    });
    expect(resolver.sequence).toEqual([]);
  });

  it("carries every target of a multi-target refusal, unabridged", async () => {
    const target = "/w/left/alpha.txt, /w/left/beta.txt, /w/left/gamma.log";
    resolvesBareDelete();
    executeMock.mockRejectedValueOnce(refusal(target));
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("Delete", { shiftKey: true }));

    expect(outcome).toEqual({
      kind: "needsConfirmation",
      id: "file.delete_permanent",
      target,
    });
  });

  /**
   * Task 7.3, and the reason it is a *resolver* test: the difference between
   * this case and the one above is nothing but what core answered. With
   * `confirm_permanent_delete` off core stops refusing, the delete simply
   * executes, and no prompt is reachable. The shell never asks what the
   * setting is — asserted below, since a `Query::Settings` here would mean
   * the shell had taken over the policy.
   */
  it("executes with no prompt when core does not refuse (setting off)", async () => {
    resolvesBareDelete();
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("Delete", { shiftKey: true }));

    expect(outcome).toEqual({ kind: "executed", id: "file.delete_permanent" });
    expect(outcome.kind).not.toBe("needsConfirmation");
    expect(queryMock).toHaveBeenCalledTimes(1);
    expect(queryMock).toHaveBeenCalledWith({
      ResolveChord: { sequence: ["Shift+Delete"] },
    });
  });

  it("does not query the settings store on the refused path either", async () => {
    resolvesBareDelete();
    executeMock.mockRejectedValueOnce(refusal("/w/left/beta.txt"));
    const resolver = new ChordResolver();

    await resolver.feed(press("Delete", { shiftKey: true }));

    expect(queryMock).toHaveBeenCalledTimes(1);
    expect(queryMock).not.toHaveBeenCalledWith("Settings");
  });

  /**
   * The prompt is keyed on the command as well as the kind. Core has two
   * producers of `ConfirmationRequired` today (`file.delete_permanent`,
   * `file.trash`), but a third would otherwise inherit a "Delete
   * permanently?" prompt and a re-dispatch of `{confirmed: true}` into a
   * schema that denies unknown fields.
   */
  it("does not offer the delete prompt for a different command's confirmation", async () => {
    queryMock.mockResolvedValueOnce({
      ChordResolution: { Command: { id: "file.move" } },
    });
    executeMock.mockRejectedValueOnce(refusal("/w/left/beta.txt"));
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("Delete"));

    expect(outcome.kind).toBe("failed");
    expect(outcome).not.toHaveProperty("target");
  });

  /** Any other refusal stays a plain failure — the prompt is for one kind. */
  it("reports an unrelated refusal as failed, not as a confirmation", async () => {
    const err = new Error("nothing is chosen") as Error & { api: ApiError };
    err.name = "CoreError";
    err.api = { kind: "NothingChosen", reason: "nothing is chosen", target: null, action: null };
    resolvesBareDelete();
    executeMock.mockRejectedValueOnce(err);
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("Delete", { shiftKey: true }));

    expect(outcome).toEqual({ kind: "failed", message: "nothing is chosen" });
  });
});

describe("hotlist.go name-needed", () => {
  it("favorites quick access dispatches a targeted hotlist.go binding without opening the picker", async () => {
    const args = { id: "favorite-archive" };
    resolves({ Command: { id: "hotlist.go", args } });
    const context = { source: { pane: "right", tab: 27, route_generation: 4 }, other: { pane: "left", tab: 3, route_generation: 12 } };
    const receipt = { intent: "bound-archive", status: "opened", tab: context.source.tab };
    executeMock.mockResolvedValueOnce({ FolderOpen: receipt });
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("h", { altKey: true, shiftKey: true }));

    expect(outcome).toEqual({ kind: "executed", id: "hotlist.go", folderOpen: receipt });
    expect(executeMock.mock.calls.map((call) => call.slice(0, 2))).toEqual([["hotlist.go", args]]);
    expect(resolver.sequence).toEqual([]);
  });

  it("hands a bound pair, group or Undo open result to place feedback instead of dropping it", async () => {
    const seen: unknown[] = [];
    const results = [
      { PairOpen: { id: "pair-a", mode: "new_tabs", swapped: false, undo_available: true,
        left: { pane: "left", outcome: { kind: "opened", tab: 1 } }, right: { pane: "right", outcome: { kind: "opened", tab: 2 } } } },
      { GroupOpen: { group_id: "g", pane: "left", eligible: 0, entries: [], not_attempted: 0, skipped_pair_ids: [], skipped_pairs: 0, undo_available: false } },
      { UndoOpen: { focus: "left", reactivated: [], tabs: [] } },
    ];
    for (const [index, id] of ["hotlist.go", "hotlist.open_group", "hotlist.undo_open"].entries()) {
      resolves({ Command: { id, args: id === "hotlist.go" ? { id: "pair-a" } : {} } });
      executeMock.mockResolvedValueOnce(results[index]);
      const resolver = new ChordResolver({ onPlaceResult: result => seen.push(result) });
      const outcome = await resolver.feed(press("h", { altKey: true, shiftKey: true }));
      expect(outcome).toMatchObject({ kind: "executed", id });
    }
    expect(seen).toEqual(results);
  });

  it("does not offer place feedback for an ordinary folder result", async () => {
    const seen: unknown[] = [];
    resolves({ Command: { id: "hotlist.go", args: { id: "favorite-archive" } } });
    executeMock.mockResolvedValueOnce({ FolderOpen: { intent: "i", status: "opened", tab: 1 } });
    await new ChordResolver({ onPlaceResult: result => seen.push(result) }).feed(press("h", { altKey: true, shiftKey: true }));
    expect(seen).toEqual([]);
  });

  it("returns needsHotlist without executing when the chord resolves to hotlist.go", async () => {
    resolves({ Command: { id: "hotlist.go", args: {} } });
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("d", { ctrlKey: true }));

    expect(outcome).toEqual({ kind: "needsHotlist" });
    expect(executeMock).not.toHaveBeenCalled();
    expect(resolver.sequence).toEqual([]);
  });

  it("does not return needsName for hotlist.go (picker, not generic prompt)", async () => {
    resolves({ Command: { id: "hotlist.go", args: {} } });
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("d", { ctrlKey: true }));

    expect(outcome.kind).not.toBe("needsName");
    expect(outcome.kind).toBe("needsHotlist");
  });
});

describe("executed outcome pane carry", () => {
  it("carries pane=left from chord args on panel.drive_menu", async () => {
    resolves({ Command: { id: "panel.drive_menu", args: { pane: "left" } } });
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("F1", { altKey: true }));

    expect(executeMock).toHaveBeenCalledWith("panel.drive_menu", { pane: "left" }, "Alt+F1");
    expect(outcome).toEqual({
      kind: "executed",
      id: "panel.drive_menu",
      pane: "left",
    });
  });

  it("carries pane=right from chord args on panel.drive_menu", async () => {
    resolves({ Command: { id: "panel.drive_menu", args: { pane: "right" } } });
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("F2", { altKey: true }));

    expect(outcome).toEqual({
      kind: "executed",
      id: "panel.drive_menu",
      pane: "right",
    });
    // Discriminating: left vs right must differ — a bug that always
    // reported "left" would pass the left-only case.
    expect(outcome).not.toEqual({
      kind: "executed",
      id: "panel.drive_menu",
      pane: "left",
    });
  });

  it("omits pane when args have no pane field", async () => {
    resolves({ Command: { id: "nav.parent", args: {} } });
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("Backspace"));

    expect(outcome).toEqual({ kind: "executed", id: "nav.parent" });
    expect(outcome).not.toHaveProperty("pane");
  });
});

describe("resolving one command per physical movement-key hold", () => {
  it("combines held grid arrows as vertical steps so Compact can cross columns", async () => {
    const resolver = new ChordResolver({ verticalStep: () => 3 });
    const down = heldPress("ArrowDown", "ArrowDown");
    resolves({ Command: { id: "cursor.down", args: undefined } });
    await resolver.feed(down);
    const repeats = [resolver.feed({ ...down, repeat: true }), resolver.feed({ ...down, repeat: true })];
    await vi.waitFor(() => expect(queryMock).toHaveBeenCalledTimes(1));
    resolver.release(down);
    await Promise.all(repeats);
    expect(executeMock.mock.calls.map(([id, args]) => [id, args])).toEqual([
      ["cursor.down", undefined], ["cursor.down", { rows: 2 }],
    ]);
  });

  function deferredQuery() {
    let resolve!: (value: unknown) => void;
    let reject!: (reason: unknown) => void;
    const promise = new Promise<unknown>((land, fail) => {
      resolve = land;
      reject = fail;
    });
    return { promise, reject, resolve };
  }

  it("shares the first in-flight resolution across repeats of the same hold", async () => {
    let landResolution!: (value: unknown) => void;
    queryMock.mockImplementationOnce(
      () => new Promise((resolve) => (landResolution = resolve)),
    );
    const resolver = new ChordResolver();
    const event = heldPress("ArrowDown", "ArrowDown");

    const first = resolver.feed(event);
    const repeat = resolver.feed(event);

    expect(queryMock).toHaveBeenCalledTimes(1);
    landResolution({
      ChordResolution: { Command: { id: "cursor.down", args: {} } },
    });
    await expect(Promise.all([first, repeat])).resolves.toEqual([
      { kind: "executed", id: "cursor.down", rows: 1 },
      { kind: "executed", id: "cursor.down", rows: 1 },
    ]);
    expect(executeMock).toHaveBeenCalledTimes(2);
  });

  it("resolves again after keyup and honors a rebind between holds", async () => {
    const resolver = new ChordResolver();
    const event = heldPress("ArrowDown", "ArrowDown");
    resolves({ Command: { id: "cursor.down", args: {} } });
    await resolver.feed(event);

    resolver.release(event);
    resolves({ Command: { id: "cursor.up", args: {} } });
    await resolver.feed(event);

    expect(queryMock).toHaveBeenCalledTimes(2);
    expect(executeMock.mock.calls.map(([id]) => id)).toEqual([
      "cursor.down",
      "cursor.up",
    ]);
  });

  it("uses the physical code to release a key whose reported key changed", async () => {
    const resolver = new ChordResolver();
    resolves({ Command: { id: "cursor.down", args: {} } });
    await resolver.feed(heldPress("j", "KeyJ"));

    resolver.release(heldPress("J", "KeyJ"));
    resolves({ Command: { id: "cursor.up", args: {} } });
    await resolver.feed(heldPress("j", "KeyJ"));

    expect(queryMock).toHaveBeenCalledTimes(2);
  });

  it("clears all held movement resolutions on reset or a non-movement feed", async () => {
    const resolver = new ChordResolver();
    const down = heldPress("ArrowDown", "ArrowDown");
    resolves({ Command: { id: "cursor.down", args: {} } });
    await resolver.feed(down);

    resolves({ Command: { id: "select.toggle", args: {} } });
    await resolver.feed(heldPress("Insert", "Insert"));
    resolves({ Command: { id: "cursor.down", args: {} } });
    await resolver.feed(down);

    resolver.reset();
    resolves({ Command: { id: "cursor.down", args: {} } });
    await resolver.feed(down);

    expect(queryMock).toHaveBeenCalledTimes(4);
  });

  it.each([
    ["Pending", "pending"],
    ["Unbound", "unbound"],
  ] as const)("does not cache a %s resolution", async (resolution, outcome) => {
    const resolver = new ChordResolver();
    const event = heldPress("ArrowDown", "ArrowDown");
    resolves(resolution);
    await expect(resolver.feed(event)).resolves.toMatchObject({ kind: outcome });
    resolves(resolution);
    await resolver.feed(event);

    expect(queryMock).toHaveBeenCalledTimes(2);
  });

  it("does not cache a navigation key rebound to a non-movement command", async () => {
    const resolver = new ChordResolver();
    const event = heldPress("ArrowDown", "ArrowDown");
    resolves({ Command: { id: "select.toggle", args: {} } });
    await resolver.feed(event);
    resolves({ Command: { id: "select.toggle", args: {} } });
    await resolver.feed(event);

    expect(queryMock).toHaveBeenCalledTimes(2);
    expect(executeMock).toHaveBeenCalledTimes(2);
  });

  it("continues a shared Pending resolution with the repeated chord", async () => {
    const firstQuery = deferredQuery();
    const secondQuery = deferredQuery();
    queryMock
      .mockImplementationOnce(() => firstQuery.promise)
      .mockImplementationOnce(() => secondQuery.promise);
    const resolver = new ChordResolver();
    const down = heldPress("ArrowDown", "ArrowDown");

    const first = resolver.feed(down);
    const repeat = resolver.feed(down);
    expect(queryMock).toHaveBeenCalledTimes(1);

    firstQuery.resolve({ ChordResolution: "Pending" });
    await expect(first).resolves.toEqual({ kind: "pending", sequence: ["Down"] });
    await vi.waitFor(() =>
      expect(queryMock).toHaveBeenLastCalledWith({
        ResolveChord: { sequence: ["Down", "Down"] },
      }),
    );
    secondQuery.resolve({
      ChordResolution: { Command: { id: "cursor.down", args: {} } },
    });
    await expect(repeat).resolves.toMatchObject({ kind: "executed", id: "cursor.down" });
  });

  it("retains a Pending prefix that resolves after keyup", async () => {
    const pendingQuery = deferredQuery();
    queryMock.mockImplementationOnce(() => pendingQuery.promise);
    const resolver = new ChordResolver();
    const down = heldPress("ArrowDown", "ArrowDown");

    const first = resolver.feed(down);
    resolver.release(down);
    pendingQuery.resolve({ ChordResolution: "Pending" });

    await expect(first).resolves.toEqual({ kind: "pending", sequence: ["Down"] });
    expect(resolver.sequence).toEqual(["Down"]);
    resolves({ Command: { id: "cursor.up", args: {} } });
    await resolver.feed(heldPress("ArrowUp", "ArrowUp"));
    expect(queryMock).toHaveBeenLastCalledWith({
      ResolveChord: { sequence: ["Down", "Up"] },
    });
  });

  it("resolves a repeat ordinarily after an unresolved non-movement intervention", async () => {
    const resolver = new ChordResolver();
    const down = heldPress("ArrowDown", "ArrowDown");
    const insert = heldPress("Insert", "Insert");
    resolves({ Command: { id: "cursor.down", args: {} } });
    await resolver.feed(down);

    const interventionQuery = deferredQuery();
    queryMock.mockImplementationOnce(() => interventionQuery.promise);
    const intervention = resolver.feed(insert);
    const repeat = resolver.feed(down);
    expect(queryMock).toHaveBeenCalledTimes(2);

    interventionQuery.resolve({
      ChordResolution: { Command: { id: "select.toggle", args: {} } },
    });
    resolves({ Command: { id: "cursor.down", args: {} } });
    await expect(intervention).resolves.toMatchObject({
      kind: "executed",
      id: "select.toggle",
    });
    await expect(repeat).resolves.toMatchObject({ kind: "executed", id: "cursor.down" });
    expect(queryMock).toHaveBeenCalledTimes(3);
  });

  it.each(["release", "reset"] as const)(
    "keeps a newer hold cached when an old query rejects after %s",
    async (resetKind) => {
      const oldQuery = deferredQuery();
      const newQuery = deferredQuery();
      queryMock
        .mockImplementationOnce(() => oldQuery.promise)
        .mockImplementationOnce(() => newQuery.promise)
        .mockResolvedValue({
          ChordResolution: { Command: { id: "cursor.down", args: {} } },
        });
      const resolver = new ChordResolver();
      const event = heldPress("ArrowDown", "ArrowDown");

      const oldHold = resolver.feed(event);
      if (resetKind === "release") resolver.release(event);
      else resolver.reset();
      const newHold = resolver.feed(event);
      oldQuery.reject(new Error("old bridge request failed"));
      newQuery.resolve({
        ChordResolution: { Command: { id: "cursor.down", args: {} } },
      });
      await expect(newHold).resolves.toMatchObject({ kind: "executed" });
      await expect(oldHold).resolves.toEqual({
        kind: "failed",
        message: "old bridge request failed",
      });

      await expect(resolver.feed(event)).resolves.toMatchObject({ kind: "executed" });
      expect(queryMock).toHaveBeenCalledTimes(2);
    },
  );

  it.each([
    ["Pending", "pending"],
    ["Unbound", "unbound"],
    [{ Command: { id: "select.toggle", args: {} } }, "executed"],
  ] as const)(
    "keeps a newer hold cached when an old query resolves %s",
    async (oldResolution, oldOutcome) => {
      const oldQuery = deferredQuery();
      const newQuery = deferredQuery();
      queryMock
        .mockImplementationOnce(() => oldQuery.promise)
        .mockImplementationOnce(() => newQuery.promise)
        .mockResolvedValue({
          ChordResolution: { Command: { id: "cursor.down", args: {} } },
        });
      const resolver = new ChordResolver();
      const event = heldPress("ArrowDown", "ArrowDown");

      const oldHold = resolver.feed(event);
      resolver.release(event);
      const newHold = resolver.feed(event);
      oldQuery.resolve({ ChordResolution: oldResolution });
      newQuery.resolve({
        ChordResolution: { Command: { id: "cursor.down", args: {} } },
      });
      await expect(newHold).resolves.toMatchObject({ kind: "executed" });
      await expect(oldHold).resolves.toMatchObject({ kind: oldOutcome });

      await expect(resolver.feed(event)).resolves.toMatchObject({ kind: "executed" });
      expect(queryMock).toHaveBeenCalledTimes(2);
      expect(resolver.sequence).toEqual([]);
    },
  );

  it("does not let an older non-movement completion clear a later movement hold", async () => {
    const nonMovementQuery = deferredQuery();
    const movementQuery = deferredQuery();
    queryMock
      .mockImplementationOnce(() => nonMovementQuery.promise)
      .mockImplementationOnce(() => movementQuery.promise)
      .mockResolvedValue({
        ChordResolution: { Command: { id: "cursor.down", args: {} } },
      });
    const resolver = new ChordResolver();
    const insert = heldPress("Insert", "Insert");
    const down = heldPress("ArrowDown", "ArrowDown");

    const ordinary = resolver.feed(insert);
    const movement = resolver.feed(down);
    movementQuery.resolve({
      ChordResolution: { Command: { id: "cursor.down", args: {} } },
    });
    nonMovementQuery.resolve({
      ChordResolution: { Command: { id: "select.toggle", args: {} } },
    });
    await expect(movement).resolves.toMatchObject({ kind: "executed" });
    await expect(ordinary).resolves.toMatchObject({
      kind: "executed",
      id: "select.toggle",
    });

    await expect(resolver.feed(down)).resolves.toMatchObject({ kind: "executed" });
    expect(queryMock).toHaveBeenCalledTimes(2);
  });
});

/**
 * Regression (R1, 2026-11-17): the WebView renderer died after Shift+End
 * while a large listing streamed, then Home/Down/Shift+End again. A Down
 * press that waited behind an earlier movement delivery stored its held
 * answer AFTER a Shift+End had already raised the ordinary barrier and
 * cleared older holds. The next Down reused that stale hold, met the
 * "barrier moved since this hold" retry, and retried with the very same
 * stale hold forever — an endless chain of already-resolved awaits that
 * starved the page until the renderer ran out of memory.
 */
it("a stale hold stored after an ordinary barrier is re-resolved once, not forever", async () => {
  let landUp!: (value: unknown) => void;
  const slowUp = { promise: new Promise<unknown>((land) => { landUp = land; }), resolve: (value: unknown) => landUp(value) };
  queryMock
    .mockImplementationOnce(() => slowUp.promise)
    .mockResolvedValueOnce({ ChordResolution: { Command: { id: "select.range_last", args: {} } } })
    .mockResolvedValue({ ChordResolution: { Command: { id: "cursor.down", args: {} } } });
  const resolver = new ChordResolver();
  const up = heldPress("ArrowUp", "ArrowUp");
  const down = heldPress("ArrowDown", "ArrowDown");

  const upFeed = resolver.feed(up);
  const waitingDown = resolver.feed(down);
  await resolver.feed({ ...press("End", { shiftKey: true }), code: "End" });
  slowUp.resolve({ ChordResolution: { Command: { id: "cursor.up", args: {} } } });
  await upFeed;
  await waitingDown;

  await expect(resolver.feed(down)).resolves.toMatchObject({ kind: "executed" });
});

describe("coalescing delivered movement while a dispatch is in flight", () => {
  function parkedDispatches() {
    const landings: Array<() => void> = [];
    executeMock.mockImplementation(
      () => new Promise<void>((resolve) => landings.push(resolve)),
    );
    return landings;
  }

  async function waitForDispatches(count: number) {
    await vi.waitFor(() => expect(executeMock).toHaveBeenCalledTimes(count));
  }

  it("defers same-direction auto-repeats until keyup and flushes one run", async () => {
    const landings = parkedDispatches();
    const resolver = new ChordResolver();
    const down = heldPress("ArrowDown", "ArrowDown");
    resolves({ Command: { id: "cursor.down", args: {} } });

    const outcomes = [resolver.feed(down)];
    await waitForDispatches(1);
    const repeatedDown = { ...down, repeat: true };
    outcomes.push(
      resolver.feed(repeatedDown),
      resolver.feed(repeatedDown),
      resolver.feed(repeatedDown),
    );
    await vi.waitFor(() => expect(queryMock).toHaveBeenCalledTimes(1));
    expect(executeMock).toHaveBeenCalledTimes(1);

    landings[0]?.();
    await expect(outcomes[0]).resolves.toEqual({
      kind: "executed",
      id: "cursor.down",
      rows: 1,
    });
    expect(executeMock).toHaveBeenCalledTimes(1);

    resolver.release(down);
    await waitForDispatches(2);
    expect(executeMock.mock.calls).toEqual([
      ["cursor.down", {}, "Down"],
      ["cursor.page_down", { rows: outcomes.length - 1 }, "Down"],
    ]);
    landings[1]?.();
    await expect(Promise.all(outcomes)).resolves.toEqual([
      { kind: "executed", id: "cursor.down", rows: 1 },
      { kind: "executed", id: "cursor.down", rows: outcomes.length - 1 },
      { kind: "ignored" },
      { kind: "ignored" },
    ]);
  });

  it("keeps mixed directions as exact ordered runs instead of netting them", async () => {
    const landings = parkedDispatches();
    const resolver = new ChordResolver();
    const down = heldPress("ArrowDown", "ArrowDown");
    const up = heldPress("ArrowUp", "ArrowUp");
    resolves({ Command: { id: "cursor.down", args: {} } });
    const feeds = [resolver.feed(down)];
    await waitForDispatches(1);

    resolves({ Command: { id: "cursor.up", args: {} } });
    const queuedUp = [up, up];
    const queuedDown = [down, down];
    feeds.push(
      ...queuedUp.map((event) => resolver.feed(event)),
      ...queuedDown.map((event) => resolver.feed(event)),
    );
    await vi.waitFor(() => expect(queryMock).toHaveBeenCalledTimes(2));
    landings[0]?.();
    await waitForDispatches(2);
    landings[1]?.();
    await waitForDispatches(3);

    expect(executeMock.mock.calls).toEqual([
      ["cursor.down", {}, "Down"],
      ["cursor.page_up", { rows: queuedUp.length }, "Up"],
      ["cursor.page_down", { rows: queuedDown.length }, "Down"],
    ]);
    landings[2]?.();
    await Promise.all(feeds);
  });

  it("combines only same-target movement and preserves every normalized argument", async () => {
    const landings = parkedDispatches();
    const previews: Array<{ id: string; rows?: number; pane?: "left" | "right" }> = [];
    const resolver = new ChordResolver({
      onWillExecute: (id, rows, _discardQueued, _inFlight, pane) =>
        previews.push({ id, rows, pane }),
    });
    const firstDown = heldPress("ArrowDown", "ArrowDown");
    const rightDown = heldPress("j", "KeyJ");
    const rightAlternate = heldPress("k", "KeyK");
    const leftDown = heldPress("l", "KeyL");

    resolves({ Command: { id: "cursor.down", args: { pane: "left", mode: "anchor" } } });
    const first = resolver.feed(firstDown);
    await waitForDispatches(1);

    resolves({ Command: { id: "cursor.down", args: { pane: "right", mode: "keep" } } });
    const right = resolver.feed(rightDown);
    const rightRepeat = resolver.feed(rightDown);
    resolves({ Command: { id: "cursor.down", args: { pane: "right", mode: "extend" } } });
    const alternate = resolver.feed(rightAlternate);
    resolves({ Command: { id: "cursor.down", args: { pane: "left", mode: "extend" } } });
    const left = resolver.feed(leftDown);
    await vi.waitFor(() => expect(queryMock).toHaveBeenCalledTimes(4));

    landings[0]?.();
    await waitForDispatches(2);
    landings[1]?.();
    await waitForDispatches(3);
    landings[2]?.();
    await waitForDispatches(4);
    expect(executeMock.mock.calls).toEqual([
      ["cursor.down", { pane: "left", mode: "anchor" }, "Down"],
      ["cursor.page_down", { pane: "right", mode: "keep", rows: 2 }, "J"],
      ["cursor.page_down", { pane: "right", mode: "extend", rows: 1 }, "K"],
      ["cursor.page_down", { pane: "left", mode: "extend", rows: 1 }, "L"],
    ]);
    expect(previews).toEqual([
      { id: "cursor.down", rows: 1, pane: "left" },
      { id: "cursor.down", rows: 1, pane: "right" },
      { id: "cursor.down", rows: 1, pane: "right" },
      { id: "cursor.down", rows: 1, pane: "right" },
      { id: "cursor.down", rows: 1, pane: "left" },
    ]);
    landings[3]?.();
    await expect(Promise.all([first, right, rightRepeat, alternate, left])).resolves.toEqual([
      { kind: "executed", id: "cursor.down", pane: "left", rows: 1 },
      { kind: "executed", id: "cursor.down", pane: "right", rows: 2 },
      { kind: "ignored" },
      { kind: "executed", id: "cursor.down", pane: "right", rows: 1 },
      { kind: "executed", id: "cursor.down", pane: "left", rows: 1 },
    ]);
  });

  it("keeps other-pane queued work when Home replaces its own pane queue", async () => {
    const landings = parkedDispatches();
    const previews: Array<{
      id: string;
      pane?: "left" | "right";
      discardQueued?: boolean;
      inFlight?: { id: string; rows?: number; pane?: "left" | "right" };
    }> = [];
    const resolver = new ChordResolver({
      onWillExecute: (id, _rows, discardQueued, inFlight, pane) =>
        previews.push({ id, pane, discardQueued, inFlight }),
    });
    const activeLeft = heldPress("j", "KeyJ");
    const queuedLeft = heldPress("k", "KeyK");
    const queuedRight = heldPress("l", "KeyL");
    const homeRight = heldPress("Home", "Home");

    resolves({ Command: { id: "cursor.down", args: { pane: "left" } } });
    const active = resolver.feed(activeLeft);
    await waitForDispatches(1);
    resolves({ Command: { id: "cursor.down", args: { pane: "left" } } });
    const left = resolver.feed(queuedLeft);
    resolves({ Command: { id: "cursor.down", args: { pane: "right" } } });
    const discardedRight = resolver.feed(queuedRight);
    resolves({ Command: { id: "cursor.first", args: { pane: "right" } } });
    const home = resolver.feed(homeRight);
    await vi.waitFor(() => expect(queryMock).toHaveBeenCalledTimes(4));
    await vi.waitFor(() => expect(previews.some(({ id }) => id === "cursor.first")).toBe(true));

    expect(previews.at(-1)).toEqual({
      id: "cursor.first",
      pane: "right",
      discardQueued: true,
      inFlight: undefined,
    });
    landings[0]?.();
    await waitForDispatches(2);
    landings[1]?.();
    await waitForDispatches(3);
    expect(executeMock.mock.calls).toEqual([
      ["cursor.down", { pane: "left" }, "J"],
      ["cursor.page_down", { pane: "left", rows: 1 }, "K"],
      ["cursor.first", { pane: "right" }, "Home"],
    ]);
    landings[2]?.();
    await expect(discardedRight).resolves.toEqual({ kind: "ignored" });
    await Promise.all([active, left, home]);
  });

  it("continues queued movement after an execute rejection and accepts a later hold", async () => {
    let rejectFirst!: (reason: Error) => void;
    executeMock
      .mockImplementationOnce(
        () =>
          new Promise<void>((_resolve, reject) => {
            rejectFirst = reject;
          }),
      )
      .mockResolvedValue(undefined);
    const resolver = new ChordResolver();
    const down = heldPress("ArrowDown", "ArrowDown");
    resolves({ Command: { id: "cursor.down", args: {} } });

    const first = resolver.feed(down);
    await waitForDispatches(1);
    const queued = resolver.feed(down);
    rejectFirst(new Error("first dispatch failed"));

    await expect(first).resolves.toEqual({ kind: "failed", message: "first dispatch failed" });
    await waitForDispatches(2);
    await expect(queued).resolves.toEqual({
      kind: "executed",
      id: "cursor.down",
      rows: 1,
    });

    resolver.release(down);
    resolves({ Command: { id: "cursor.down", args: {} } });
    await expect(resolver.feed(down)).resolves.toEqual({
      kind: "executed",
      id: "cursor.down",
      rows: 1,
    });
    expect(executeMock.mock.calls.map(([id]) => id)).toEqual([
      "cursor.down",
      "cursor.page_down",
      "cursor.down",
    ]);
  });

  it("carries the addressed pane on a movement execute failure", async () => {
    resolves({ Command: { id: "cursor.down", args: { pane: "right" } } });
    executeMock.mockRejectedValueOnce(new Error("right pane failed"));
    const resolver = new ChordResolver();

    await expect(resolver.feed(heldPress("ArrowDown", "ArrowDown"))).resolves.toEqual({
      kind: "failed",
      message: "right pane failed",
      pane: "right",
    });
  });

  it.each([
    ["cursor.page_down", "PageDown", "PageDown", 13, 13, "cursor.page_down"],
    ["cursor.page_up", "PageUp", "PageUp", 5, 21, "cursor.page_up"],
  ] as const)(
    "uses normalized rows when combining %s",
    async (id, key, code, bindingRows, measuredRows, combinedId) => {
      const landings = parkedDispatches();
      const resolver = new ChordResolver({ pageRows: () => measuredRows });
      const event = heldPress(key, code);
      const args = id === "cursor.page_down" ? undefined : { rows: bindingRows };
      resolves({ Command: { id, args } });

      const first = resolver.feed(event);
      await waitForDispatches(1);
      const repeat = resolver.feed(event);
      landings[0]?.();
      await waitForDispatches(2);

      const expectedRows = args === undefined ? measuredRows : bindingRows;
      expect(executeMock.mock.calls).toEqual([
        [id, { rows: expectedRows }, key === "PageDown" ? "PgDn" : "PgUp"],
        [combinedId, { rows: expectedRows }, key === "PageDown" ? "PgDn" : "PgUp"],
      ]);
      landings[1]?.();
      await Promise.all([first, repeat]);
    },
  );

  it("discards queued work before Home but keeps later movement ordered", async () => {
    const landings = parkedDispatches();
    const resolver = new ChordResolver();
    const down = heldPress("ArrowDown", "ArrowDown");
    const up = heldPress("ArrowUp", "ArrowUp");
    const home = heldPress("Home", "Home");
    resolves({ Command: { id: "cursor.down", args: {} } });
    const first = resolver.feed(down);
    await waitForDispatches(1);

    resolves({ Command: { id: "cursor.up", args: {} } });
    const discarded = resolver.feed(up);
    resolves({ Command: { id: "cursor.first", args: {} } });
    const absolute = resolver.feed(home);
    const laterEvents = [down];
    const later = resolver.feed(laterEvents[0]!);
    await vi.waitFor(() => expect(queryMock).toHaveBeenCalledTimes(3));

    landings[0]?.();
    await waitForDispatches(2);
    landings[1]?.();
    await waitForDispatches(3);
    expect(executeMock.mock.calls).toEqual([
      ["cursor.down", {}, "Down"],
      ["cursor.first", {}, "Home"],
      ["cursor.page_down", { rows: laterEvents.length }, "Down"],
    ]);
    landings[2]?.();
    await expect(discarded).resolves.toEqual({ kind: "ignored" });
    await Promise.all([first, absolute, later]);
  });

  it("never creates movement after the delivered queue drains", async () => {
    vi.useFakeTimers();
    try {
      const landings = parkedDispatches();
      const resolver = new ChordResolver();
      const down = heldPress("ArrowDown", "ArrowDown");
      resolves({ Command: { id: "cursor.down", args: {} } });
      const first = resolver.feed(down);
      await vi.waitFor(() => expect(executeMock).toHaveBeenCalledTimes(1));
      const repeat = resolver.feed(down);
      await vi.advanceTimersByTimeAsync(10_000);
      expect(executeMock).toHaveBeenCalledTimes(1);
      landings[0]?.();
      await vi.waitFor(() => expect(executeMock).toHaveBeenCalledTimes(2));
      landings[1]?.();
      await Promise.all([first, repeat]);
      await vi.advanceTimersByTimeAsync(10_000);
      expect(executeMock).toHaveBeenCalledTimes(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("routes a rebound navigation key ordinarily for every press", async () => {
    const landings = parkedDispatches();
    const resolver = new ChordResolver();
    const down = heldPress("ArrowDown", "ArrowDown");
    resolves({ Command: { id: "cursor.down", args: {} } });
    const movement = resolver.feed(down);
    await waitForDispatches(1);

    const rebound = heldPress("ArrowUp", "ArrowUp");
    resolves({ Command: { id: "select.toggle", args: {} } });
    const one = resolver.feed(rebound);
    resolves({ Command: { id: "select.toggle", args: {} } });
    const two = resolver.feed(rebound);
    await waitForDispatches(3);
    expect(executeMock.mock.calls.map(([id]) => id)).toEqual([
      "cursor.down",
      "select.toggle",
      "select.toggle",
    ]);
    landings.forEach((land) => land());
    await Promise.all([movement, one, two]);
  });

  it("feeds stale delivered movement instead of dropping it by event age", async () => {
    const resolver = new ChordResolver();
    resolves({ Command: { id: "cursor.down", args: {} } });
    const stale = {
      ...heldPress("ArrowDown", "ArrowDown"),
      timeStamp: performance.now() - 5_000,
    };

    await expect(resolver.feed(stale)).resolves.toMatchObject({
      kind: "executed",
      id: "cursor.down",
    });
    expect(queryMock).toHaveBeenCalledTimes(1);
  });

  it("keeps a movement key inside a pending sequence on the ordinary path", async () => {
    const resolver = new ChordResolver();
    resolves("Pending");
    await resolver.feed(press("k", { ctrlKey: true }));
    resolves({ Command: { id: "select.toggle", args: {} } });

    await resolver.feed(heldPress("ArrowDown", "ArrowDown"));

    expect(queryMock).toHaveBeenLastCalledWith({
      ResolveChord: { sequence: ["Ctrl+K", "Down"] },
    });
    expect(executeMock).toHaveBeenCalledWith("select.toggle", {}, "Ctrl+K, Down");
  });

  it("previews every delivered page contribution once at input rate", async () => {
    const landings = parkedDispatches();
    const previews: Array<{ id: string; rows?: number; discardQueued?: boolean }> = [];
    const measuredRows = 14;
    const resolver = new ChordResolver({
      pageRows: () => measuredRows,
      onWillExecute: (id, rows, discardQueued) =>
        previews.push({ id, rows, discardQueued }),
    });
    const pageDown = heldPress("PageDown", "PageDown");
    resolves({ Command: { id: "cursor.page_down", args: undefined } });

    const first = resolver.feed(pageDown);
    await waitForDispatches(1);
    const repeat = resolver.feed(pageDown);
    const absorbed = resolver.feed(pageDown);
    await vi.waitFor(() => expect(previews).toHaveLength(3));
    expect(previews).toEqual([
      { id: "cursor.page_down", rows: measuredRows, discardQueued: false },
      { id: "cursor.page_down", rows: measuredRows, discardQueued: false },
      { id: "cursor.page_down", rows: measuredRows, discardQueued: false },
    ]);

    landings[0]?.();
    await waitForDispatches(2);
    expect(previews).toHaveLength(3);
    landings[1]?.();
    await Promise.all([first, repeat, absorbed]);
  });

  it("marks an absorbed absolute preview as replacing discarded queued work", async () => {
    const landings = parkedDispatches();
    const previews: Array<{
      id: string;
      rows?: number;
      discardQueued?: boolean;
      inFlight?: { id: string; rows?: number };
    }> = [];
    const resolver = new ChordResolver({
      onWillExecute: (id, rows, discardQueued, inFlight) =>
        previews.push({ id, rows, discardQueued, inFlight }),
    });
    const down = heldPress("ArrowDown", "ArrowDown");
    resolves({ Command: { id: "cursor.down", args: {} } });
    const first = resolver.feed(down);
    await waitForDispatches(1);

    const up = heldPress("ArrowUp", "ArrowUp");
    resolves({ Command: { id: "cursor.up", args: {} } });
    const discarded = resolver.feed(up);
    const home = heldPress("Home", "Home");
    resolves({ Command: { id: "cursor.first", args: {} } });
    const absolute = resolver.feed(home);
    await vi.waitFor(() => expect(previews).toHaveLength(3));

    expect(previews).toEqual([
      { id: "cursor.down", rows: 1, discardQueued: false, inFlight: undefined },
      {
        id: "cursor.up",
        rows: 1,
        discardQueued: false,
        inFlight: { id: "cursor.down", rows: 1 },
      },
      {
        id: "cursor.first",
        rows: undefined,
        discardQueued: true,
        inFlight: { id: "cursor.down", rows: 1 },
      },
    ]);
    landings[0]?.();
    await waitForDispatches(2);
    expect(previews).toHaveLength(3);
    landings[1]?.();
    await expect(discarded).resolves.toEqual({ kind: "ignored" });
    await Promise.all([first, absolute]);
  });
});

describe("find.start chord opens the panel without executing", () => {
  it("resolves the chord and reports executed, but dispatches nothing to core", async () => {
    const resolver = new ChordResolver();
    resolves({ Command: { id: "find.start", args: {} } });
    await expect(resolver.feed(press("F7", { altKey: true }))).resolves.toMatchObject({
      kind: "executed",
      id: "find.start",
    });
    // The overlay's FORM dispatches find.start with the typed criteria; an
    // argless chord execution would start a match-all walk of the pane dir.
    expect(executeMock).not.toHaveBeenCalled();
  });

  it("still executes a binding that carries real find args", async () => {
    const resolver = new ChordResolver();
    resolves({ Command: { id: "find.start", args: { name: "*.log" } } });
    await expect(resolver.feed(press("F7", { altKey: true }))).resolves.toMatchObject({
      kind: "executed",
      id: "find.start",
    });
    expect(executeMock).toHaveBeenCalledWith("find.start", { name: "*.log" }, "Alt+F7");
  });
});

it("opens comparison with binding options but refuses a direct sync approval chord", async () => {
  const resolver = new ChordResolver();
  const comparisonArgs = { by_content: true, asymmetric: true };
  resolves({ Command: { id: "sync.start", args: comparisonArgs } });
  expect(await resolver.feed(press("s", { altKey: true }))).toMatchObject({
    kind: "executed", id: "sync.start", comparisonArgs,
  });
  resolves({ Command: { id: "sync.apply", args: { plan_digest: "already computed" } } });
  expect(await resolver.feed(press("a", { altKey: true }))).toMatchObject({ kind: "failed" });
  expect(executeMock).toHaveBeenCalledTimes(1);
});
it("keeps core-quoted command dock inserts in the resolved shortcut receipt", async () => {
  const resolver = new ChordResolver();
  const inserted = "'O''Brien notes.txt'";
  resolves({ Command: { id: "cmdline.insert_name", args: {} } });
  executeMock.mockResolvedValueOnce({ CmdlineInsertText: inserted });
  expect(await resolver.feed(press("Enter", { ctrlKey: true }))).toEqual({
    kind: "executed", id: "cmdline.insert_name", dockInsert: inserted,
  });
  expect(executeMock).toHaveBeenCalledWith("cmdline.insert_name", {}, "Ctrl+Enter");
});

describe("ResolveChord resolution cache", () => {
  it("reuses cached core resolutions for repeated presses and skips extra ResolveChord queries", async () => {
    const resolver = new ChordResolver({ cacheKey: () => "pane" });
    resolves({ Command: { id: "file.activate", args: {} } });
    resolves({ Command: { id: "nav.parent", args: {} } });

    expect(await resolver.feed(press("Enter"))).toEqual({ kind: "executed", id: "file.activate" });
    expect(await resolver.feed(press("Enter"))).toEqual({ kind: "executed", id: "file.activate" });
    expect(await resolver.feed(press("Backspace"))).toEqual({ kind: "executed", id: "nav.parent" });
    expect(await resolver.feed(press("Backspace"))).toEqual({ kind: "executed", id: "nav.parent" });

    expect(queryMock).toHaveBeenCalledTimes(2);
    expect(executeMock).toHaveBeenCalledTimes(4);
  });

  it("recomputes dynamic pageRows on cached PageDown hits", async () => {
    let rows = 20;
    const resolver = new ChordResolver({ cacheKey: () => "pane", pageRows: () => rows });
    resolves({ Command: { id: "cursor.page_down", args: undefined } });

    expect(await resolver.feed(press("PageDown"))).toEqual({
      kind: "executed", id: "cursor.page_down", rows: 20,
    });
    resolver.release(press("PageDown"));
    rows = 35;
    expect(await resolver.feed(press("PageDown"))).toEqual({
      kind: "executed", id: "cursor.page_down", rows: 35,
    });
    expect(queryMock).toHaveBeenCalledTimes(1);
    expect(executeMock).toHaveBeenLastCalledWith("cursor.page_down", { rows: 35 }, "PgDn");
  });

  it("bypasses the cache when cacheKey returns null and clears on invalidateCache", async () => {
    let scope: string | null = "pane";
    const resolver = new ChordResolver({ cacheKey: () => scope });
    resolves({ Command: { id: "file.activate", args: {} } });
    await resolver.feed(press("Enter"));
    expect(queryMock).toHaveBeenCalledTimes(1);

    // Null scope (e.g., folder tree open) bypasses cache and queries core directly.
    scope = null;
    resolves({ Command: { id: "tree.open", args: {} } });
    expect(await resolver.feed(press("Enter"))).toEqual({ kind: "executed", id: "tree.open" });
    expect(queryMock).toHaveBeenCalledTimes(2);

    // Returning to pane scope reuses cache until invalidated.
    scope = "pane";
    expect(await resolver.feed(press("Enter"))).toEqual({ kind: "executed", id: "file.activate" });
    expect(queryMock).toHaveBeenCalledTimes(2);

    resolver.invalidateCache();
    resolves({ Command: { id: "file.view", args: {} } });
    expect(await resolver.feed(press("Enter"))).toEqual({ kind: "executed", id: "file.view" });
    expect(queryMock).toHaveBeenCalledTimes(3);
  });

  it("does not populate the cache from a resolve that was invalidated in flight", async () => {
    let settleFirst!: (value: unknown) => void;
    queryMock.mockImplementationOnce(() => new Promise(resolve => { settleFirst = resolve; }));
    const resolver = new ChordResolver({ cacheKey: () => "pane" });

    const first = resolver.feed(press("Enter"));
    resolver.invalidateCache();
    settleFirst({ ChordResolution: { Command: { id: "file.activate", args: {} } } });
    await first;

    resolves({ Command: { id: "file.view", args: {} } });
    expect(await resolver.feed(press("Enter"))).toEqual({ kind: "executed", id: "file.view" });
    expect(queryMock).toHaveBeenCalledTimes(2);
  });

  it("caches multi-chord Pending prefixes and their completed commands", async () => {
    const resolver = new ChordResolver({ cacheKey: () => "pane" });
    resolves("Pending");
    resolves({ Command: { id: "nav.parent", args: {} } });

    expect(await resolver.feed(press("k", { ctrlKey: true }))).toEqual({ kind: "pending", sequence: ["Ctrl+K"] });
    expect(await resolver.feed(press("s", { ctrlKey: true }))).toEqual({ kind: "executed", id: "nav.parent" });
    expect(await resolver.feed(press("k", { ctrlKey: true }))).toEqual({ kind: "pending", sequence: ["Ctrl+K"] });
    expect(await resolver.feed(press("s", { ctrlKey: true }))).toEqual({ kind: "executed", id: "nav.parent" });

    expect(queryMock).toHaveBeenCalledTimes(2);
    expect(executeMock).toHaveBeenCalledTimes(2);
  });
});
