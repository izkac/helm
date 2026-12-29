/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { CoreError } from "../coreError";
import { TransferRequests } from "../transferRequest";
import { TransferRequestDialog } from "../keys/TransferRequestDialog";
import { createFindController } from "./find";
import { findBackend } from "./findTestBackend";
import { mountWith, typeInto, unmountAll } from "./findOverlayHarness";
import type { DynamicResolutionRef, QueryResult, ResolvedAliasPath } from "../generated/api";
const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {}, onProjectPlacesChanged: async () => () => {} }));
const { setup, picker, settle, press, button, resolution, context, native, page, rows } = await import("./dynamicPickerFixture");
let disposers: (() => void)[] = [];
let requests: TransferRequests | undefined;
const failure = (text = "@build/src") => ({ kind: "dynamic_target" as const, favorite_id: "build", text, error: { kind: "needs_resolution" as const, template: "{repo}/src" } });
function refused(text?: string) { return new CoreError({ kind: { AliasPath: { error: failure(text) } }, reason: "Use Show target", action: null, target: null }); }
const alias = (reference: DynamicResolutionRef, text = "@build/src"): ResolvedAliasPath => ({ text, favorite_id: "build", alias: "build", label: "Build", rest: "src", bare: false, directory_intent: false, target: native, display: "C:/native-display/src", store_revision: "store", dynamic_resolution: reference });
beforeEach(() => setup(boundary));
afterEach(async () => { disposers.forEach(d => d()); disposers = []; unmountAll(); requests?.dismiss(); requests = undefined; await settle(); document.body.replaceChildren(); vi.unstubAllGlobals(); });
it("6.2 picker alias Show target composes in core and sends the retained reference and exact native expectation on activation", async () => {
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => q.FolderSearch && q.FolderSearch.query.text ? { FolderSearch: { ...page(q.FolderSearch.query, []), entry: { kind: "alias", outcome: { kind: "error", error: failure(q.FolderSearch.query.text) } } } } : original(q));
  const send = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation(async (c: any) => {
    if (c.Execute?.id === "folders.resolve") { const a = alias(c.Execute.args.dynamic_resolution); return { FolderDestination: { target: a.target, path: a.display, alias: a, source: "favorites" } }; }
    if (c.Execute?.id === "folders.complete") return { FolderCompletion: { ...c.Execute.args, status: "complete", rows: [], scanned: 0, incomplete: false } };
    return send(c);
  });
  const view = await picker(); disposers.push(view.dispose); view.input.value = "@build/src"; view.input.dispatchEvent(new Event("input", { bubbles: true })); await settle();
  expect(boundary.query.mock.calls.filter(([q]) => q.ResolveFavoriteTarget)).toHaveLength(0);
  button("Show target Ctrl+K, T").click(); await settle();
  const args = boundary.query.mock.calls.find(([q]) => q.ResolveFavoriteTarget)![0].ResolveFavoriteTarget.query;
  expect(args).toMatchObject({ source: { kind: "favorite", id: "build" }, context, allow_filesystem: true });
  const reference = { intent: args.intent, generation: args.generation };
  expect(boundary.send.mock.calls.find(([c]) => c.Execute?.id === "folders.resolve")![0].Execute.args).toMatchObject({ path: "@build/src", dynamic_resolution: reference, context });
  expect(document.body.textContent).toContain("C:/native-display/src"); press(view.input, "Enter"); await settle();
  expect(boundary.send.mock.calls.find(([c]) => c.Execute?.id === "folders.open")![0].Execute.args).toMatchObject({ alias_expectation: { target: native, dynamic_resolution: reference }, destination: { dynamic_resolution: reference } });
});
it("6.2 selecting a no-I/O alias suggestion previews without filesystem permission or child enumeration", async () => {
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => {
    if (q.FolderSearch && q.FolderSearch.query.text) return { FolderSearch: { ...page(q.FolderSearch.query, []), entry: { kind: "alias", outcome: { kind: "error", error: failure(q.FolderSearch.query.text) }, ...(q.FolderSearch.query.text === "@d" ? { completions: { rows: [{ favorite_id: "build", alias: "date", label: "Date", display: "{home}/{yyyy}", insert_text: "@date/" }], more: false, store_revision: "store" } } : {}) } } };
    if (q.Favorite) return { Hotlist: { entries: [{ id: "build", name: "Date", target: rows[0]!.target, path: rows[0]!.path, dynamic: rows[0]!.dynamic }], groups: [], revision: "store", offset: 0, total: 1, mutations_available: true } };
    return original(q);
  });
  const send = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation(async (c: any) => {
    if (c.Execute?.id === "folders.resolve") { const a = alias(c.Execute.args.dynamic_resolution, "@date/"); return { FolderDestination: { target: a.target, path: a.display, alias: a, source: "favorites" } }; }
    if (c.Execute?.id === "folders.complete") return { FolderCompletion: { ...c.Execute.args, status: "complete", rows: [], scanned: 0, incomplete: false } };
    return send(c);
  });
  const view = await picker(); disposers.push(view.dispose); view.input.value = "@d"; view.input.dispatchEvent(new Event("input", { bubbles: true })); await settle();
  expect(boundary.query.mock.calls.filter(([q]) => q.ResolveFavoriteTarget)).toHaveLength(0); press(view.input, "Tab"); await settle();
  expect(boundary.query.mock.calls.find(([q]) => q.ResolveFavoriteTarget)?.[0].ResolveFavoriteTarget.query).toMatchObject({ source: { kind: "favorite", id: "build" }, allow_filesystem: false });
  expect(boundary.send.mock.calls.filter(([c]) => c.Execute?.id === "folders.complete")).toHaveLength(0);
});
async function transferFixture(suggestions = false) {
  let reference: DynamicResolutionRef | undefined;
  const query = vi.fn(async (q: any): Promise<QueryResult> => {
    if (q.PrepareTransfer) return { TransferDraft: { capture: 7, operation: "Copy", count: 1, destination: "/out", origin: { kind: "pane", pane: "right" } } };
    if (q.FolderContext) return { FolderContext: context };
    if (q.ResolveFavoriteTarget) { const a = q.ResolveFavoriteTarget.query; reference = { intent: a.intent, generation: a.generation }; return { FavoriteTargetResolution: resolution(a, { class: "file_system" }) }; }
    if (q.ValidateTransfer) {
      if (q.ValidateTransfer.destination.startsWith("@") && !q.ValidateTransfer.alias_expectation) throw refused(q.ValidateTransfer.destination);
      return { TransferValidation: { capture: 7, destination: q.ValidateTransfer.destination, interpretation: "Directory", ...(q.ValidateTransfer.alias_expectation ? { alias: alias(reference!, q.ValidateTransfer.destination) } : {}) } };
    }
    if (q.FolderSearch) return { FolderSearch: { ...page(q.FolderSearch.query, suggestions ? [rows[1]!] : []), mode: "destination", ...(suggestions ? {} : { entry: { kind: "alias", outcome: { kind: "error", error: failure(q.FolderSearch.query.text) } } }) } };
    if (q.ResolveTransferDestination) return { TransferDestination: { generation: q.ResolveTransferDestination.query.generation,
      ...(q.ResolveTransferDestination.query.input.kind === "path" ? { alias: alias(reference!), favorite_id: "build" } : {}), destination: { target: native, display: "C:/native-display/src", editable_text: "C:/native-display/src/", availability: { kind: "available" } } } };
    if (q.ReleaseTransfer) return { TransferReleased: q.ReleaseTransfer };
    throw new Error(JSON.stringify(q));
  });
  const send = vi.fn(async (c: any): Promise<QueryResult | null> => c.ConfirmTransfer ? { TransferConfirmation: { job: 9, validation: { capture: 7, destination: "@build/src", interpretation: "Directory", alias: alias(reference!) } } } : null);
  requests = new TransferRequests(read => read(), query, send); await requests.open("Copy"); await settle();
  const host = document.body.appendChild(document.createElement("div")); disposers.push(render(() => createComponent(TransferRequestDialog, { requests: requests! }), host)); await settle();
  return { query, send, input: host.querySelector("input")! };
}
it("6.2 transfer alias has a real explicit Show target action and retains its typed reference through validation and commit", async () => {
  const { query, send, input } = await transferFixture(); requests!.edit("@build/src"); await settle();
  button("Show target").click(); await settle();
  const start = query.mock.calls.find(([q]) => q.ResolveFavoriteTarget)![0].ResolveFavoriteTarget.query;
  const reference = { intent: start.intent, generation: start.generation };
  expect(query.mock.calls.some(([q]) => q.ResolveTransferDestination?.query.input.dynamic_resolution?.intent === reference.intent)).toBe(true);
  expect(requests!.state()?.validation?.alias?.dynamic_resolution).toEqual(reference);
  press(input, "Enter"); await settle(); expect(send.mock.calls.find(([q]) => q.ConfirmTransfer)?.[0].ConfirmTransfer.alias_expectation).toMatchObject({ target: native, dynamic_resolution: reference });
});
it("6.2 F1 filesystem favorite selection waits for Show target and fills a concrete destination without navigation", async () => {
  const { query, send, input } = await transferFixture(true); requests!.edit("build"); await settle(); press(input, "ArrowDown"); await settle();
  expect(query.mock.calls.filter(([q]) => q.ResolveFavoriteTarget)).toHaveLength(0); button("Show target").click(); await settle();
  expect(query.mock.calls.find(([q]) => q.ResolveFavoriteTarget)![0].ResolveFavoriteTarget.query).toMatchObject({ allow_filesystem: true, source: { kind: "favorite", id: "newest" } });
  button("Use target").click(); await settle(); expect(input.value).toBe("C:/native-display/src/");
  expect(send.mock.calls.every(([command]) => command.Execute?.id === "folders.cancel")).toBe(true);
});
it("6.2 an F1 pick error stays visible and leaves the destination unchanged", async () => {
  const { query, input } = await transferFixture(true); requests!.edit("build"); await settle(); press(input, "ArrowDown"); await settle(); button("Show target").click(); await settle();
  const read = query.getMockImplementation()!;
  query.mockImplementation(async (q: any) => { if (q.ResolveTransferDestination) throw new CoreError({ kind: "FolderTargetStale", reason: "The destination capture changed", target: null, action: null }); return read(q); });
  await expect(requests!.chooseSuggestion(requests!.state()!.dynamicFavorite!)).resolves.toBe(false);
  expect(input.value).toBe("build"); expect(document.body.textContent).toContain("destination capture changed");
});
it("6.2 Find exposes explicit filesystem alias resolution and sends its final native identity/reference to find.start", async () => {
  const backend = findBackend({ hits: [{ path: "/prior/keep.txt" }], roots: ["/prior"], live: true, complete: false });
  let reference: DynamicResolutionRef | undefined;
  const query = vi.fn(async (q: any): Promise<QueryResult> => {
    if (q.FolderContext) return { FolderContext: context };
    if (q.ResolveFavoriteTarget) { const a = q.ResolveFavoriteTarget.query; reference = { intent: a.intent, generation: a.generation }; return { FavoriteTargetResolution: resolution(a, { class: "file_system" }) }; }
    if (q.ResolveTransferDestination) {
      const a = q.ResolveTransferDestination.query; if (a.input.text.startsWith("@") && !a.input.dynamic_resolution) throw refused(a.input.text);
      return { TransferDestination: { generation: a.generation, ...(a.input.dynamic_resolution ? { alias: alias(reference!) } : {}), destination: { target: native, display: "C:/native-display/src", availability: { kind: "available" } } } };
    }
    return backend.query(q);
  });
  const controller = createFindController({ query, dispatch: backend.dispatch, pollMs: 60_000 }); disposers.push(() => { controller.setOpen(false); controller.stopPolling(); });
  mountWith(controller, { activePanePath: "/prior", resumeOnMount: true }); await settle(); await typeInto("find-root-input", "@build/src");
  const before = controller.snapshot(); button("Show target").click(); await settle(); expect(backend.starts()).toHaveLength(0);
  expect(controller.rootPathPreview("@build/src")?.resolution?.dynamic_resolution).toEqual(reference);
  expect(controller.snapshot().hits).toEqual(before.hits); await controller.start();
  expect(backend.starts()[0]).toMatchObject({ root: "@build/src", alias_expectations: [{ root_index: 0, expectation: { target: native, dynamic_resolution: reference } }] });
});
