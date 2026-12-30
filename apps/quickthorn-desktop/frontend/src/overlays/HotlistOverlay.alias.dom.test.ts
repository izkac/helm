/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { AliasPathOutcome, FolderEntryObservation, FolderOpenContext, ResolvedAliasPath, ResolvedFolderDestination } from "../generated/api";

const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {}, onProjectPlacesChanged: async () => () => {} }));
const { HotlistOverlay } = await import("./HotlistOverlay");
const { CoreError } = await import("../coreError");
const context: FolderOpenContext = { source: { pane: "right", tab: 17, route_generation: 3 }, other: { pane: "left", tab: 2, route_generation: 8 } };
const target = { kind: "local" as const, segments: [{ kind: "text" as const, value: "project" }] };
const resolution = (text = "@Proj/src"): ResolvedAliasPath => ({ text, alias: "Proj", favorite_id: "project-id", label: "Project files", rest: "src", target,
  display: "/project/src", bare: false, directory_intent: false, store_revision: "saved-7" });
const resolved = (r = resolution()): FolderEntryObservation => ({ kind: "alias", outcome: { kind: "resolved", resolution: r } });
const unknown = (text = "@Pr"): FolderEntryObservation => ({ kind: "alias", outcome: { kind: "error", error: {
  kind: "unknown_alias", text, entered_name: "Pr", literal_hint: "./@Pr", suggestions: [{ favorite_id: "project-id", alias: "Proj", label: "Project files" }],
} }, completions: { rows: [{ favorite_id: "project-id", alias: "Proj", label: "Project files", display: "/project", insert_text: "@Proj/" }], more: true, store_revision: "saved-7" } });
let classify: (text: string) => FolderEntryObservation;
let opens: Record<string, any>[];
let complete: (args: Record<string, any>) => unknown;
let opening: (args: Record<string, any>) => unknown;
let disposers: (() => void)[] = [];
let pendingRefusals: (() => void)[] = [];
async function settle() { for (let n = 0; n < 50; n++) await Promise.resolve(); }
beforeEach(() => {
  classify = text => text ? resolved(resolution(text)) : { kind: "search" };
  opens = [];
  complete = args => ({ FolderCompletion: { ...args, status: "complete", rows: [], scanned: 0, incomplete: false } });
  opening = args => ({ FolderOpen: { intent: args.intent, status: "opened" } });
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  boundary.query.mockReset(); boundary.send.mockReset();
  boundary.query.mockImplementation(async (q: any) => {
    if (q.Commands) return { Commands: [] };
    if (q.PlaceAvailability) return { PlaceAvailability: { add_both_panes: { state: "available" } } };
    if (q.Hotlist) return { Hotlist: { entries: [], groups: [], revision: "saved-7", offset: 0, total: 0, mutations_available: true } };
    if (q.FolderFavoriteDraft) throw new Error("No current draft in alias fixture");
    if (q.FolderSearch) return { FolderSearch: { ...q.FolderSearch.query, outline: undefined, rows: [], pairs: [], groups: [], revision: "query-1", store_revision: "saved-7", more: false,
      total: 0, quick_keys: [], entry: classify(q.FolderSearch.query.text), bindings: { open: "Enter", new_tab: "Ctrl+Enter", other: "Alt+Enter", quick_key_modifier: "Alt" } } };
    if (q.FolderCompletion) return complete(q.FolderCompletion);
    throw new Error(`Unexpected query ${JSON.stringify(q)}`);
  });
  boundary.send.mockImplementation(async (command: any) => {
    const { id, args } = command.Execute ?? {};
    if (id === "folders.open") { opens.push(args); return opening(args); }
    if (id === "folders.complete") return complete(args);
    if (id === "folders.cancel") return "Ok";
    if (id === "folders.resolve") return { FolderDestination: { target, path: args.path, source: "all" } };
    throw new Error(`Unexpected command ${JSON.stringify(command)}`);
  });
});
afterEach(async () => { pendingRefusals.forEach(refuse => refuse()); pendingRefusals = []; await settle(); disposers.forEach(d => d()); disposers = []; document.body.replaceChildren(); vi.unstubAllGlobals(); });
async function picker() {
  const host = document.createElement("div"); document.body.append(host);
  const confirmed = vi.fn();
  disposers.push(render(() => createComponent(HotlistOverlay, { capture: Promise.resolve(context), onConfirm: confirmed, onCancel: vi.fn() }), host));
  await settle();
  return { confirmed, input: document.querySelector<HTMLInputElement>('[data-testid="favorites-search"]')! };
}
async function type(input: HTMLInputElement, text: string) { input.value = text; input.dispatchEvent(new Event("input", { bubbles: true })); await settle(); }
function press(input: Element, key: string, init: KeyboardEventInit = {}) { const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init }); input.dispatchEvent(event); return event; }
function button(label: string) { return [...document.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent === label)!; }
function expectation(r: ResolvedAliasPath) { return { text: r.text, target: r.target, store_revision: r.store_revision, bare: r.bare, directory_intent: r.directory_intent }; }

