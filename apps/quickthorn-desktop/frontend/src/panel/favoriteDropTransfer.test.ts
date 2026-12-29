import { expect, it, vi } from "vitest";
import { CoreCommandGateway } from "../coreCommandGateway";
import type { Command, FolderTransferDestination, Query, QueryResult } from "../generated/api";
import { NativeDragController, type NativeDragEvent } from "./nativeDrag";
import { FavoriteDropTransfers, type FavoriteSourceHandoff } from "./favoriteDropTransfer";

function deferred<T>() { let resolve!: (value: T) => void; const promise = new Promise<T>(yes => {resolve = yes;}); return {promise, resolve}; }
const destination: FolderTransferDestination = {availability: {kind: "available"}, display: "/out/", editable_text: "/out/", target: {kind: "local", segments: [{kind: "text", value: "out"}]}};
const event: NativeDragEvent = {id: 4, kind: "drop", x: 1, y: 2, withinQuickthorn: true, sourcePane: "right", shift: true, ctrl: false, paths: ["/original"]};
function fixture() {
  const queries: Query[] = [], commands: Command[] = [], order: string[] = [];
  const validation = deferred<QueryResult>();
  const query = vi.fn(async (q: Query): Promise<QueryResult> => {
    queries.push(q);
    if (typeof q !== "string" && "ResolveTransferDestination" in q) return {TransferDestination: {
      generation: q.ResolveTransferDestination.query.generation, favorite_id: "archive", destination,
    }};
    if (typeof q !== "string" && "PrepareRecordedTransfer" in q) {
      const p = q.PrepareRecordedTransfer;
      if (p.source.kind === "external" && !p.source.paths.length) throw new Error("No dropped files");
      return {TransferDraft: {capture: p.source.kind === "retained" ? p.source.capture : 60,
        count: 1, total_bytes: p.source.kind === "external" ? null : 17, destination: p.destination,
        operation: p.source.kind === "external" ? "Copy" : p.operation,
        origin: p.source.kind === "external" ? {kind: "dropped"} : {kind: "pane", pane: "right"}}};
    }
    if (typeof q !== "string" && "ValidateTransfer" in q) { order.push("validate"); return validation.promise; }
    return {TransferReleased: {capture: typeof q !== "string" && "ReleaseTransfer" in q ? q.ReleaseTransfer.capture : 0}};
  });
  const gateway = new CoreCommandGateway(async command => {commands.push(command); return null;}, query);
  const claim = vi.fn(async () => 42), cancel = vi.fn(async () => {}), finish = vi.fn(async (_id: number, _accepted: boolean) => {order.push("finish");});
  const menu = {destination: vi.fn(() => destination as FolderTransferDestination | null), refusal: vi.fn(() => "Not connected. Open this folder first.")};
  const deps = {capture: vi.fn(async () => 4), claim, cancel, finish, menu, requests: gateway.transfers, query, message: vi.fn()};
  return {drop: new FavoriteDropTransfers(deps), deps, gateway, queries, commands, validation, order};
}

it("claims native authority and acknowledges Copy before provider validation, then opens SAME captured Move request", async () => {
  const f = fixture();
  await f.drop.nativeDrop({...event, recorded: true}, {kind: "favorite", id: "archive"});
  expect(f.deps.claim).toHaveBeenCalledExactlyOnceWith(event.id);
  expect(f.deps.finish).toHaveBeenCalledExactlyOnceWith(event.id, true);
  expect(f.order).toEqual(["finish", "validate"]);
  expect(f.gateway.transfers.state()?.draft).toMatchObject({capture: 42, operation: "Move", origin: {kind: "pane", pane: "right"}, count: 1});
  expect(f.commands).toEqual([]);
  expect(f.queries).not.toContainEqual({ReleaseTransfer: {capture: 42}});
  f.gateway.transfers.dismiss();
  expect(f.queries.filter(q => typeof q !== "string" && "ReleaseTransfer" in q)).toEqual([{ReleaseTransfer: {capture: 42}}]);
});

