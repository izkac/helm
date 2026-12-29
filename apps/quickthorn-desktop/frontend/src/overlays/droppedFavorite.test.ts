import { afterEach, expect, it, vi } from "vitest";
import type { DroppedFavoriteDraft, Query, QueryResult } from "../generated/api";
import type { FavoriteSourceHandoff } from "../panel/favoriteDropTransfer";
import { FavoriteDropTransfers } from "../panel/favoriteDropTransfer";
import { CoreCommandGateway } from "../coreCommandGateway";
import { DroppedFavoriteOffer, droppedConnectionDraft } from "./droppedFavorite";

afterEach(() => vi.useRealTimers());
const draft: DroppedFavoriteDraft = {token: 23, name: "Archive", target: {kind: "local", segments: [{kind: "text", value: "archive"}]}};
const mutation = {changed: true, record_id: "favorite-9", revision: "rev-2", undo_token: "undo-9"};
function deferred<T>() { let resolve!: (value: T) => void, reject!: (error: unknown) => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; }); return {promise, resolve, reject}; }
async function settle() { for (let i = 0; i < 30; i++) await Promise.resolve(); }
function fixture(options: {canPresent?: () => boolean} = {}) {
  const prepare = deferred<QueryResult>(), write = deferred<QueryResult | null>();
  const query = vi.fn(async (q: Query): Promise<QueryResult> => {
    if (typeof q !== "string" && "PrepareDroppedFavorite" in q) return prepare.promise;
    if (typeof q !== "string" && "Hotlist" in q) return {Hotlist: {entries: [], groups: [], total: 0, offset: 0, revision: "rev-1", mutations_available: true}};
    return {TransferReleased: {capture: 0}};
  });
  const execute = vi.fn(() => write.promise), changed = vi.fn(), release = vi.fn(async () => {});
  const handoff: FavoriteSourceHandoff = {source: {kind: "retained", capture: 17}, pane: "left", operation: "Copy", release};
  const offer = new DroppedFavoriteOffer({query, execute, changed, ...options});
  return {offer, handoff, prepare, write, query, execute, release, changed};
}
it("accepts ownership promptly, shows pending only at500ms, and releases the held source when the independent folder draft arrives", async () => {
  vi.useFakeTimers(); const f = fixture();
  expect(await f.offer.open(f.handoff)).toBe(true);
  expect(f.offer.state?.phase).toBe("inspecting"); expect(f.offer.state?.pending).toBe(false);
  expect(f.query).toHaveBeenCalledWith({PrepareDroppedFavorite: {source: f.handoff.source, intent: expect.any(String)}});
  vi.advanceTimersByTime(499); expect(f.offer.state?.pending).toBe(false);
  vi.advanceTimersByTime(1); expect(f.offer.state?.pending).toBe(true);
  expect(f.release).not.toHaveBeenCalled();
  f.prepare.resolve({DroppedFavoriteDraft: draft}); await settle();
  expect(f.offer.state?.phase).toBe("ready"); expect(f.offer.state?.draft).toEqual(draft);
  expect(f.release).toHaveBeenCalledTimes(1); expect(vi.getTimerCount()).toBe(0);
});
it("fast ready never shows pending, and a busy offer refuses a second handoff without taking its source", async () => {
  vi.useFakeTimers(); const f = fixture(); f.prepare.resolve({DroppedFavoriteDraft: draft});
  await f.offer.open(f.handoff); await settle(); vi.advanceTimersByTime(500);
  expect(f.offer.state?.pending).toBe(false);
  const nextRelease = vi.fn(async () => {});
  expect(await f.offer.open({...f.handoff, release: nextRelease})).toBe(false);
  expect(nextRelease).not.toHaveBeenCalled(); expect(f.query.mock.calls.filter(([q]) => typeof q !== "string" && "PrepareDroppedFavorite" in q)).toHaveLength(1);
});
it("cancel sends caller-known intent immediately while metadata is blocked and releases an ignored late draft independently of the next owner", async () => {
  const f = fixture(); await f.offer.open(f.handoff);
  const request = f.query.mock.calls[0]![0] as Extract<Query, {PrepareDroppedFavorite: unknown}>;
  f.offer.dismiss();
  expect(f.query).toHaveBeenCalledWith({CancelDroppedFavorite: {intent: request.PrepareDroppedFavorite.intent}});
  expect(f.release).toHaveBeenCalledTimes(1); expect(f.offer.state).toBeNull();
  const next = deferred<QueryResult>(); f.query.mockImplementationOnce(() => next.promise);
  await f.offer.open({...f.handoff, source: {kind: "external", paths: ["/next"]}, release: vi.fn(async () => {})});
  const second = f.offer.state;
  f.prepare.resolve({DroppedFavoriteDraft: draft}); await settle();
  expect(f.offer.state).toBe(second); expect(f.query).toHaveBeenCalledWith({ReleaseDroppedFavorite: {token: draft.token}});
  expect(f.release).toHaveBeenCalledTimes(1);
  f.offer.dispose(); next.resolve({DroppedFavoriteDraft: {...draft, token: 24}}); await settle();
  expect(f.query).toHaveBeenCalledWith({ReleaseDroppedFavorite: {token: 24}}); expect(f.offer.state).toBeNull();
});
it("saves through ordinary Add, waits for persisted feedback, and uses its durable Undo receipt", async () => {
  const f = fixture(); await f.offer.open(f.handoff); f.prepare.resolve({DroppedFavoriteDraft: draft}); await settle();
  const saving = f.offer.save(); await settle();
  expect(f.execute).toHaveBeenCalledWith("hotlist.add", {dropped_folder: draft.token, expected_revision: "rev-1"});
  expect(f.offer.state?.phase).toBe("ready"); expect(f.offer.state?.saving).toBe(true); expect(f.offer.state?.feedback).toBeNull();
  f.write.resolve({FavoriteMutation: mutation}); await saving;
  expect(f.offer.state?.phase).toBe("saved"); expect(f.offer.state?.feedback).toEqual(mutation);
  expect(f.query).toHaveBeenCalledWith({ReleaseDroppedFavorite: {token: draft.token}});
  f.execute.mockResolvedValueOnce({FavoriteMutation: {changed: true, revision: "undone"}}); await f.offer.undo();
  expect(f.execute).toHaveBeenLastCalledWith("hotlist.undo", {expected_revision: mutation.revision, mutation: {kind: "undo", token: mutation.undo_token}});
  expect(f.offer.state).toBeNull();
});
it("keeps the same folder token and refreshes store revision for an explicit retry after IO failure, without another metadata read", async () => {
  const f = fixture(); await f.offer.open(f.handoff); f.prepare.resolve({DroppedFavoriteDraft: draft}); await settle();
  f.query.mockResolvedValueOnce({Hotlist: {entries: [], groups: [], total: 0, offset: 0, revision: "fresh-revision", mutations_available: true}});
  f.write.reject(new Error("disk unavailable")); await f.offer.save();
  expect(f.offer.state?.phase).toBe("ready"); expect(f.offer.state?.error).toContain("disk unavailable");
  expect(f.query).not.toHaveBeenCalledWith({ReleaseDroppedFavorite: {token: draft.token}});
  f.execute.mockResolvedValueOnce({FavoriteMutation: mutation}); await f.offer.save();
  expect(f.execute.mock.calls).toEqual([["hotlist.add", {dropped_folder: draft.token, expected_revision: "rev-1"}], ["hotlist.add", {dropped_folder: draft.token, expected_revision: "fresh-revision"}]]);
  expect(f.query.mock.calls.filter(([q]) => typeof q !== "string" && "PrepareDroppedFavorite" in q)).toHaveLength(1);
});
it("reveals the exact already-saved record without adding or claiming Saved feedback", async () => {
  const f = fixture(); await f.offer.open(f.handoff); f.prepare.resolve({DroppedFavoriteDraft: {...draft, saved_id: "already-7"}}); await settle();
  expect(f.offer.state?.existingId).toBe("already-7"); expect(f.offer.state?.feedback).toBeNull(); expect(f.execute).not.toHaveBeenCalled();
  expect(f.query).toHaveBeenCalledWith({ReleaseDroppedFavorite: {token: draft.token}});
});
it("duplicate discovered by Add reveals its record without Saved/Edit/Undo feedback", async () => {
  const f = fixture(); await f.offer.open(f.handoff); f.prepare.resolve({DroppedFavoriteDraft: draft}); await settle();
  f.write.resolve({FavoriteMutation: {changed: false, record_id: "already-8", revision: "rev-3"}}); await f.offer.save();
  expect(f.offer.state?.existingId).toBe("already-8"); expect(f.offer.state?.feedback).toBeNull();
});
it.each(["file", "multiple", "missing", "unsupported"])("%s refusal shows drop-target guidance and never adds", async reason => {
  const f = fixture(); await f.offer.open({...f.handoff, source: {kind: "external", paths: reason === "multiple" ? ["/a", "/b"] : ["/a"]}});
  f.prepare.reject(new Error(reason)); await settle();
  expect(f.offer.state?.phase).toBe("guidance"); expect(f.offer.state?.error).toMatch(/Drop on a favorite to copy.*single folder.*save/);
  expect(f.execute).not.toHaveBeenCalled(); expect(f.release).toHaveBeenCalledTimes(1);
});
it("cancelling a ready offer releases its token without changing the store", async () => {
  const f = fixture(); await f.offer.open(f.handoff); f.prepare.resolve({DroppedFavoriteDraft: draft}); await settle(); f.offer.dismiss();
  expect(f.execute).not.toHaveBeenCalled(); expect(f.query).toHaveBeenCalledWith({ReleaseDroppedFavorite: {token: draft.token}});
  expect(f.release).toHaveBeenCalledTimes(1);
});
it("uses the captured remote root/share in shared Save connection, preserves its returned ID across favorite retry, and never substitutes host-only identity", async () => {
  const f = fixture(); const remote: DroppedFavoriteDraft = {token: 44, name: "Reports", connection: {kind: "sftp", host: "same-host", username: "alex", port: 2201, remote_root: "/root-b", relative_path: "Reports"}};
  await f.offer.open(f.handoff); f.prepare.resolve({DroppedFavoriteDraft: remote}); await settle(); await f.offer.save();
  expect(f.offer.state?.connectionOpen).toBe(true); expect(f.execute).not.toHaveBeenCalled();
  expect(droppedConnectionDraft(remote)).toMatchObject({type: "sftp", intent: "save", host: "same-host", port: 2201, username: "alex", remote_root: "/root-b"});
  expect(droppedConnectionDraft({...remote, connection: {...remote.connection!, kind: "smb", share: "share-b"}})).toMatchObject({type: "smb", intent: "save", host: "same-host", share: "share-b"});
  f.offer.cancelConnection(f.offer.state!.intent); expect(f.offer.state?.connectionOpen).toBe(false); expect(f.execute).not.toHaveBeenCalled();
  await f.offer.save(); f.write.reject(new Error("favorite IO failed")); await f.offer.connectionSaved("exact-root-id", f.offer.state!.intent);
  expect(f.offer.state?.error).toContain("Connection saved; favorite not saved");
  f.execute.mockResolvedValueOnce({FavoriteMutation: mutation}); await f.offer.save();
  expect(f.execute.mock.calls).toEqual(Array.from({length: 2}, () => ["hotlist.add", {dropped_folder: remote.token, expected_revision: "rev-1", saved_connection_id: "exact-root-id"}]));
});
it("ignores a late Save connection receipt from an old owner while a newer remote offer is open", async () => {
  const f = fixture(), remote = {...draft, target: null, connection: {kind: "sftp" as const, host: "server", remote_root: "/old", relative_path: "Reports"}};
  await f.offer.open(f.handoff); f.prepare.resolve({DroppedFavoriteDraft: remote}); await settle(); await f.offer.save();
  const oldIntent = f.offer.state!.intent; f.offer.dismiss();
  f.query.mockResolvedValueOnce({DroppedFavoriteDraft: {...remote, token: 24, connection: {...remote.connection, remote_root: "/new"}}});
  await f.offer.open(f.handoff); await settle(); await f.offer.save();
  f.execute.mockResolvedValueOnce({FavoriteMutation: mutation});
  await f.offer.connectionSaved("old-root-id", oldIntent);
  expect(f.execute).not.toHaveBeenCalled(); expect(f.offer.state?.connectionOpen).toBe(true);
});
it("ignores a late write receipt after dismissal rather than resurrecting Saved feedback for another owner", async () => {
  const f = fixture(); await f.offer.open(f.handoff); f.prepare.resolve({DroppedFavoriteDraft: draft}); await settle();
  const saving = f.offer.save(); f.offer.dismiss();
  f.query.mockResolvedValueOnce({DroppedFavoriteDraft: {...draft, token: 24}});
  await f.offer.open(f.handoff); await settle(); const nextState = f.offer.state;
  f.write.resolve({FavoriteMutation: mutation}); await saving;
  expect(f.offer.state).toBe(nextState); expect(f.offer.state?.feedback).toBeNull();
});
it("releases a ready folder instead of covering a main request opened while metadata was pending", async () => {
  let available = true; const f = fixture({canPresent: () => available});
  await f.offer.open(f.handoff); available = false;
  f.prepare.resolve({DroppedFavoriteDraft: draft}); await settle();
  expect(f.offer.state).toBeNull(); expect(f.query).toHaveBeenCalledWith({ReleaseDroppedFavorite: {token: draft.token}});
  expect(f.release).toHaveBeenCalledTimes(1); expect(f.execute).not.toHaveBeenCalled();
});
it.each(["pointer", "native-retained", "native-external"] as const)("%s control drop hands ownership to the same offer before metadata and preserves listed facts versus external paths", async mode => {
  const f = fixture(), original = f.query.getMockImplementation()!;
  f.query.mockImplementation(async q => {
    if (typeof q !== "string" && "PrepareRecordedTransfer" in q) return {TransferDraft: {
      capture: 76, count: 1, total_bytes: null, operation: "Copy", destination: "", origin: {kind: "dropped"},
    }};
    return original(q);
  });
  const gateway = new CoreCommandGateway(vi.fn(async () => null), f.query), finish = vi.fn(async () => {});
  const drop = new FavoriteDropTransfers({query: f.query, requests: gateway.transfers, capture: vi.fn(async () => 101),
    claim: vi.fn(async () => 17), cancel: vi.fn(async () => {}), finish, message: vi.fn(),
    menu: {destination: () => null, refusal: () => ""}, controlDrop: handoff => f.offer.open(handoff)});
  if (mode === "pointer") {
    const source = {pane: "left" as const, tab: 2, generation: 3, source_id: 4, fallback_index: 0};
    drop.capturePointer(source, 12);
    await drop.pointerDrop({gesture: 12, source, ctrl: false, shift: false, target: {kind: "control"}});
  } else {
    await drop.nativeDrop({id: 101, kind: "drop", recorded: mode === "native-retained", paths: ["/original-folder"],
      sourcePane: mode === "native-retained" ? "left" : null, withinQuickthorn: false, shift: false, ctrl: false, x: 1, y: 2}, {kind: "control"});
    expect(finish).toHaveBeenCalledWith(101, true);
  }
  const source = mode === "native-external" ? {kind: "external", paths: ["/original-folder"]} : {kind: "retained", capture: 17};
  expect(f.query).toHaveBeenCalledWith({PrepareDroppedFavorite: {source, intent: expect.any(String)}});
  expect(f.offer.state?.phase).toBe("inspecting"); expect(f.execute).not.toHaveBeenCalled();
  expect(f.query.mock.calls.filter(([q]) => typeof q !== "string" && "ReleaseTransfer" in q)).toEqual([]);
  f.prepare.resolve({DroppedFavoriteDraft: draft}); await settle();
  expect(f.query.mock.calls.filter(([q]) => typeof q !== "string" && "ReleaseTransfer" in q)).toEqual([[{ReleaseTransfer: {capture: mode === "native-external" ? 76 : 17}}]]);
  drop.dispose(); f.offer.dispose();
});