async function pendingNativeOpen() {
  const parent = resolution("@Proj/");
  const native = { ...parent, text: "@Proj/native\ufffd/", target: { kind: "local" as const, segments: [{ kind: "native" as const, encoding: "unix_bytes" as const, hex: "61ff" }] }, display: "/old/native\ufffd", directory_intent: true };
  const current = { ...native, target: { kind: "local" as const, segments: [{ kind: "native" as const, encoding: "unix_bytes" as const, hex: "62ff" }] }, display: "/changed/native\ufffd", store_revision: "saved-8" };
  let reject!: (error: unknown) => void;
  const pending = new Promise<never>((_, refused) => { reject = refused; });
  complete = args => ({ FolderCompletion: { ...args, status: "complete", rows: [{ name: "native\ufffd", destination: { path: native.display, target: native.target, alias: native, source: "all" } }], scanned: 1, incomplete: false } });
  opening = args => opens.length === 1 ? pending : { FolderOpen: { intent: args.intent, status: "opened" } };
  const view = await picker(); await type(view.input, parent.text); press(view.input, "Tab"); await settle();
  expect(view.input.value).toBe(native.text);
  expect(document.activeElement).toBe(view.input);
  press(document.activeElement!, "Enter"); await settle();
  // jsdom neither blurs on disable nor lets blur() act on a disabled input.
  // Temporarily enable only to model the native UA's loss of focus.
  if (document.activeElement instanceof HTMLInputElement && document.activeElement.disabled) {
    const focused = document.activeElement; focused.disabled = false; focused.blur(); focused.disabled = true;
  }
  expect(opens).toHaveLength(1);
  expect(opens[0]).toMatchObject({ context, destination: { target: native.target }, alias_expectation: expectation(native) });
  const refuse = () => reject(new CoreError({ kind: { AliasPath: { error: { kind: "stale_resolution", text: native.text, expected_revision: native.store_revision, current: { kind: "resolved", resolution: current } } } }, reason: "Alias changed", action: null, target: null }));
  pendingRefusals.push(refuse);
  return { ...view, native, current, refuse };
}

it("keeps keyboard focus for a native stale refusal and sends B only on the actual active element's second Enter", async () => {
  const { input, confirmed, native, current, refuse } = await pendingNativeOpen();
  expect(input.readOnly).toBe(true);
  expect(press(document.activeElement!, "Tab").defaultPrevented).toBe(false);
  for (const key of ["x", "ArrowDown", "Enter", "F5"]) {
    expect(press(document.activeElement!, key).defaultPrevented).toBe(true);
  }
  expect(press(document.activeElement!, "@", { ctrlKey: true, altKey: true }).defaultPrevented).toBe(true);
  await settle(); expect(input.value).toBe(native.text);
  expect(opens).toHaveLength(1);
  refuse(); await settle();
  expect(input.disabled).toBe(false); expect(input.readOnly).toBe(false);
  expect(input.value).toBe(native.text);
  expect(document.querySelector('[role="option"]')?.textContent).toContain(current.display);
  expect(confirmed).not.toHaveBeenCalled(); expect(opens).toHaveLength(1);
  expect(document.activeElement).toBe(input);
  press(document.activeElement!, "Enter"); await settle();
  expect(opens).toHaveLength(2);
  expect(opens[1]).toMatchObject({ context, destination: { target: current.target }, alias_expectation: expectation(current) });
  expect(confirmed).toHaveBeenCalledTimes(1);
});