it("snapshots menu availability before immediate UI cleanup and survives end while claim is deferred", async () => {
  const f = fixture(), claimed = deferred<number>();
  f.deps.claim.mockImplementation(() => claimed.promise);
  const drag = new NativeDragController({prepare: vi.fn(), start: vi.fn(), cancel: f.deps.cancel, finish: f.deps.finish,
    importFiles: vi.fn(), accepted: vi.fn(), message: f.deps.message, feedback: vi.fn(),
    favoriteDrop: (e, target) => f.drop.nativeDrop(e, target), favoriteEnd: () => f.deps.menu.destination.mockReturnValue(null)});
  const pending = drag.event({...event, recorded: true}, {kind: "favorite", id: "archive"});
  expect(f.deps.menu.destination).toHaveBeenCalledWith("archive");
  await drag.event({...event, kind: "end"}, null);
  claimed.resolve(42); await pending;
  expect(f.gateway.transfers.state()?.draft?.capture).toBe(42);
  expect(f.deps.cancel).not.toHaveBeenCalled();
});

it("ignores withinQuickthorn and Shift as external authority and always prepares external Copy", async () => {
  const f = fixture();
  await f.drop.nativeDrop(event, {kind: "favorite", id: "archive"});
  expect(f.deps.claim).not.toHaveBeenCalled();
  expect(f.queries).toContainEqual({PrepareRecordedTransfer: {operation: "Copy", destination: "/out/", source: {kind: "external", paths: event.paths}}});
  expect(f.gateway.transfers.state()?.operation).toBe("Copy");
});

it("refuses unavailable favorite and invalid external data without a request or accepted acknowledgement", async () => {
  const f = fixture(); f.deps.menu.destination.mockReturnValue(null);
  await f.drop.nativeDrop(event, {kind: "favorite", id: "archive"});
  expect(f.deps.message).toHaveBeenCalledWith(expect.stringContaining("Not connected"));
  expect(f.deps.finish).toHaveBeenCalledWith(event.id, false);
  expect(f.gateway.transfers.state()).toBeNull(); expect(f.queries).toEqual([]);
  f.deps.menu.destination.mockReturnValue(destination);
  await f.drop.nativeDrop({...event, paths: []}, {kind: "favorite", id: "archive"});
  expect(f.deps.finish).not.toHaveBeenCalledWith(event.id, true);
  expect(f.gateway.transfers.state()).toBeNull(); expect(f.commands).toEqual([]);
});

it("releases exactly its claimed capture after failed ack or stale favorite resolution", async () => {
  const f = fixture(); f.deps.finish.mockRejectedValueOnce(new Error("ack failed"));
  await f.drop.nativeDrop({...event, recorded: true}, {kind: "favorite", id: "archive"});
  expect(f.gateway.transfers.state()).toBeNull();
  expect(f.queries.filter(q => typeof q !== "string" && "ReleaseTransfer" in q)).toEqual([{ReleaseTransfer: {capture: 42}}]);
  expect(f.commands).toEqual([]);
});

it("claims pointer capture recorded at threshold and late cleanup cannot release request authority", async () => {
  const f = fixture(), prepared = deferred<number>(); f.deps.capture.mockImplementation(() => prepared.promise);
  const source = {source_id: 7, pane: "right" as const, tab: 2, generation: 9, fallback_index: 1};
  f.drop.capturePointer(source, 3);
  const pending = f.drop.pointerDrop({source, gesture: 3, shift: true, ctrl: false, target: {kind: "favorite", id: "archive"}});
  prepared.resolve(4); await pending;
  f.drop.cancelPointer(3);
  expect(f.deps.capture).toHaveBeenCalledExactlyOnceWith(source);
  expect(f.deps.claim).toHaveBeenCalledExactlyOnceWith(4);
  expect(f.deps.cancel).not.toHaveBeenCalled();
  expect(f.gateway.transfers.state()?.draft?.capture).toBe(42);
  expect(f.deps.finish).not.toHaveBeenCalled();
});

it("cancelled pointer preparations release only their own id after a newer gesture starts", async () => {
  const f = fixture(), prepared = deferred<number>(); f.deps.capture.mockImplementationOnce(() => prepared.promise);
  const source = {source_id: 7, pane: "right" as const, tab: 2, generation: 9};
  f.drop.capturePointer(source, 1); f.drop.cancelPointer(1);
  f.drop.capturePointer({...source, source_id: 8}, 2);
  prepared.resolve(3); await Promise.resolve(); await Promise.resolve(); await Promise.resolve();
  expect(f.deps.cancel).toHaveBeenCalledExactlyOnceWith(3);
});

