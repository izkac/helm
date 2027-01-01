/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent, createSignal, Show } from "solid-js";
import { render } from "solid-js/web";
import type { Command, FolderOpenContext, Query, QueryResult, TransferValidation } from "./generated/api";

const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("./api", () => ({ query: boundary.query }));
vi.mock("./coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("./events", () => ({ onFavoritesInvalidated: async () => () => {}, onProjectPlacesChanged: async () => () => {} }));
const { coreCommands } = await import("./coreCommandGateway");
const { CoreError } = await import("./coreError");
const { HotlistOverlay } = await import("./overlays/HotlistOverlay");
const { TransferRequestDialog } = await import("./keys/TransferRequestDialog");


const context: FolderOpenContext = {
  source: { pane: "right", tab: 17, route_generation: 3 },
  other: { pane: "left", tab: 2, route_generation: 8 },
};
const sources = {
  left: { pane: "left", tab: context.other.tab, source_id: 102, generation: 8, fallback_index: 0 },
  right: { pane: "right", tab: context.source.tab, source_id: 317, generation: 23, fallback_index: 0 },
};
const files = {
  left: [{ name: "left-only.txt", size: 7 }],
  right: [{ name: "report.docx", size: 13 }, { name: "notes.txt", size: 29 }],
};
const favorite = {
  id: "favorite-archive", favorite_id: "favorite-archive", name: "Archive", path: "/archive",
  target: { kind: "local", segments: [{ kind: "text", value: "archive" }] },
  availability: { kind: "ready" }, existing_tabs: [], recent: false,
  destination: { target: { kind: "local", segments: [{ kind: "text", value: "archive" }] },
    display: "/archive", editable_text: "/archive/", availability: { kind: "available" } },
};
let disposers: (() => void)[] = [];
let capture = 0;
let queried: Record<string, any>[];
let commands: Command[];
function valid(token: number, destination: string): TransferValidation {
  return { capture: token, destination, interpretation: destination.endsWith("/") ? "Directory" : "ExactPath", resolved_destination: destination, refusal: null };
}
async function settle() { for (let i = 0; i < 40; i++) await Promise.resolve(); }
function host() { const element = document.createElement("div"); document.body.append(element); return element; }
function inputText(input: HTMLInputElement, value: string) { input.value = value; input.dispatchEvent(new Event("input", { bubbles: true })); }
function enter(input: HTMLInputElement) { input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })); }
function transferInput() { return document.querySelector<HTMLInputElement>(".transfer-request input")!; }
function mountTransfer() {
  const element = host();
  disposers.push(render(() => createComponent(Show, {
    get when() { return coreCommands.transfers.state(); }, keyed: true,
    children: () => createComponent(TransferRequestDialog, { requests: coreCommands.transfers }),
  }), element));
}