it.each(["moved", "closed", "disposed"])("does not steal focus after a pending picker was %s", async boundary => {
  const { refuse, confirmed } = await pendingNativeOpen();
  const other = boundary === "moved" ? document.querySelector<HTMLButtonElement>('[aria-label="Close Favorites"]')!
    : document.body.appendChild(document.createElement("button"));
  if (boundary === "closed") {
    const close = document.querySelector<HTMLButtonElement>('[aria-label="Close Favorites"]')!;
    expect(press(document.activeElement!, "Tab").defaultPrevented).toBe(false);
    close.focus(); // Model native Tab navigation, absent in jsdom.
    const event = press(close, "Enter");
    expect(event.defaultPrevented).toBe(false);
    close.click(); // jsdom does not perform the button's native Enter activation.
  }
  if (boundary === "disposed") { disposers.forEach(d => d()); disposers = []; }
  other.focus(); expect(document.activeElement).toBe(other);
  refuse(); await settle();
  expect(document.activeElement).toBe(other);
  expect(opens).toHaveLength(1); expect(confirmed).not.toHaveBeenCalled();
});

it("switches an alias to the exact core-observed existing tab", async () => {
  const tab = { pane: "left" as const, tab: 43, route_generation: 19 };
  const r = { ...resolution(), existing_tabs: [tab] };
  classify = text => text ? resolved(r) : { kind: "search" };
  const { input, confirmed } = await picker(); await type(input, r.text);
  document.querySelector<HTMLButtonElement>('[aria-label="More folder actions"]')!.click(); await settle();
  const action = button("Switch to existing tab"); expect(action).toBeDefined(); action.click(); await settle();
  expect(opens).toHaveLength(1);
  expect(opens[0]).toMatchObject({ context, mode: "switch_tab", existing_tab: tab, alias_expectation: expectation(r), destination: { path: r.text } });
  expect(confirmed).toHaveBeenCalledTimes(1);
});

it("replaces stale switch metadata with the current target's tab before deliberate retry", async () => {
  const first = { pane: "right" as const, tab: 41, route_generation: 11 }, next = { pane: "left" as const, tab: 43, route_generation: 19 };
  const r = { ...resolution(), existing_tabs: [first] }, current = { ...r, target: { kind: "local" as const, segments: [{ kind: "text" as const, value: "changed" }] }, display: "/changed", store_revision: "saved-8", existing_tabs: [next] };
  classify = text => text ? resolved(r) : { kind: "search" };
  opening = args => { if (opens.length === 1) throw new CoreError({ kind: { AliasPath: { error: { kind: "stale_resolution", text: r.text, expected_revision: r.store_revision, current: { kind: "resolved", resolution: current } } } }, reason: "Alias changed", action: null, target: null }); return { FolderOpen: { intent: args.intent, status: "opened" } }; };
  const { input, confirmed } = await picker(); await type(input, r.text);
  document.querySelector<HTMLButtonElement>('[aria-label="More folder actions"]')!.click(); await settle();
  const action = button("Switch to existing tab"); expect(action).toBeDefined(); action.click(); await settle();
  expect(opens).toHaveLength(1); expect(confirmed).not.toHaveBeenCalled();
  button("Retry opening").click(); await settle();
  expect(opens).toHaveLength(2);
  expect(opens[1]).toMatchObject({ mode: "switch_tab", existing_tab: next, alias_expectation: expectation(current) });
});

it("does not reuse the old tab when a stale alias has no current tab match", async () => {
  const r = { ...resolution(), existing_tabs: [{ pane: "right" as const, tab: 41, route_generation: 11 }] };
  const current = { ...r, target: { kind: "local" as const, segments: [{ kind: "text" as const, value: "changed" }] }, display: "/changed", store_revision: "saved-8", existing_tabs: [] };
  classify = text => text ? resolved(r) : { kind: "search" };
  opening = () => { throw new CoreError({ kind: { AliasPath: { error: { kind: "stale_resolution", text: r.text, expected_revision: r.store_revision, current: { kind: "resolved", resolution: current } } } }, reason: "Alias changed", action: null, target: null }); };
  const { input } = await picker(); await type(input, r.text);
  document.querySelector<HTMLButtonElement>('[aria-label="More folder actions"]')!.click(); await settle();
  const action = button("Switch to existing tab"); expect(action).toBeDefined(); action.click(); await settle();
  button("Retry opening").click(); await settle();
  expect(opens).toHaveLength(1);
  document.querySelector<HTMLButtonElement>('[aria-label="More folder actions"]')!.click(); await settle();
  expect(button("Switch to existing tab")).toBeUndefined();
});

