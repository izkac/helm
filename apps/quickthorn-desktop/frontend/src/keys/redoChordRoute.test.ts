// multi-step-undo-and-redo 3.2: Ctrl+Y and Ctrl+Shift+Z reach the global
// `file.redo` through the ordinary chord route — transcribed here, resolved by
// core's own default keymap, guarded by the shell's redo readiness check like
// Ctrl+Z — while a focused text field keeps them as its native redo.
import { readFileSync } from "node:fs";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { OverlayChordState } from "../overlays/suppress";
import type { Query, UndoInfo } from "../generated/api";

const core = vi.hoisted(() => ({ query: vi.fn(), execute: vi.fn() }));
vi.mock("../api", () => ({ query: core.query }));
vi.mock("../coreCommandGateway", () => ({ execute: core.execute, executeFavoriteActivation: vi.fn() }));
const { ChordResolver } = await import("./resolver");
const { routeKeyDown } = await import("./keyboardRoute");
const { chordFromEvent } = await import("./chord");
const { suppressUnavailableUndo } = await import("../queue/activityRow");

/** Core's shipped default keymap, read from the file core embeds. */
const defaultKeymap = new Map(
  [...readFileSync(new URL("../../../../../crates/quickthorn-core/src/keymap/default.toml", import.meta.url), "utf8")
    .matchAll(/\[\[binding\]\]\s*chord\s*=\s*"([^"]+)"\s*command\s*=\s*"([^"]+)"/g)].map(match => [match[1]!, match[2]!]),
);

const ctrlY = { key: "y", code: "KeyY", ctrlKey: true, altKey: false, shiftKey: false };
const ctrlShiftZ = { key: "Z", code: "KeyZ", ctrlKey: true, altKey: false, shiftKey: true };
const redoKeys = [["Ctrl+Y", ctrlY], ["Ctrl+Shift+Z", ctrlShiftZ]] as const;

let status: UndoInfo;
let explained: string[];
let executed: string[];
beforeEach(() => {
  explained = []; executed = [];
  core.execute.mockReset().mockResolvedValue(undefined);
  core.query.mockReset().mockImplementation(async (request: Query) => {
    if (request === "Undo") return { Undo: status };
    if (typeof request === "object" && "ResolveChord" in request) {
      const id = defaultKeymap.get(request.ResolveChord.sequence.join(", "));
      return { ChordResolution: id ? { Command: { id, args: {} } } : "Unbound" };
    }
    throw new Error(`unexpected query ${JSON.stringify(request)}`);
  });
});

/** The shell's route with main.tsx's readiness guard; everything else inert. */
async function press(event: object, target?: unknown) {
  const resolver = new ChordResolver({
    captureShellAction: () => id => suppressUnavailableUndo(id, core.query, text => explained.push(text)),
  });
  const prevented = vi.fn();
  const overlays = new Proxy({}, { get: () => false }) as Omit<OverlayChordState, "confirmDeleteOpen">;
  await routeKeyDown({ ...ctrlY, ...event, target, preventDefault: prevented }, {
    overlays: () => overlays, activeTab: () => 1,
    gate: { mark: tab => ({ tab, executions: 0, invalidations: 0 }), noteExecution: () => {}, pending: () => null, request: () => true },
    feed: key => resolver.feed(key), setPending: () => {}, onExecuted: id => executed.push(id),
    onNeedsName: () => {}, onNeedsRename: () => {}, onNeedsHotlist: () => {},
    onFailed: message => explained.push(message), onUnbound: () => {},
  });
  return prevented;
}
const dispatchedRedo = () => core.execute.mock.calls.filter(call => call[0] === "file.redo").length;

describe.each(redoKeys)("%s", (chord, event) => {
  it("transcribes to the chord core's default keymap binds to file.redo", () => {
    expect(chordFromEvent(event)).toBe(chord);
    expect(defaultKeymap.get(chord)).toBe("file.redo");
  });

  it("dispatches file.redo once outside a text field when redo is Ready", async () => {
    status = { state: "Empty", redo_state: "Ready", redo_operation_label: "copy" };
    const prevented = await press(event);
    expect(dispatchedRedo()).toBe(1);
    expect(core.execute).toHaveBeenCalledTimes(1);
    expect(executed).toEqual(["file.redo"]);
    expect(prevented).toHaveBeenCalled();
  });

  it("dispatches nothing and explains core's reason when redo is not Ready", async () => {
    status = { state: "Ready", redo_state: "Busy", redo_disabled_reason: "Wait for the move to finish" };
    await press(event);
    expect(dispatchedRedo()).toBe(0);
    expect(explained).toEqual(["Wait for the move to finish"]);
  });

  it("stays the text field's native redo inside an input", async () => {
    status = { state: "Empty", redo_state: "Ready" };
    const prevented = await press(event, { tagName: "INPUT" });
    expect(core.query).not.toHaveBeenCalled();
    expect(core.execute).not.toHaveBeenCalled();
    expect(prevented).not.toHaveBeenCalled();
  });
});