beforeEach(() => {
  queried = []; commands = []; capture = 0;
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  boundary.query.mockReset(); boundary.send.mockReset();
  // Only the IPC boundary is replaced. Components, folder controller, gateway,
  // transfer ownership, validation sequencing and keyboard handlers stay real.
  boundary.query.mockImplementation(async (request: Query): Promise<QueryResult> => {
    if (request === "Workspace") return { Workspace: {
      active_side: "left", left: { side: "left", active_tab: sources.left.tab, tabs: [{ tab: sources.left.tab, path: "/left", route: { kind: "file", path: "/left" } }] },
      right: { side: "right", active_tab: sources.right.tab, tabs: [{ tab: sources.right.tab, path: "/right", route: { kind: "file", path: "/right" } }] },
    } } as QueryResult;
    if (typeof request === "string") throw new Error(`Unexpected query: ${request}`);
    const q = request as Record<string, any>; queried.push(q);
    if (q.FolderContext) return { FolderContext: context };
    if (q.Commands) return { Commands: [] };
    if (q.Hotlist) return { Hotlist: { entries: [], groups: [], revision: "store", offset: 0, total: 0, mutations_available: true } };
    if (q.FolderFavoriteDraft) throw new Error("Current folder is not savable in this fixture");
    if (q.FolderSearch) {
      const args = q.FolderSearch.query;
      const rows = args.mode === "destination" ? (args.text === "archive" ? [favorite] : []) : [favorite];
      return { FolderSearch: { rows, revision: "search", store_revision: "store", text: args.text, source: args.source,
        mode: args.mode ?? "browse", generation: args.generation ?? 0, path_input: args.text === "/archive",
        entry: { kind: args.text === "/archive" ? "path" : "search" },
        offset: 0, more: false, total: rows.length, quick_keys: [],
        bindings: { open: "Enter", new_tab: "Ctrl+Enter", other: "Alt+Enter", quick_key_modifier: "Alt", copy_here: "F5", move_here: "F6" } } } as QueryResult;
    }
    if (q.ListWindow) {
      const side = q.ListWindow.tab === sources.right.tab ? "right" : "left";
      return { Window: { complete: true, enumeration_phase: "Complete", cursor_index: 0, ...sources[side], total: files[side].length,
        rows: files[side].map(file => ({ ...file, is_dir: false, is_hidden: false, is_symlink: false, selected: true })) } } as QueryResult;
    }
    if (q.ExportFiles) {
      const side = q.ExportFiles.pane as "left" | "right";
      return { FileExport: { ...sources[side], directory: `/${side}`, entries: files[side].map(file => ({ name: file.name, path: `/${side}/${file.name}`, os_path: `/${side}/${file.name}` })) } } as QueryResult;
    }
    if (q.ResolveTransferDestination) return { TransferDestination: { generation: q.ResolveTransferDestination.query.generation,
      favorite_id: favorite.favorite_id, result_id: favorite.id, destination: favorite.destination } } as unknown as QueryResult;
    if (q.PrepareTransfer || q.PrepareRecordedTransfer) {
      const args = q.PrepareRecordedTransfer ?? q.PrepareTransfer;
      const side: "left" | "right" = args.source?.source?.pane ?? "left";
      return { TransferDraft: { capture: ++capture, operation: args.operation, count: files[side].length,
        total_bytes: files[side].reduce((sum, file) => sum + file.size, 0), destination: args.destination ?? "/right/", origin: { kind: "pane", pane: side } } } as QueryResult;
    }
    if (q.ValidateTransfer) return { TransferValidation: valid(q.ValidateTransfer.capture, q.ValidateTransfer.destination) };
    if (q.ReleaseTransfer) return { TransferReleased: q.ReleaseTransfer };
    throw new Error(`Unexpected query: ${JSON.stringify(request)}`);
  });
  boundary.send.mockImplementation(async (command: Command) => {
    commands.push(command);
    if (typeof command !== "string" && "ConfirmTransfer" in command) {
      const args = command.ConfirmTransfer;
      return { TransferConfirmation: { validation: valid(args.capture, args.destination), job: args.capture } };
    }
    throw new Error(`Unexpected command: ${JSON.stringify(command)}`);
  });
});
afterEach(async () => {
  coreCommands.transfers.dismiss(); await settle();
  disposers.forEach(dispose => dispose()); disposers = [];
  document.body.replaceChildren(); vi.unstubAllGlobals();
});

function button(label: string) { return [...document.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent?.includes(label))!; }
async function picker(revision?: () => unknown) {
  mountTransfer();
  const confirmed = vi.fn(), cancelled = vi.fn();
  disposers.push(render(() => createComponent(HotlistOverlay, { pane: "right", capture: Promise.resolve(context), get keymapRevision() { return revision?.(); }, onConfirm: confirmed, onCancel: cancelled }), host()));
  await settle();
  const search = document.querySelector<HTMLInputElement>('[data-testid="favorites-search"]')!;
  inputText(search, "archive"); await settle();
  document.querySelector<HTMLButtonElement>('[aria-label="More folder actions"]')!.click(); await settle();
  return { search, confirmed, cancelled };
}
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(yes => { resolve = yes; });
  return { promise, resolve };
}
function wrapQuery(intercept: (q: Record<string, any>) => Promise<QueryResult | undefined>) {
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: Query) => {
    const reply = typeof q === "string" ? undefined : await intercept(q);
    return reply ?? original(q);
  });
}