it.each(["current", "new_tab", "other", "other_new_tab"])("renders core alias metadata and commits raw text with its displayed expectation in %s mode", async mode => {
  const r = { ...resolution(), existing_tabs: [{ pane: "left" as const, tab: 43, route_generation: 19 }] }; classify = text => text ? resolved(r) : { kind: "search" };
  const { input, confirmed } = await picker(); await type(input, r.text);
  expect(boundary.query.mock.calls.some(([q]) => q.FolderSearch?.query.text === r.text)).toBe(true);
  const row = document.querySelector('[role="option"]')!;
  expect(row.textContent).toContain(r.label); expect(row.textContent).toContain(r.text); expect(row.textContent).toContain(r.display);
  expect(row.getAttribute("aria-label")).toContain(r.label); expect(row.getAttribute("aria-label")).toContain(r.text);
  expect(opens).toEqual([]);
  if (mode === "current") press(input, "Enter");
  else { document.querySelector<HTMLButtonElement>('[aria-label="More folder actions"]')!.click(); await settle(); button(mode === "new_tab" ? "New tab" : mode === "other" ? "Other pane" : "New tab in other pane").click(); }
  await settle();
  expect(opens).toHaveLength(1);
  expect(opens[0]).toMatchObject({ context, mode, destination: { path: r.text, context, source: "favorites" }, alias_expectation: expectation(r) });
  expect(opens[0]!.destination.target).toBeUndefined(); expect(opens[0]!.destination.favorite_id).toBeUndefined();
  expect(opens[0]!.existing_tab).toBeUndefined();
  expect(confirmed).toHaveBeenCalledTimes(1);
});

it("switches a Tab-selected native child with the child's observations instead of its parent's", async () => {
  const parentTab = { pane: "left" as const, tab: 44, route_generation: 9 }, childTab = { pane: "right" as const, tab: 48, route_generation: 12 };
  const parent = { ...resolution("@Proj/"), existing_tabs: [parentTab] };
  const child = { ...parent, text: "@Proj/native\ufffd/", target: { kind: "local" as const, segments: [{ kind: "native" as const, encoding: "unix_bytes" as const, hex: "6eff" }] }, display: "/project/native\ufffd", bare: false, directory_intent: true, existing_tabs: [childTab] };
  classify = text => text ? resolved({ ...parent, text }) : { kind: "search" };
  complete = args => ({ FolderCompletion: { ...args, status: "complete", rows: [{ name: "native\ufffd", destination: { path: child.display, target: child.target, alias: child, source: "all" } }], scanned: 1, incomplete: false } });
  const { input } = await picker(); await type(input, parent.text); press(input, "Tab"); await settle();
  expect(input.value).toBe(child.text);
  document.querySelector<HTMLButtonElement>('[aria-label="More folder actions"]')!.click(); await settle();
  button("Switch to existing tab").click(); await settle();
  expect(opens).toHaveLength(1);
  expect(opens[0]).toMatchObject({ mode: "switch_tab", existing_tab: childTab, destination: { target: child.target }, alias_expectation: expectation(child) });
});

it("shows unknown errors, suggestions and literal hint; Enter cannot open the first completion, Tab only fills it", async () => {
  classify = text => text === "@Pr" ? unknown() : text ? resolved(resolution(text)) : { kind: "search" };
  const { input } = await picker(); await type(input, "@Pr");
  expect(document.querySelector('[data-testid="favorites-error"]')?.textContent).toContain("./@Pr");
  expect(document.body.textContent).toContain("Project files"); expect(document.body.textContent).toContain("More aliases");
  press(input, "Enter"); await settle(); expect(opens).toEqual([]); expect(input.value).toBe("@Pr");
  expect(press(input, "Tab").defaultPrevented).toBe(true); await settle();
  expect(input.value).toBe("@Proj/"); expect(opens).toEqual([]);
  press(input, "Enter"); await settle(); expect(opens[0]!.destination.path).toBe("@Proj/");
});

it("redisplays a stale changed destination and requires another deliberate Enter", async () => {
  const r = resolution(), next = { ...r, target: { kind: "saved_connection" as const, connection_id: "build-host", relative_path: "src" }, display: "sftp://build/src", connection_label: "Build server", store_revision: "saved-8" };
  const current: AliasPathOutcome = { kind: "resolved", resolution: next };
  opening = args => { if (opens.length === 1) throw new CoreError({ kind: { AliasPath: { error: { kind: "stale_resolution", text: r.text, expected_revision: r.store_revision, current_revision: next.store_revision, current } } }, reason: "Alias changed", action: null, target: null }); return { FolderOpen: { intent: args.intent, status: "opened" } }; };
  const { input, confirmed } = await picker(); await type(input, r.text); press(input, "Enter"); await settle();
  expect(opens).toHaveLength(1); expect(confirmed).not.toHaveBeenCalled();
  expect(document.querySelector('[role="option"]')?.textContent).toContain(next.display);
  expect(document.querySelector('[role="option"]')?.textContent).toContain(next.connection_label);
  expect(document.querySelector('[role="option"]')?.getAttribute("aria-label")).toContain(next.connection_label);
  expect(input.value).toBe(r.text);
  press(input, "Enter"); await settle(); expect(opens).toHaveLength(2);
  expect(opens[1]!.alias_expectation).toEqual(expectation(next)); expect(confirmed).toHaveBeenCalledTimes(1);
});

