import { beforeEach, describe, expect, it, vi } from "vitest";

import type { ChordResolution, FileSource } from "../generated/api";
import type { OverlayChordState } from "../overlays/suppress";
import type { ChosenSetMark, ConfirmDeleteRequest } from "./confirmDelete";

// Core resolution and command execution are the boundary; everything between
// the key event and the clipboard write is the real desktop code, so a missing
// text-input guard shows up as a real clipboard write.
const queryMock = vi.fn();
const executeMock = vi.fn();
vi.mock("../api", () => ({ query: (...args: unknown[]) => queryMock(...args) }));
vi.mock("../coreCommandGateway", () => ({
  execute: (...args: unknown[]) => executeMock(...args),
}));

const { ChordResolver } = await import("./resolver");
const { routeKeyDown } = await import("./keyboardRoute");
const { ClipboardController, isClipboardCommand } = await import("../clipboard/controller");

const source: FileSource = {
  source_id: 3,
  pane: "left",
  tab: 1,
  generation: 2,
  fallback_index: null,
};
const entries = [{ name: "quarterly report.txt", path: "/p/quarterly report.txt", os_path: null }];

function closedOverlays(): Omit<OverlayChordState, "confirmDeleteOpen"> {
  return {
    introOpen: false,
    namePromptOpen: false,
    paletteOpen: false,
    helpOpen: false,
    hotlistOpen: false,
    historyOpen: false,
    locationsOpen: false,
    settingsOpen: false,
    viewerOpen: false,
    findOpen: false,
    multiRenameOpen: false,
    connectionsOpen: false,
    contextMenuOpen: false,
    fileToolOpen: false,
  };
}

function harness() {
  const native = {
    write: vi.fn(async () => {}),
    read: vi.fn(async () => ({ Offer: { lease: 1, files: { paths: [], cut: false } } })),
    finish: vi.fn(async () => {}),
    clear: vi.fn(async () => {}),
    reconcile: vi.fn(async () => false),
  };
  const clipboard = new ClipboardController({
    // Both methods only order work against other commands; running them
    // inline is enough for a keyboard-route test. `execute` is what the
    // clipboard capture goes through — it is the command that stages the
    // offer in core — and it answers with the chosen set core resolved.
    gateway: {
      capture: <T,>(read: () => Promise<T>) => read(),
      execute: async () => ({ FileExport: { ...source, directory: "/p", entries } }),
    } as never,
    native,
    message: vi.fn(),
    accepted: vi.fn(),
  });
  const resolver = new ChordResolver({
    captureShellAction: () => async (id: string) => {
      if (!isClipboardCommand(id)) return false;
      await clipboard.run(id, source, null);
      return true;
    },
  });
  const executed: string[] = [];
  const gate = {
    mark: (tab: number | null): ChosenSetMark => ({ tab, executions: 0, invalidations: 0 }),
    noteExecution: () => {},
    pending: (): ConfirmDeleteRequest | null => null,
    request: () => true,
  };
  const deps = {
    overlays: closedOverlays,
    activeTab: () => 1,
    gate,
    feed: (event: never) => resolver.feed(event),
    setPending: () => {},
    onExecuted: (id: string) => {
      executed.push(id);
    },
    onNeedsName: () => {},
    onNeedsRename: () => {},
    onNeedsHotlist: () => {},
    onFailed: () => {},
    onUnbound: () => {},
  };
  return { deps, executed, native };
}

function keyEvent(target: unknown) {
  return {
    key: "c",
    ctrlKey: true,
    altKey: false,
    shiftKey: false,
    preventDefault: () => {},
    target,
  };
}

const EDITABLE_TARGETS: Array<[string, unknown]> = [
  ["a text input", { tagName: "INPUT" }],
  ["a textarea", { tagName: "TEXTAREA" }],
  ["a contenteditable region", { tagName: "DIV", isContentEditable: true }],
];

beforeEach(() => {
  queryMock.mockReset();
  executeMock.mockReset();
  executeMock.mockResolvedValue(undefined);
});

describe("file clipboard and file-tool shortcuts yield to text-editing controls", () => {
  it("performs the Copy Names clipboard write when the pane owns the keyboard", async () => {
    const h = harness();
    queryMock.mockResolvedValue({
      ChordResolution: { Command: { id: "file.copy_names", args: {} } } as ChordResolution,
    });

    await routeKeyDown(keyEvent({ tagName: "DIV" }) as never, h.deps as never);

    expect(h.native.write).toHaveBeenCalledWith({
      Text: entries.map((entry) => entry.name).join("\n"),
    });
    // Clipboard commands reach core through the clipboard controller's own
    // gateway call, never through the shell's generic `execute()` route —
    // which is this module-level mock, and is a different function from the
    // `gateway.execute` the controller uses. The controller owns the native
    // action's lifetime, so a clipboard id must not also be dispatched by the
    // ordinary command route.
    expect(executeMock).not.toHaveBeenCalled();
  });

  it.each(EDITABLE_TARGETS)("never captures Copy Names from %s", async (_name, target) => {
    const h = harness();
    queryMock.mockResolvedValue({
      ChordResolution: { Command: { id: "file.copy_names", args: {} } } as ChordResolution,
    });

    await routeKeyDown(keyEvent(target) as never, h.deps as never);

    expect(queryMock).not.toHaveBeenCalled();
    expect(h.native.write).not.toHaveBeenCalled();
  });

  it.each(EDITABLE_TARGETS)(
    "never opens Properties or Open With from %s",
    async (_name, target) => {
      for (const id of ["file.properties", "file.open_with"]) {
        const h = harness();
        queryMock.mockResolvedValue({
          ChordResolution: { Command: { id, args: {} } } as ChordResolution,
        });

        await routeKeyDown(keyEvent(target) as never, h.deps as never);

        expect(queryMock).not.toHaveBeenCalled();
        expect(executeMock).not.toHaveBeenCalled();
        expect(h.executed).toEqual([]);
      }
    },
  );

  it("still opens Properties when the pane owns the keyboard", async () => {
    const h = harness();
    queryMock.mockResolvedValue({
      ChordResolution: { Command: { id: "file.properties", args: {} } } as ChordResolution,
    });

    await routeKeyDown(keyEvent({ tagName: "DIV" }) as never, h.deps as never);

    expect(executeMock).toHaveBeenCalledWith("file.properties", {}, "Ctrl+C");
    expect(h.executed).toEqual(["file.properties"]);
  });
});