it.each([false, true])("6.1 queued preview skips obsolete exports (disposed=%s)", async disposed => {
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (request: Query) => {
    const result = await original(request);
    if (typeof request !== "string" && "FolderSearch" in request) {
      result.FolderSearch.rows = [favorite, { ...favorite, id: "older-target" }, { ...favorite, id: "latest-target" }];
      result.FolderSearch.total = result.FolderSearch.rows.length;
    }
    if (typeof request !== "string" && "ResolveTransferDestination" in request)
      result.TransferDestination.result_id = request.ResolveTransferDestination.query.input.kind === "search_result"
        ? request.ResolveTransferDestination.query.input.id : undefined;
    return result;
  });
  const f = await picker();
  await coreCommands.awaitIdle();
  queried = [];
  const blocked = deferred<void>();
  const earlierCapture = coreCommands.capture(() => blocked.promise);
  await settle();
  for (let index = 0; index < 2; index++) {
    f.search.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, cancelable: true }));
    await settle();
  }
  if (disposed) disposers.pop()!();
  blocked.resolve();
  await earlierCapture; await coreCommands.awaitIdle(); await settle();
  expect(queried.filter(q => q.ExportFiles)).toHaveLength(disposed ? 0 : 1);
  expect(queried.filter(q => q.ResolveTransferDestination).map(q => q.ResolveTransferDestination.query.input.id))
    .toEqual(disposed ? [] : ["latest-target"]);
  if (!disposed) expect(button("Copy selection here").disabled).toBe(false);
  expect(coreCommands.transfers.state()).toBeNull();
  expect(queried.some(q => q.PrepareRecordedTransfer)).toBe(false);
  expect(commands).toEqual([]);
});

it.each(["destination", "source"] as const)("6.1 preview superseded during %s read skips its export", async stage => {
  const f = await picker();
  await coreCommands.awaitIdle(); queried = [];
  const blocked = deferred<void>();
  let readingOlder = false;
  wrapQuery(async q => {
    if (q.ResolveTransferDestination?.query.input.query?.text === "older target") {
      readingOlder = true;
      if (stage === "destination") await blocked.promise;
    }
    if (stage === "source" && readingOlder && q.ListWindow) await blocked.promise;
    return undefined;
  });
  inputText(f.search, "older target"); await settle();
  expect(readingOlder).toBe(true);
  inputText(f.search, "latest target"); await settle();
  blocked.resolve();
  await coreCommands.awaitIdle(); await settle();
  expect(queried.filter(q => q.ExportFiles)).toHaveLength(1);
  expect(button("Copy selection here").disabled).toBe(false);
  expect(coreCommands.transfers.state()).toBeNull();
  expect(queried.some(q => q.PrepareRecordedTransfer)).toBe(false);
  expect(commands).toEqual([]);
});

it.each(["search", "menu"])("6.2 shared F5 is consumed from %s focus and opens the recorded request", async focus => {
  const f = await picker();
  const target = focus === "search" ? f.search : button("Copy selection here");
  target.focus();
  const event = new KeyboardEvent("keydown", { key: "F5", bubbles: true, cancelable: true });
  target.dispatchEvent(event);
  expect(event.defaultPrevented).toBe(true);
  await settle();
  expect(queried.filter(q => q.PrepareRecordedTransfer)).toHaveLength(1);
  expect(coreCommands.transfers.state()?.draft?.operation).toBe("Copy");
  expect(commands).toEqual([]);
});

