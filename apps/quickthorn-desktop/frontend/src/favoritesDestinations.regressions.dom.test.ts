/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent, Show } from "solid-js";
import { render } from "solid-js/web";
import type { Command, FolderOpenContext, Query, QueryResult, TransferValidation } from "./generated/api";

const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("./api", () => ({ query: boundary.query }));
vi.mock("./coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("./events", () => ({ onFavoritesInvalidated: async () => () => {}, onProjectPlacesChanged: async () => () => {} }));
const { coreCommands } = await import("./coreCommandGateway");
const { HotlistOverlay } = await import("./overlays/HotlistOverlay");
const { TransferRequestDialog } = await import("./keys/TransferRequestDialog");
const { Toolbar } = await import("./toolbar/Toolbar");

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
        mode: args.mode ?? "browse", generation: args.generation ?? 0, path_input: false,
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

it("exposes the real toolbar Favorites control as a drop target outside either pane", () => {
  disposers.push(render(() => createComponent(Toolbar, { commands: [], menuItems: [], onActivate: () => {}, onOpenAppearance: () => {},
    backCommandId: "nav.back", forwardCommandId: "nav.forward", upCommandId: "nav.up", locationsCommandId: "locations.show",
    hotlistCommandId: "hotlist.go", quickViewCommandId: "view.quick", findCommandId: "find.start" }), host()));
  const control = document.querySelector<HTMLButtonElement>('[aria-label="Favorites"]')!;
  expect(control).not.toBeNull();
  expect(control.closest(".pane[data-side]")).toBeNull();
  expect(control.closest('[data-favorite-drop="control"]'), "a drag over Favorites needs a target independently of pane hit testing").toBe(control);
});

it("Copy selection here records the inactive right invoking pane, never active left", async () => {
  mountTransfer();
  disposers.push(render(() => createComponent(HotlistOverlay, { pane: "right", capture: Promise.resolve(context), onConfirm: () => {}, onCancel: () => {} }), host()));
  await settle();
  const search = document.querySelector<HTMLInputElement>('[data-testid="favorites-search"]')!;
  inputText(search, "archive"); await settle();
  document.querySelector<HTMLButtonElement>('[aria-label="More folder actions"]')!.click();
  const copy = [...document.querySelectorAll<HTMLButtonElement>("button")].find(button => /Copy selection here/.test(button.textContent ?? ""));
  expect(copy, "every folder result needs Copy selection here in its real Open menu").toBeDefined();
  expect(copy!.disabled).toBe(false); copy!.click(); await settle();
  const preparation = queried.find(q => q.PrepareRecordedTransfer)?.PrepareRecordedTransfer;
  expect(preparation).toMatchObject({ operation: "Copy", destination: favorite.destination.editable_text,
    source: { kind: "pane", source: sources.right } });
  expect(coreCommands.transfers.state()?.draft?.count).toBe(files.right.length);
  expect(document.querySelector(".transfer-request")?.textContent).toMatch(/right pane/i);
  expect(transferInput().value).toBe(favorite.destination.editable_text);
  expect(commands).toEqual([]);
});

it("bounds the picker menu to its clipping dialog and updates after content and viewport resizing", async () => {
  let pickerTop = 94, menuBottom = 293;
  let resized: (() => void) | undefined;
  const observed: Element[] = [];
  vi.stubGlobal("ResizeObserver", class {
    constructor(callback: () => void) { resized = callback; }
    observe(element: Element) { observed.push(element); } disconnect() {}
  });
  const rect = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    if (this.classList.contains("favorites-picker")) return new DOMRect(38, pickerTop, 600, 308);
    if (this.classList.contains("favorites-picker__menu")) return new DOMRect(346, menuBottom - 282, 280, 282);
    return new DOMRect();
  });
  try {
    disposers.push(render(() => createComponent(HotlistOverlay, { pane: "right", capture: Promise.resolve(context), onConfirm: () => {}, onCancel: () => {} }), host()));
    await settle();
    document.querySelector<HTMLButtonElement>('[aria-label="More folder actions"]')!.click(); await settle();
    const menu = document.querySelector<HTMLElement>('[aria-label="Folder actions"]')!;
    expect(observed).toContain(document.querySelector(".favorites-picker__footer"));
    const available = () => menu.style.getPropertyValue("--favorites-menu-available-height");
    expect(available()).toBe(`${menuBottom - pickerTop}px`);
    pickerTop = 124; menuBottom = 245;
    resized!(); await settle();
    expect(available()).toBe(`${menuBottom - pickerTop}px`);
    pickerTop = 8; menuBottom = 412;
    window.dispatchEvent(new Event("resize")); await settle();
    expect(available()).toBe(`${menuBottom - pickerTop}px`);
    expect([...menu.querySelectorAll("button")].map(button => button.textContent)).toEqual(expect.arrayContaining([
      expect.stringMatching(/^Copy selection here/), expect.stringMatching(/^Move selection here/), "Reload favorites",
    ]));
  } finally { rect.mockRestore(); }
});

it("typing a rename after visible suggestions removes them and Enter confirms report-v2.docx literally", async () => {
  await coreCommands.execute("file.copy"); mountTransfer(); await settle();
  const input = transferInput(); inputText(input, "archive"); await settle();
  const list = document.querySelector('.transfer-request [role="listbox"]');
  expect(list, "plain destination text must first show the real favorite suggestions").not.toBeNull();
  expect(list?.textContent).toContain(favorite.name);
  expect(list?.querySelector('[aria-selected="true"]')).toBeNull();
  inputText(input, "report-v2.docx"); await settle();
  expect(document.querySelector('.transfer-request [role="listbox"]')).toBeNull();
  expect(input.value).toBe("report-v2.docx");
  enter(input); await settle();
  expect(commands).toEqual([{ ConfirmTransfer: { capture, destination: "report-v2.docx", interpretation: "ExactPath" } }]);
});

it("preserves the already shipped literal rename confirmation without choosing a suggestion", async () => {
  await coreCommands.execute("file.copy"); mountTransfer(); await settle();
  const input = transferInput(); inputText(input, "report-v2.docx"); await settle(); enter(input); await settle();
  expect(commands).toEqual([{ ConfirmTransfer: { capture, destination: "report-v2.docx", interpretation: "ExactPath" } }]);
});
