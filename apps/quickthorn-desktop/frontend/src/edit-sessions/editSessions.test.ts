import { beforeEach, describe, expect, it, vi } from "vitest";
import { onEditSessionsChanged, routeCoreEvent } from "../events";
import type { EditSessionSnapshot, EditSessionState, Event } from "../generated/api";

const { query, execute, listen } = vi.hoisted(() => ({
  query: vi.fn(),
  execute: vi.fn(),
  listen: vi.fn(),
}));
vi.mock("../api", () => ({ query }));
vi.mock("../coreCommandGateway", () => ({ execute }));
vi.mock("@tauri-apps/api/event", () => ({ listen }));

function session(state: EditSessionState, dirty = state !== "clean"): EditSessionSnapshot {
  return { id: state, state, dirty, conflict: state === "conflict", temp_path: `local/${state}` };
}

beforeEach(() => vi.resetAllMocks());

describe("edit session invalidation", () => {
  it("routes edit session generations without treating them as listing events", () => {
    const handlers = { onListing: vi.fn(), onJob: vi.fn(), onLocations: vi.fn(), onEditSessions: vi.fn() };
    routeCoreEvent({ EditSessionsChanged: { generation: 7 } }, handlers);
    expect(handlers.onEditSessions).toHaveBeenCalledExactlyOnceWith(7);
    expect(handlers.onListing).not.toHaveBeenCalled();
  });

  it("listens on the shared channel and ignores unrelated events", async () => {
    const unlisten = vi.fn();
    const changed = vi.fn();
    listen.mockImplementation(async (_channel: string, receive: (message: { payload: Event }) => void) => {
      receive({ payload: { LocationsChanged: { generation: 2 } } });
      receive({ payload: { EditSessionsChanged: { generation: 7 } } });
      return unlisten;
    });
    expect(await onEditSessionsChanged(changed)).toBe(unlisten);
    expect(listen).toHaveBeenCalledExactlyOnceWith("quickthorn://listing", expect.any(Function));
    expect(changed).toHaveBeenCalledExactlyOnceWith(7);
  });
});

describe("edit session API", () => {
  it("queries the authoritative snapshot and rejects unrelated responses", async () => {
    const { loadEditSessions } = await import("./editSessions");
    const sessions = [session("recovered_dirty")];
    query.mockResolvedValueOnce({ EditSessions: sessions }).mockResolvedValueOnce({ Workspace: {} });
    expect(await loadEditSessions()).toEqual(sessions);
    expect(query).toHaveBeenLastCalledWith("EditSessions");
    await expect(loadEditSessions()).rejects.toThrow("EditSessions");
  });

  it("sends opaque session IDs and never defaults to force", async () => {
    const { syncEditSession, discardEditSession, closeEditSession } = await import("./editSessions");
    await syncEditSession("opaque/id");
    await syncEditSession("opaque/id", true);
    await discardEditSession("opaque/id");
    await closeEditSession("opaque/id");
    expect(execute.mock.calls).toEqual([
      ["edit_session.sync", { id: "opaque/id", force: false }],
      ["edit_session.sync", { id: "opaque/id", force: true }],
      ["edit_session.discard", { id: "opaque/id" }],
      ["edit_session.close", { id: "opaque/id", force: false }],
    ]);
  });
});

describe("edit session view model", () => {
  it("counts each state once and surfaces conflicts first", async () => {
    const { summarizeEditSessions } = await import("./editSessions");
    const result = summarizeEditSessions([
      session("clean"), session("modified_pending_sync"), session("conflict"),
      session("syncing"), session("sync_failed"), session("recovered_dirty"),
    ]);
    expect(result).toEqual({
      activeCount: 6, dirtyCount: 5, conflictCount: 1, failedOrRecoveredCount: 2,
      label: "Conflict", tone: "danger",
    });
  });

  it.each([
    ["clean", "Clean"], ["modified_pending_sync", "Modified"], ["syncing", "Syncing"],
    ["sync_failed", "Failed"], ["recovered_dirty", "Recovered"],
  ] as const)("labels an isolated %s session as %s", async (state, label) => {
    const { summarizeEditSessions } = await import("./editSessions");
    expect(summarizeEditSessions([session(state)]).label).toBe(label);
  });

  it("skips clean, syncing and dismissed sessions when looking for attention", async () => {
    const { nextPromptSession } = await import("./editSessions");
    const sessions = [
      session("clean"), session("syncing"), session("conflict"), session("recovered_dirty"),
    ];
    const dismissed = new Set(["conflict"]);
    expect(nextPromptSession(sessions, dismissed)).toBe(sessions[3]);
    dismissed.add("recovered_dirty");
    expect(nextPromptSession(sessions, dismissed)).toBeUndefined();
  });
});

describe("edit size limit", () => {
  it("round-trips whole byte limits, including ones set outside the desktop", async () => {
    const { formatMaxBytesMiB, parseMaxBytesInput } = await import("./editSessions");
    expect(formatMaxBytesMiB(67_108_864)).toBe("64");
    expect(parseMaxBytesInput(" 1.5 ")).toBe(1_572_864);
    for (const bytes of [1, 1000, 67_108_865, Number.MAX_SAFE_INTEGER]) {
      expect(parseMaxBytesInput(formatMaxBytesMiB(bytes))).toBe(bytes);
    }
  });

  it.each(["", "0", "-1", "Infinity", "0x10", "0.1", "8589934592"])("rejects %j as a size limit", async input => {
    const { parseMaxBytesInput } = await import("./editSessions");
    expect(() => parseMaxBytesInput(input)).toThrow("MB");
  });
});