it("6.2 rebound metadata drives hints and keys while F5 stays consumed", async () => {
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: Query) => {
    const response = await original(q);
    if (typeof q !== "string" && "FolderSearch" in q)
      response.FolderSearch.bindings = { ...response.FolderSearch.bindings, copy_here: "Ctrl+Shift+C", move_here: null };
    return response;
  });
  const f = await picker();
  expect(button("Copy selection here").textContent).toContain("Ctrl+Shift+C");
  expect(button("Move selection here").disabled).toBe(false);
  const old = new KeyboardEvent("keydown", { key: "F5", bubbles: true, cancelable: true });
  f.search.dispatchEvent(old); await settle();
  expect(old.defaultPrevented).toBe(true);
  expect(coreCommands.transfers.state()).toBeNull();
  f.search.dispatchEvent(new KeyboardEvent("keydown", { key: "c", ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true }));
  await settle();
  expect(coreCommands.transfers.state()?.draft?.operation).toBe("Copy");
  expect(commands).toEqual([]);
});

it("6.2 unavailable F5/F6 never reload or prepare a transfer", async () => {
  wrapQuery(async q => { if (q.ExportFiles) throw new Error("Nothing chosen"); return undefined; });
  const f = await picker();
  for (const key of ["F5", "F6"]) {
    const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
    f.search.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
  }
  await settle();
  expect(queried.some(q => q.PrepareRecordedTransfer)).toBe(false);
  expect(commands).toEqual([]);
});

it("6.2 an open picker refreshes metadata and routes safe shared sequences after a registry edit", async () => {
  let copy = "F5";
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: Query) => (q as unknown) === "FolderPickerBindings"
    ? { FolderPickerBindings: { open: "Enter", new_tab: "Ctrl+Enter", other: "Alt+Enter", quick_key_modifier: "Alt", copy_here: copy, move_here: "F6" } }
    : original(q));
  const [revision, setRevision] = createSignal(0);
  const f = await picker(revision);
  expect(button("Copy selection here").textContent).toContain("F5");
  copy = "Ctrl+K, Ctrl+C"; setRevision(value => value + 1); await settle();
  expect(button("Copy selection here").textContent).toContain(copy);
  f.search.dispatchEvent(new KeyboardEvent("keydown", { key: "F5", bubbles: true, cancelable: true }));
  await settle(); expect(coreCommands.transfers.state()).toBeNull();
  for (const key of ["k", "c"]) {
    const event = new KeyboardEvent("keydown", { key, ctrlKey: true, bubbles: true, cancelable: true });
    f.search.dispatchEvent(event); expect(event.defaultPrevented).toBe(true);
  }
  await settle();
  expect(coreCommands.transfers.state()?.draft?.operation).toBe("Copy");
  expect(queried.filter(q => q.PrepareRecordedTransfer)).toHaveLength(1);
});

it("6.3 cancel preserves picker query/selection and confirmation closes both with the invoking pane", async () => {
  const f = await picker();
  const pickerElement = document.querySelector<HTMLDialogElement>('[data-testid="favorites-picker"]')!;
  const selected = pickerElement.querySelector('[aria-selected="true"]')?.id;
  button("Copy selection here").click(); await settle();
  expect(transferInput()).not.toBeNull();
  button("Cancel").click(); await settle();
  expect(document.querySelector('[data-testid="favorites-picker"]')).toBe(pickerElement);
  expect(pickerElement.open).toBe(true);
  expect(f.search.value).toBe("archive");
  expect(pickerElement.querySelector('[aria-selected="true"]')?.id).toBe(selected);
  expect(document.activeElement).toBe(f.search);
  button("Move selection here").click(); await settle();
  enter(transferInput()); await settle();
  expect(f.confirmed).toHaveBeenCalledExactlyOnceWith("right");
  expect(pickerElement.open).toBe(false);
  expect(document.querySelector(".transfer-request")).toBeNull();
  expect(commands).toEqual([{ ConfirmTransfer: { capture, destination: favorite.destination.editable_text, interpretation: "Directory" } }]);
});