it("Tab keeps an alias child's full native target and core insertion text instead of reconstructing a display path", async () => {
  const r = resolution("@Proj/"), child = { ...r, text: "@Proj/child�/", target: { kind: "local" as const, segments: [{ kind: "native" as const, encoding: "unix_bytes" as const, hex: "6368696c64ff" }] }, display: "/project/child�", bare: false, directory_intent: true };
  const destination: ResolvedFolderDestination = { path: child.display, target: child.target, alias: child, source: "all" };
  classify = text => text ? resolved({ ...r, text }) : { kind: "search" };
  complete = args => ({ FolderCompletion: { ...args, status: "complete", rows: [{ name: "child�", destination }], scanned: 1, incomplete: false } });
  const { input } = await picker(); await type(input, r.text); press(input, "ArrowDown"); press(input, "Tab"); await settle();
  expect(input.value).toBe(child.text); expect(opens).toEqual([]);
  press(input, "Enter"); await settle();
  expect(opens[0]!.destination.target).toEqual(child.target); expect(opens[0]!.alias_expectation).toEqual(expectation(child));
});

it("renders core pair refusal inline without navigation or child enumeration", async () => {
  classify = text => text ? { kind: "alias", outcome: { kind: "error", error: { kind: "not_a_folder_destination", favorite_id: "pair", text } } } : { kind: "search" };
  const { input } = await picker(); await type(input, "@pair"); press(input, "Enter"); await settle();
  expect(document.querySelector('[data-testid="favorites-error"]')?.textContent).toMatch(/pair|one folder/i);
  expect(opens).toEqual([]); expect(boundary.send.mock.calls.some(([c]) => c.Execute?.id === "folders.complete")).toBe(false);
});

it("uses core ordinary-path classification for a literal escaped folder", async () => {
  classify = text => text ? { kind: "path" } : { kind: "search" };
  const { input } = await picker(); await type(input, "./@types"); press(input, "Enter"); await settle();
  expect(opens).toHaveLength(1); expect(opens[0]!.alias_expectation).toBeUndefined(); expect(opens[0]!.destination.target).toEqual(target);
});

it.each(["Enter", "Retry opening"])("a stale native child preview replaces the retained completion before %s", async action => {
  const r = resolution("@Proj/"), native = { ...r, text: "@Proj/native�/", target: { kind: "local" as const, segments: [{ kind: "native" as const, encoding: "unix_bytes" as const, hex: "ff" }] }, display: "/old/native�", directory_intent: true };
  const current = { ...native, target, display: "/changed/native�", store_revision: "saved-8" };
  complete = args => ({ FolderCompletion: { ...args, status: "complete", rows: [{ name: "native�", destination: { path: native.display, target: native.target, alias: native, source: "all" } }], scanned: 1, incomplete: false } });
  opening = args => { if (opens.length === 1) throw new CoreError({ kind: { AliasPath: { error: { kind: "stale_resolution", text: native.text, expected_revision: native.store_revision, current: { kind: "resolved", resolution: current } } } }, reason: "Alias changed", action: null, target: null }); return { FolderOpen: { intent: args.intent, status: "opened" } }; };
  const { input } = await picker(); await type(input, r.text); press(input, "Tab"); await settle(); press(input, "Enter"); await settle();
  expect(document.querySelector('[role="option"]')?.textContent).toContain(current.display);
  expect(opens).toHaveLength(1); if (action === "Enter") press(input, "Enter"); else button("Retry opening").click(); await settle();
  expect(opens[1]!.alias_expectation).toEqual(expectation(current));
  expect(opens[1]!.destination.target).toEqual(current.target);
});

