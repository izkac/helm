import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FolderOpenContext, HotlistEntry } from "../generated/api";

const queryMock = vi.fn();
const executeMock = vi.fn();
vi.mock("../api", () => ({ query: (...args: unknown[]) => queryMock(...args) }));
vi.mock("../coreCommandGateway", () => ({
  execute: (...args: unknown[]) => executeMock(...args),
  coreCommands: { capture: (read: () => unknown) => read() },
}));

const {
  addCurrentToHotlist, captureFolderContext, clampHotlistIndex,
  goToHotlistEntry, loadHotlist, loadHotlistWindow, openFolder,
} = await import("./hotlist");

const context: FolderOpenContext = {
  source: { pane: "right", tab: 27, route_generation: 4 },
  other: { pane: "left", tab: 3, route_generation: 12 },
};
function entry(id: string, path: string): HotlistEntry {
  return { id, name: "src", path, target: {
    kind: "local", segments: path.split("/").filter(Boolean).map(value => ({ kind: "text", value })),
  } };
}
function window(entries: HotlistEntry[]) {
  return { Hotlist: { entries, groups: [], offset: 0, total: 83, revision: "r7", mutations_available: true } };
}
beforeEach(() => {
  queryMock.mockReset();
  executeMock.mockReset();
  executeMock.mockResolvedValue(null);
});
afterEach(() => vi.useRealTimers());

describe("bounded favorites and captured identity", () => {
  it("retains distinct IDs for duplicate labels and requests a bounded window", async () => {
    const fixture = [entry("client-a", "/client-a/src"), entry("client-b", "/client-b/src")];
    queryMock.mockResolvedValueOnce(window(fixture));
    expect(await loadHotlist()).toEqual(fixture);
    expect(queryMock).toHaveBeenCalledWith({ Hotlist: { offset: 0, len: 50, expected_revision: undefined } });
  });
  it("pages against the revision the editor read", async () => {
    queryMock.mockResolvedValueOnce(window([]));
    await loadHotlistWindow(50, "r7");
    expect(queryMock).toHaveBeenCalledWith({ Hotlist: { offset: 50, len: 50, expected_revision: "r7" } });
  });
  it("keeps a wrong-result transport error distinct from an empty store", async () => {
    queryMock.mockResolvedValueOnce({ Commands: [] });
    await expect(loadHotlist()).rejects.toThrow(/expected a Hotlist result/);
  });
  it("captures an explicitly inactive pane and adds that captured tab", async () => {
    queryMock.mockResolvedValueOnce({ FolderContext: context });
    const captured = await captureFolderContext("right");
    expect(queryMock).toHaveBeenCalledWith({ FolderContext: { pane: "right" } });
    queryMock.mockResolvedValueOnce(window([entry("new-id", "/right/src")]));
    await addCurrentToHotlist(captured.source);
    expect(executeMock).toHaveBeenCalledWith("hotlist.add", { source: context.source });
  });
});

describe("folder acceptance and cancellation", () => {
  it("addresses a favorite by ID and waits for actual acceptance", async () => {
    vi.useFakeTimers();
    executeMock.mockResolvedValueOnce({ FolderOpen: { intent: "open-1", status: "pending" } });
    queryMock.mockResolvedValueOnce({ FolderOpen: { intent: "open-1", status: "opened", tab: 27 } });
    const settled = vi.fn();
    const opening = goToHotlistEntry("client-b", context).then(settled);
    await Promise.resolve();
    expect(settled).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(20);
    await opening;
    expect(executeMock).toHaveBeenCalledWith("hotlist.go", { id: "client-b", context });
    expect(settled).toHaveBeenCalledWith({ intent: "open-1", status: "opened", tab: 27 });
  });
  it("surfaces a failed validation rather than reporting a successful Go", async () => {
    executeMock.mockResolvedValueOnce({ FolderOpen: { intent: "failed", status: "failed",
      error: { kind: "Vfs", reason: "Folder does not exist", action: "Edit the path", target: "/missing" } } });
    await expect(goToHotlistEntry("removed", context)).rejects.toThrow(/Folder does not exist.*Edit the path/);
  });
  it("cancels the exact pending intent on dismissal and ignores a late receipt", async () => {
    vi.useFakeTimers();
    executeMock.mockResolvedValueOnce({ FolderOpen: { intent: "cancel-me", status: "pending" } });
    const abort = new AbortController();
    const opening = goToHotlistEntry("client-b", context, abort.signal);
    const rejected = expect(opening).rejects.toMatchObject({ name: "AbortError" });
    await Promise.resolve();
    await Promise.resolve();
    abort.abort();
    await vi.runAllTimersAsync();
    await rejected;
    expect(executeMock).toHaveBeenCalledWith("folders.cancel", { intent: "cancel-me" });
    expect(queryMock).not.toHaveBeenCalled();
  });
  it("never issues an open for an already cancelled invocation", async () => {
    const abort = new AbortController();
    abort.abort();
    await expect(openFolder({ intent: "never", context, destination: { path: "../src" } }, abort.signal))
      .rejects.toMatchObject({ name: "AbortError" });
    expect(executeMock).not.toHaveBeenCalled();
  });
});

describe("picker routing and bounds", () => {
  it("clamps only to available results", () => {
    expect(clampHotlistIndex(99, 2)).toBe(1);
    expect(clampHotlistIndex(-1, 2)).toBe(0);
    expect(clampHotlistIndex(0, 0)).toBe(0);
  });
  it("routes only the argument-free Go command to the picker", async () => {
    const { requiresHotlistPicker } = await import("./hotlist");
    expect(requiresHotlistPicker("hotlist.go")).toBe(true);
    for (const id of ["hotlist.add", "file.mkdir", "palette.open"]) expect(requiresHotlistPicker(id)).toBe(false);
  });
});