it("6.3 capture queues before later selection input and repeated activation owns one recorded request", async () => {
  await picker();
  const destination = deferred<QueryResult>();
  const validate = deferred<QueryResult>();
  let prepared = 0, changed = false, capturedAfterChange = false, generation = 0;
  wrapQuery(async q => {
    if (q.ResolveTransferDestination) { generation = q.ResolveTransferDestination.query.generation; return destination.promise; }
    if (q.PrepareRecordedTransfer) { prepared++; capturedAfterChange = changed; }
    if (q.ValidateTransfer) return validate.promise;
    return undefined;
  });
  boundary.send.mockImplementation(async c => { commands.push(c); changed = true; return null; });
  const copy = button("Copy selection here");
  copy.click(); copy.click();
  const later = coreCommands.dispatch({ Execute: { id: "select.clear" } });
  await settle();
  expect(changed).toBe(false);
  expect(prepared).toBe(0);
  expect(coreCommands.transfers.state()).toBeNull();
  destination.resolve({ TransferDestination: { generation, result_id: favorite.id, destination: favorite.destination } } as unknown as QueryResult);
  await settle();
  await later;
  expect(prepared).toBe(1);
  expect(capturedAfterChange).toBe(false);
  expect(changed).toBe(true);
  expect(document.querySelectorAll(".transfer-request")).toHaveLength(1);
  expect(coreCommands.transfers.state()?.draft?.count).toBe(files.right.length);
  expect(commands).toEqual([{ Execute: { id: "select.clear" } }]);
  validate.resolve({ TransferValidation: valid(capture, favorite.destination.editable_text) });
  await settle();
});

it("6.3 refused capture leaves the picker open with its reason and no request or job", async () => {
  const f = await picker();
  wrapQuery(async q => { if (q.PrepareRecordedTransfer) throw new Error("The source selection changed during capture."); return undefined; });
  button("Move selection here").click(); await settle();
  expect(document.querySelector(".transfer-request")).toBeNull();
  expect(coreCommands.transfers.state()).toBeNull();
  expect(document.querySelector<HTMLDialogElement>('[data-testid="favorites-picker"]')?.open).toBe(true);
  expect(document.querySelector('[data-testid="favorites-error"]')?.textContent).toContain("selection changed");
  expect(f.search.value).toBe("archive");
  expect(commands).toEqual([]);
});

it("6.3 picker ignores child Enter/Escape and late dismissal releases a recorded capture", async () => {
  const f = await picker();
  button("Copy selection here").click(); await settle();
  const pickerDialog = document.querySelector<HTMLDialogElement>('[data-testid="favorites-picker"]')!;
  f.search.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
  pickerDialog.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  expect(pickerDialog.open).toBe(true);
  expect(commands).toEqual([]);
  button("Cancel").click(); await settle();
  expect(queried.some(q => q.ReleaseTransfer)).toBe(true);

  const preparation = deferred<QueryResult>();
  wrapQuery(async q => q.PrepareRecordedTransfer ? preparation.promise : undefined);
  button("Copy selection here").click(); await settle();
  pickerDialog.close();
  preparation.resolve({ TransferDraft: { capture: 999, operation: "Copy", count: files.right.length, destination: "/archive/", origin: { kind: "pane", pane: "right" } } });
  await settle();
  expect(document.querySelector(".transfer-request")).toBeNull();
  expect(queried.some(q => q.ReleaseTransfer?.capture === 999)).toBe(true);
  expect(commands).toEqual([]);
});