it.each([
  ["keyboard", "Enter"], ["keyboard", "Retry opening"],
  ["click", "Enter"], ["click", "Retry opening"],
])("a directly selected native child redisplays its current identity after %s activation before %s", async (selection, retry) => {
  const parent = resolution("@Proj/"), native = { ...parent, text: "@Proj/native�/", target: { kind: "local" as const, segments: [{ kind: "native" as const, encoding: "unix_bytes" as const, hex: "61ff" }] }, display: "/old/native�", directory_intent: true };
  const current = { ...native, target: { kind: "local" as const, segments: [{ kind: "native" as const, encoding: "unix_bytes" as const, hex: "62ff" }] }, display: "/changed/native�", store_revision: "saved-8" };
  complete = args => ({ FolderCompletion: { ...args, status: "complete", rows: [{ name: "native�", destination: { path: native.display, target: native.target, alias: native, source: "all" } }], scanned: 1, incomplete: false } });
  opening = args => { if (opens.length === 1) throw new CoreError({ kind: { AliasPath: { error: { kind: "stale_resolution", text: native.text, expected_revision: native.store_revision, current: { kind: "resolved", resolution: current } } } }, reason: "Alias changed", action: null, target: null }); return { FolderOpen: { intent: args.intent, status: "opened" } }; };
  const { input, confirmed } = await picker(); await type(input, parent.text);
  expect(input.value).toBe(parent.text);
  if (selection === "keyboard") { press(input, "ArrowDown"); press(input, "Enter"); }
  else document.querySelector<HTMLElement>('[role="option"][aria-label*="folder completion"]')!.click();
  await settle();
  expect(opens).toHaveLength(1); expect(confirmed).not.toHaveBeenCalled();
  expect(opens[0]).toMatchObject({ destination: { target: native.target }, alias_expectation: expectation(native) });
  expect(input.value).toBe(native.text);
  expect(document.querySelector('[role="option"]')?.textContent).toContain(current.display);
  if (retry === "Enter") press(input, "Enter"); else button("Retry opening").click();
  await settle();
  expect(opens).toHaveLength(2);
  expect(opens[1]).toMatchObject({ destination: { target: current.target }, alias_expectation: expectation(current) });
  expect(confirmed).toHaveBeenCalledTimes(1);
});

it.each([["keyboard", true], ["keyboard", false], ["click", true], ["click", false]])("a directly selected stale child uses only current Switch matches after %s (B tab=%s)", async (selection, hasCurrentTab) => {
  const oldTab = { pane: "right" as const, tab: 31, route_generation: 4 }, currentTab = { pane: "right" as const, tab: 32, route_generation: 5 };
  const parent = resolution("@Proj/"), native = { ...parent, text: "@Proj/native�/", target: { kind: "local" as const, segments: [{ kind: "native" as const, encoding: "unix_bytes" as const, hex: "61ff" }] }, display: "/old/native�", directory_intent: true, existing_tabs: [oldTab] };
  const current = { ...native, target: { kind: "local" as const, segments: [{ kind: "native" as const, encoding: "unix_bytes" as const, hex: "62ff" }] }, display: "/changed/native�", store_revision: "saved-8", existing_tabs: hasCurrentTab ? [currentTab] : [] };
  complete = args => ({ FolderCompletion: { ...args, status: "complete", rows: [{ name: "native�", destination: { path: native.display, target: native.target, alias: native, source: "all" } }], scanned: 1, incomplete: false } });
  opening = args => { if (opens.length === 1) throw new CoreError({ kind: { AliasPath: { error: { kind: "stale_resolution", text: native.text, expected_revision: native.store_revision, current: { kind: "resolved", resolution: current } } } }, reason: "Alias changed", action: null, target: null }); return { FolderOpen: { intent: args.intent, status: "opened" } }; };
  const { input } = await picker(); await type(input, parent.text);
  if (selection === "keyboard") { press(input, "ArrowDown"); press(input, "Enter"); }
  else document.querySelector<HTMLElement>('[role="option"][aria-label*="folder completion"]')!.click();
  await settle(); expect(opens).toHaveLength(1);
  document.querySelector<HTMLButtonElement>('[aria-label="More folder actions"]')!.click(); await settle();
  const switchButton = button("Switch to existing tab");
  if (!hasCurrentTab) { expect(switchButton).toBeUndefined(); expect(opens).toHaveLength(1); return; }
  switchButton.click(); await settle();
  expect(opens).toHaveLength(2);
  expect(opens[1]).toMatchObject({ mode: "switch_tab", existing_tab: currentTab, destination: { target: current.target }, alias_expectation: expectation(current) });
});