it("a favorite that becomes unavailable at fresh core resolution releases the claimed source without opening", async () => {
  const f = fixture();
  f.deps.query.mockImplementationOnce(async q => {
    expect(typeof q !== "string" && "ResolveTransferDestination" in q).toBe(true);
    return {TransferDestination: {generation: 0, favorite_id: "archive", destination: {...destination, availability: {kind: "not_connected", connection_id: "remote", label: "Archive"}}}};
  });
  await f.drop.nativeDrop({...event, recorded: true}, {kind: "favorite", id: "archive"});
  expect(f.gateway.transfers.state()).toBeNull(); expect(f.commands).toEqual([]);
  expect(f.deps.finish).toHaveBeenCalledExactlyOnceWith(event.id, false);
  expect(f.queries).toEqual([{ReleaseTransfer: {capture: 42}}]);
});

it("a busy request or disposal releases a drop's claim without disturbing the existing request owner", async () => {
  const f = fixture();
  await f.drop.nativeDrop({...event, recorded: true}, {kind: "favorite", id: "archive"});
  const previous = f.gateway.transfers.state();
  f.deps.claim.mockResolvedValueOnce(87);
  await f.drop.nativeDrop({...event, id: 8, recorded: true}, {kind: "favorite", id: "archive"});
  expect(f.gateway.transfers.state()).toBe(previous);
  expect(f.queries.filter(q => typeof q !== "string" && "ReleaseTransfer" in q)).toEqual([{ReleaseTransfer: {capture: 87}}]);
  const g = fixture(), claimed = deferred<number>(); g.deps.claim.mockImplementation(() => claimed.promise);
  const pending = g.drop.nativeDrop({...event, recorded: true}, {kind: "favorite", id: "archive"});
  g.drop.dispose(); claimed.resolve(42); await pending;
  expect(g.gateway.transfers.state()).toBeNull();
  expect(g.queries).toEqual([{ReleaseTransfer: {capture: 42}}]);
  expect(g.deps.finish).toHaveBeenCalledExactlyOnceWith(event.id, false);
});

it("the typed control handoff keeps its source through UI cleanup and releases it exactly once when the offer ends", async () => {
  const f = fixture(); let owner: FavoriteSourceHandoff | undefined;
  const drop = new FavoriteDropTransfers({...f.deps, controlDrop: async handoff => {owner = handoff; return true;}});
  await drop.nativeDrop({...event, recorded: true}, {kind: "control"});
  drop.dispose();
  expect(owner?.source).toEqual({kind: "retained", capture: 42});
  expect(f.gateway.transfers.state()).toBeNull(); expect(f.commands).toEqual([]); expect(f.queries).toEqual([]);
  expect(f.deps.finish).toHaveBeenCalledExactlyOnceWith(event.id, true);
  await owner!.release(); await owner!.release();
  expect(f.queries).toEqual([{ReleaseTransfer: {capture: 42}}]);
});

it("external control handoff keeps bounded native paths for folder inspection and independently releases its held capture", async () => {
  const f = fixture(); let owner: FavoriteSourceHandoff | undefined;
  const drop = new FavoriteDropTransfers({...f.deps, controlDrop: async handoff => {owner = handoff; return true;}});
  const paths = ["/foreign-folder"];
  await drop.nativeDrop({...event, paths}, {kind: "control"});
  paths[0] = "/changed-after-drop";
  expect(owner?.source).toEqual({kind: "external", paths: ["/foreign-folder"]});
  expect(owner?.operation).toBe("Copy");
  expect(f.gateway.transfers.state()).toBeNull(); expect(f.commands).toEqual([]);
  expect(f.queries).toContainEqual({PrepareRecordedTransfer: {operation: "Copy", destination: "", source: {kind: "external", paths: ["/foreign-folder"]}}});
  await owner!.release();
  expect(f.queries.at(-1)).toEqual({ReleaseTransfer: {capture: 60}});
});