it("6.1 disables empty sources with the real export refusal and never opens a request", async () => {
  wrapQuery(async q => { if (q.ExportFiles) throw new Error("There is nothing chosen in the source pane."); return undefined; });
  await picker();
  expect(button("Copy selection here").disabled).toBe(true);
  expect(button("Move selection here").disabled).toBe(true);
  expect(document.querySelector('[id="picker-transfer-reason"]')?.textContent).toContain("nothing chosen");
  button("Copy selection here").click(); await settle();
  expect(queried.some(q => q.PrepareRecordedTransfer)).toBe(false);
  expect(commands).toEqual([]);
});

it("6.1 unavailable remote destinations say to open first without connection or capture", async () => {
  wrapQuery(async q => q.ResolveTransferDestination ? { TransferDestination: {
    generation: q.ResolveTransferDestination.query.generation, result_id: favorite.id,
    destination: { ...favorite.destination, availability: { kind: "not_connected", connection_id: "remote", label: "Remote archive" } },
  } } as QueryResult : undefined);
  await picker();
  expect(button("Copy selection here").disabled).toBe(true);
  expect(document.querySelector('[id="picker-transfer-reason"]')?.textContent).toContain("Open this folder first");
  expect(queried.some(q => q.PrepareRecordedTransfer || q.ExportFiles)).toBe(false);
  expect(commands).toEqual([]);
});

it("6.1 echoes the selected search page with matching inner and outer generation", async () => {
  wrapQuery(async q => {
    const args = q.ResolveTransferDestination?.query;
    if (args?.input.kind === "search_result" && args.input.query.generation !== args.generation)
      throw new Error("Search generation mismatch");
    return undefined;
  });
  await picker();
  expect(button("Copy selection here").disabled).toBe(false);
  button("Copy selection here").click(); await settle();
  expect(coreCommands.transfers.state()?.draft?.count).toBe(files.right.length);
  const resolution = queried.filter(q => q.ResolveTransferDestination).at(-1)?.ResolveTransferDestination.query;
  expect(resolution.input).toMatchObject({ kind: "search_result", id: favorite.id, revision: "search",
    query: { text: "archive", source: "favorites", mode: "browse", offset: 0, len: 200, outline: true, generation: resolution.generation } });
  // The list belongs to the invoking pane. Asked without it, the core ranks for
  // the active pane and refuses the row whenever the two panes differ.
  const shown = queried.filter(q => q.FolderSearch?.query.text === "archive").at(-1)!.FolderSearch.query;
  const { generation: _shown, expected_revision: _expected, ...listed } = shown;
  expect(listed.context).toEqual(context.source);
  expect(resolution.input.query).toMatchObject(listed);
});

it.each(["favorites", "recent", "open_tabs"] as const)("6.1 Copy and Move are available for %s folder results", async source => {
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: Query) => {
    const response = await original(q);
    if (typeof q !== "string" && "FolderSearch" in q && q.FolderSearch.query.mode !== "destination") {
      response.FolderSearch.rows = [{ ...favorite, id: source + "-row", favorite_id: source === "favorites" ? favorite.favorite_id : null,
        recent: source === "recent", existing_tabs: source === "open_tabs" ? [{ pane: "left", tab: sources.left.tab }] : [] }];
      response.FolderSearch.source = source;
    }
    if (typeof q !== "string" && "ResolveTransferDestination" in q) response.TransferDestination.result_id = source + "-row";
    return response;
  });
  await picker();
  expect(button("Copy selection here").textContent).toContain("right pane");
  expect(button("Move selection here").disabled).toBe(false);
  button("Move selection here").click(); await settle();
  expect(queried.find(q => q.PrepareRecordedTransfer)?.PrepareRecordedTransfer).toMatchObject({ operation: "Move", source: { kind: "pane", source: sources.right } });
  expect(queried.filter(q => q.ResolveTransferDestination).at(-1)?.ResolveTransferDestination.query.input).toMatchObject({ kind: "search_result", id: source + "-row", query: { source } });
  expect(commands).toEqual([]);
});

/** The core refuses a row of an older list, as it does when a folder becomes recent meanwhile. */
function outdate(refused: (revision: string, text: string) => boolean) {
  let listed = 0;
  wrapQuery(async q => {
    if (q.FolderSearch) {
      const args = q.FolderSearch.query;
      return { FolderSearch: { rows: [favorite], revision: `list-${++listed}`, store_revision: "store", text: args.text, source: args.source,
        mode: "browse", generation: args.generation, path_input: false, entry: { kind: "search" }, offset: 0, more: false, total: 1, quick_keys: [],
        bindings: { open: "Enter", new_tab: "Ctrl+Enter", other: "Alt+Enter", quick_key_modifier: "Alt", copy_here: "F5", move_here: "F6" } } } as unknown as QueryResult;
    }
    if (q.ResolveTransferDestination && refused(q.ResolveTransferDestination.query.input.revision, q.ResolveTransferDestination.query.input.query.text))
      throw new CoreError({ kind: "FolderTargetStale", reason: "The captured folder tab closed, moved, or navigated.", action: null, target: null });
    return undefined;
  });
  return () => listed;
}

it("offers Copy and Move again after background work outdated the shown list", async () => {
  let current = "";
  // Typing loads a new list by itself, so only the list that typing loaded counts.
  outdate((revision, text) => { if (!current && text) current = revision; return revision === current; });
  await picker(); await coreCommands.awaitIdle(); await settle();
  expect(current).not.toBe("");
  expect(document.querySelector("#picker-transfer-reason")).toBeNull();
  expect(button("Copy selection here").disabled).toBe(false);
  expect(button("Move selection here").disabled).toBe(false);
});

it("says why Copy is unavailable when every new list is outdated too", async () => {
  const listed = outdate(() => true);
  await picker();
  for (let i = 0; i < 8; i++) { await coreCommands.awaitIdle(); await settle(); }
  expect(button("Copy selection here").disabled).toBe(true);
  expect(document.querySelector("#picker-transfer-reason")?.textContent).toContain("closed, moved, or navigated");
  expect(listed()).toBeLessThan(10);
});

it("reloads the list when it became outdated between the check and Copy", async () => {
  let blocked = "";
  outdate(revision => revision === blocked);
  await picker(); await coreCommands.awaitIdle(); await settle();
  blocked = queried.filter(q => q.ResolveTransferDestination).at(-1)!.ResolveTransferDestination.query.input.revision;
  button("Copy selection here").click(); await coreCommands.awaitIdle(); await settle();
  expect(document.body.textContent).toContain("The folder list has just changed. Try again.");
  button("Copy selection here").click(); await coreCommands.awaitIdle(); await settle();
  expect(transferInput().value).toBe("/archive/");
});

it("6.1 explicit path actions use the typed core-resolved target", async () => {
  const f = await picker();
  boundary.send.mockImplementation(async (command: Command) => {
    if (typeof command !== "string" && "Execute" in command && command.Execute.id === "folders.resolve")
      return { FolderDestination: { path: "/archive", target: favorite.target, availability: { kind: "ready" }, existing_tabs: [] } };
    if (typeof command !== "string" && "Execute" in command && command.Execute.id === "folders.complete")
      return { FolderCompletion: { status: "complete", rows: [], generation: 0, text: "/archive", scanned: 0, incomplete: false } };
    return null;
  });
  inputText(f.search, "/archive"); await settle();
  expect(button("Copy selection here").disabled).toBe(false);
  button("Copy selection here").click(); await settle();
  expect(queried.filter(q => q.ResolveTransferDestination).at(-1)?.ResolveTransferDestination.query.input).toEqual({ kind: "target", source: "favorites", target: favorite.target });
  expect(coreCommands.transfers.state()?.destination).toBe(favorite.destination.editable_text);
  expect(commands).toEqual([]);
});

it("6.3 a changed invoking route is refused without activating or retargeting it", async () => {
  await picker();
  wrapQuery(async q => q.FolderContext ? { FolderContext: { ...context, source: { ...context.source, route_generation: context.source.route_generation + 1 } } } : undefined);
  button("Copy selection here").click(); await settle();
  expect(coreCommands.transfers.state()).toBeNull();
  expect(queried.some(q => q.PrepareRecordedTransfer)).toBe(false);
  expect(document.querySelector('[data-testid="favorites-error"]')?.textContent).toContain("source location changed");
  expect(commands).toEqual([]);
});

it("6.3 disposing the picker also dismisses its owned child request", async () => {
  await picker();
  button("Copy selection here").click(); await settle();
  expect(coreCommands.transfers.state()?.draft).toBeDefined();
  disposers.pop()!(); await settle();
  expect(coreCommands.transfers.state()).toBeNull();
  expect(queried.some(q => q.ReleaseTransfer?.capture === capture)).toBe(true);
  expect(commands).toEqual([]);
});

it("6.3 a refused duplicate route cannot adopt a request owned by another entrance", async () => {
  await picker();
  await coreCommands.execute("file.copy"); await settle();
  const owner = coreCommands.transfers.state()?.owner;
  button("Copy selection here").click(); await settle();
  disposers.pop()!(); await settle();
  expect(coreCommands.transfers.state()?.owner).toBe(owner);
  expect(queried.some(q => q.PrepareRecordedTransfer)).toBe(false);
});

it.each(["left", "right", "dropped"] as const)("6.1 ordinary request summary names its recorded %s origin", async origin => {
  wrapQuery(async q => q.PrepareTransfer ? { TransferDraft: { capture: ++capture, operation: q.PrepareTransfer.operation,
    count: files.right.length, destination: "/archive/", total_bytes: files.right.reduce((sum, file) => sum + file.size, 0),
    origin: origin === "dropped" ? { kind: "dropped" } : { kind: "pane", pane: origin } } } : undefined);
  await coreCommands.execute("file.copy"); mountTransfer(); await settle();
  expect(document.querySelector(".transfer-request")?.textContent).toContain(origin === "dropped" ? "Source: dropped items" : `Source: ${origin} pane`);
  expect(commands).toEqual([]);
});

it("6.1 recorded requests display the operation actually captured by core", async () => {
  await coreCommands.transfers.openRecorded(async () => ({ TransferDraft: {
    capture: ++capture, operation: "Copy", origin: { kind: "dropped" }, destination: "/archive/", count: files.right.length,
  } }), () => true, { accepted: vi.fn(), cancelled: vi.fn() });
  mountTransfer(); await settle();
  expect(document.querySelector(".transfer-request h2")?.textContent).toBe("Copy");
  expect(commands).toEqual([]);
});

it("6.1 an obsolete destination preview cannot enable the newly selected target", async () => {
  const old = deferred<QueryResult>();
  const current = deferred<QueryResult>();
  let staleGeneration = 0, currentGeneration = 0;
  wrapQuery(async q => {
    if (q.ResolveTransferDestination) {
      const args = q.ResolveTransferDestination.query;
      if (args.input.query.text === "archive") { staleGeneration = args.generation; return old.promise; }
      if (args.input.query.text !== "another") return undefined;
      currentGeneration = args.generation;
      return current.promise;
    }
    return undefined;
  });
  const opening = picker(); await settle();
  const f = await opening;
  inputText(f.search, "another"); await settle();
  old.resolve({ TransferDestination: { generation: staleGeneration, result_id: favorite.id, destination: favorite.destination } } as unknown as QueryResult);
  await settle();
  expect(button("Copy selection here").disabled).toBe(true);
  current.resolve({ TransferDestination: { generation: currentGeneration, result_id: favorite.id,
    destination: { ...favorite.destination, availability: { kind: "unsupported", reason: "New target is unavailable" } } } } as QueryResult);
  await settle();
  expect(document.querySelector('[id="picker-transfer-reason"]')?.textContent).toContain("New target is unavailable");
  expect(commands).toEqual([]);
});
