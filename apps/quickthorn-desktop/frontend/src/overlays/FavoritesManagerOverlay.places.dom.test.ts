/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { render } from "solid-js/web";
import { CoreError } from "../coreError";
import type { FavoritePairSideRow, FavoriteTarget, FavoriteViewPreset, HotlistEntry, Query, QueryResult } from "../generated/api";

const mocks = vi.hoisted(() => ({ query: vi.fn(), execute: vi.fn(), invalidate: undefined as (() => void) | undefined }));
vi.mock("../api", () => ({ query: mocks.query }));
vi.mock("../coreCommandGateway", () => ({ execute: mocks.execute }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async (callback: () => void) => { mocks.invalidate = callback; return () => {}; } }));
const { FavoritesManagerOverlay } = await import("./FavoritesManagerOverlay");
HTMLDialogElement.prototype.showModal = function () { this.open = true; };
HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };

const text = (...names: string[]): FavoriteTarget => ({ kind: "local", segments: names.map(value => ({ kind: "text" as const, value })) });
const leftView: FavoriteViewPreset = { sort: { key: "mtime", direction: "desc" }, filter: "*.iso", hidden: "show", landing: "newest-file" };
const rightView: FavoriteViewPreset = { hidden: "hide" };
function side(side: "left" | "right", path: string, target: FavoriteTarget, view: FavoriteViewPreset): FavoritePairSideRow {
  return { side, path, target, view, availability: { kind: "ready" } };
}
const leftTarget = text("lib", "left"), rightTarget = text("lib", "right");
const pair: HotlistEntry = {
  id: "pair-a", name: "Import", kind: "pair", path: "/lib/left", target: leftTarget,
  pair: { left: side("left", "/lib/left", leftTarget, leftView), right: side("right", "/lib/right", rightTarget, rightView) },
};
const folder: HotlistEntry = { id: "folder-a", name: "Logs", path: "/var/log", target: text("var", "log") };
let records: HotlistEntry[], revision: string;
let dispose: (() => void) | undefined;

beforeEach(() => {
  records = [pair, folder]; revision = "r1";
  mocks.query.mockReset(); mocks.execute.mockReset(); mocks.invalidate = undefined;
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  mocks.query.mockImplementation(async (request: Query): Promise<QueryResult> => {
    if (request === "Connections") return { Connections: [] };
    const q = request as Record<string, any>;
    const window = (entries: HotlistEntry[], offset = 0) => ({ Hotlist: { entries, revision, offset, total: records.length, groups: [], mutations_available: true } });
    if (q.Favorite) { const index = records.findIndex(r => r.id === q.Favorite.id); return window([records[index]!], index); }
    return window(q.Hotlist.len === 0 ? [] : records);
  });
});
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });
async function settle() { for (let turn = 0; turn < 30; turn += 1) await Promise.resolve(); }
async function mount(initialId?: string) {
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => FavoritesManagerOverlay({ initialId, onClose: () => {} }), host);
  await settle();
}
function section(legend: string): HTMLFieldSetElement {
  const found = [...document.querySelectorAll<HTMLFieldSetElement>("fieldset")].find(f => f.querySelector(":scope > legend")?.textContent === legend);
  expect(found, `fieldset ${legend}`).toBeDefined(); return found!;
}
function control<T extends HTMLElement>(parent: ParentNode, label: string): T {
  const found = [...parent.querySelectorAll<HTMLLabelElement>("label")].find(l => l.firstChild?.textContent === label);
  expect(found, `label ${label}`).toBeDefined();
  return document.getElementById(found!.htmlFor) as unknown as T;
}
function set(element: HTMLInputElement | HTMLSelectElement, value: string) {
  element.value = value; element.dispatchEvent(new Event(element instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
}
function button(label: string): HTMLButtonElement {
  const found = [...document.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent === label);
  expect(found, `button ${label}`).toBeDefined(); return found!;
}
const saveButton = () => document.querySelector<HTMLButtonElement>('[data-testid="favorite-save"]')!;

it("offers Folder or Pair when adding, with a Left and a Right target each carrying a View preset section", async () => {
  await mount("folder-a");
  button("Add path").click(); await settle();
  const kind = control<HTMLSelectElement>(document, "Kind");
  expect([...kind.options].map(o => o.textContent)).toEqual(["Folder", "Pair"]);
  expect(document.getElementById("favorite-left-path")).toBeNull();
  set(kind, "pair"); await settle();
  for (const [name, view] of [["Left", "Left view preset"], ["Right", "Right view preset"]] as const) {
    const target = section(`${name} target`);
    expect(control(target, "Folder path")).not.toBeNull();
    const preset = section(view);
    expect([...control<HTMLSelectElement>(preset, "Sort").options].map(o => o.textContent)).toEqual(["Keep", "Name", "Extension", "Size", "Modified"]);
    expect([...control<HTMLSelectElement>(preset, "Hidden files").options].map(o => o.textContent)).toEqual(["Keep", "Show", "Hide"]);
    expect([...control<HTMLSelectElement>(preset, "Cursor").options].map(o => o.textContent)).toEqual(["Keep", "Newest file"]);
    expect(control<HTMLInputElement>(preset, "Filter text")).not.toBeNull();
  }
});

it("a single folder has its own View preset section and a fixed kind once saved", async () => {
  await mount("folder-a");
  expect(control<HTMLSelectElement>(document, "Kind").disabled).toBe(true);
  expect(document.getElementById("favorite-path")).not.toBeNull();
  expect(section("View preset")).toBeDefined();
  expect(document.getElementById("favorite-right-path")).toBeNull();
});

it("shows both observed sides and presets for a stored pair, not the left side as a folder", async () => {
  await mount("pair-a");
  expect(control<HTMLSelectElement>(document, "Kind").value).toBe("pair");
  expect(control<HTMLInputElement>(section("Left target"), "Folder path").value).toBe(pair.pair!.left.path);
  expect(control<HTMLInputElement>(section("Right target"), "Folder path").value).toBe(pair.pair!.right.path);
  const left = section("Left view preset"), right = section("Right view preset");
  expect(control<HTMLSelectElement>(left, "Sort").value).toBe(leftView.sort!.key);
  expect(control<HTMLSelectElement>(left, "Sort direction").value).toBe(leftView.sort!.direction);
  expect(control<HTMLInputElement>(left, "Filter text").value).toBe(leftView.filter);
  expect(control<HTMLSelectElement>(left, "Cursor").value).toBe(leftView.landing);
  expect(control<HTMLSelectElement>(right, "Hidden files").value).toBe(rightView.hidden);
  expect(control<HTMLSelectElement>(right, "Sort").value).toBe("");
  const row = document.getElementById("manager-favorite-pair-a")!;
  expect(row.getAttribute("aria-label")).toBe(`Pair, Import, Left: ${pair.pair!.left.path}, Right: ${pair.pair!.right.path}`);
});

it("Swap sides changes the draft, Cancel edits restores the stored sides, and Save persists the swap", async () => {
  await mount("pair-a");
  const leftPath = () => control<HTMLInputElement>(section("Left target"), "Folder path").value;
  const rightPath = () => control<HTMLInputElement>(section("Right target"), "Folder path").value;
  expect(saveButton().disabled).toBe(true);
  button("Swap sides").click(); await settle();
  expect([leftPath(), rightPath()]).toEqual([pair.pair!.right.path, pair.pair!.left.path]);
  expect(control<HTMLSelectElement>(section("Left view preset"), "Hidden files").value).toBe(rightView.hidden);
  expect(saveButton().disabled).toBe(false);
  button("Cancel edits").click(); await settle();
  expect([leftPath(), rightPath()]).toEqual([pair.pair!.left.path, pair.pair!.right.path]);
  button("Swap sides").click(); await settle();
  mocks.execute.mockResolvedValueOnce({ FavoriteMutation: { revision: "r2", record_id: "pair-a", changed: true } });
  saveButton().click(); await settle();
  const [command, args] = mocks.execute.mock.calls.at(-1)!;
  expect(command).toBe("hotlist.edit");
  expect(args.expected_revision).toBe("r1");
  expect(args.mutation.record).toMatchObject({ kind: "pair", left: { ...rightTarget, view: rightView }, right: { ...leftTarget, view: leftView } });
});

it("keeps the draft after an invalid filter, marks the filter field and shows no Saved feedback", async () => {
  await mount("pair-a");
  const preset = section("Right view preset");
  set(control<HTMLInputElement>(preset, "Filter text"), "bad\u0007filter"); await settle();
  mocks.execute.mockRejectedValueOnce(new CoreError({ kind: { FavoriteValidation: { field: "right" } }, target: "right",
    reason: "A preset filter cannot contain control characters", action: null }));
  saveButton().click(); await settle();
  const filter = control<HTMLInputElement>(section("Right view preset"), "Filter text");
  expect(filter.getAttribute("aria-invalid")).toBe("true");
  expect(document.getElementById(filter.getAttribute("aria-describedby")!)!.textContent).toContain("control characters");
  expect(control<HTMLInputElement>(section("Left view preset"), "Filter text").getAttribute("aria-invalid")).not.toBe("true");
  expect(control<HTMLInputElement>(section("Right target"), "Folder path").getAttribute("aria-invalid")).not.toBe("true");
  expect(filter.value).toBe("bad\u0007filter");
  expect(saveButton().disabled).toBe(false);
  expect(document.querySelector(".favorites-picker__feedback")).toBeNull();
});

it("keeps the draft after a failed save and a revision conflict", async () => {
  await mount("pair-a");
  set(control<HTMLInputElement>(document, "Name"), "Edited"); await settle();
  mocks.execute.mockRejectedValueOnce(new CoreError({ kind: "FavoriteConflict", reason: "Favorites changed outside this editor", action: "Reload Favorites", target: null }));
  saveButton().click(); await settle();
  expect(document.querySelector('[data-testid="favorite-manager-error"]')!.textContent).toContain("changed outside");
  expect(control<HTMLInputElement>(document, "Name").value).toBe("Edited");
  expect(control<HTMLInputElement>(section("Right target"), "Folder path").value).toBe(pair.pair!.right.path);
  expect(document.querySelector(".favorites-picker__feedback")).toBeNull();
});

it.each(["Left", "Right"] as const)("an unresolvable %s path marks only that side's target controls", async name => {
  await mount("pair-a");
  const other = name === "Left" ? "Right" : "Left";
  set(control<HTMLInputElement>(section(`${name} target`), "Folder path"), "nonsense"); await settle();
  mocks.execute.mockRejectedValueOnce(new CoreError({ kind: { FavoriteValidation: { field: "path" } }, target: "path", reason: "Enter a full or explicit relative path", action: null }));
  saveButton().click(); await settle();
  const bad = control<HTMLInputElement>(section(`${name} target`), "Folder path");
  expect(bad.getAttribute("aria-invalid")).toBe("true");
  expect(document.getElementById(bad.getAttribute("aria-describedby")!)!.textContent).toContain("explicit relative path");
  expect(control<HTMLInputElement>(section(`${other} target`), "Folder path").getAttribute("aria-invalid")).not.toBe("true");
  expect(bad.value).toBe("nonsense");
  expect(saveButton().disabled).toBe(false);
  expect(document.querySelector(".favorites-picker__feedback")).toBeNull();
});

it("UX-17 puts Name, Path, Group and Quick key first, config under a collapsed Advanced, actions in the footer", async () => {
  await mount("folder-a");
  const advanced = document.querySelector<HTMLDetailsElement>('[data-testid="favorite-advanced"]')!;
  expect(advanced.tagName).toBe("DETAILS");
  expect(advanced.open).toBe(false);
  for (const id of ["favorite-kind", "favorite-target-type", "favorite-target-kind", "favorite-sort"]) {
    expect(advanced.contains(document.getElementById(id)), id).toBe(true);
  }
  for (const id of ["favorite-name", "favorite-path", "favorite-group", "favorite-quick-key"]) {
    const field = document.getElementById(id)!;
    expect(advanced.contains(field), id).toBe(false);
    expect(field.compareDocumentPosition(advanced) & Node.DOCUMENT_POSITION_FOLLOWING, id).toBeTruthy();
  }
  expect(advanced.textContent).toContain("Reload");
  expect([...document.querySelectorAll("button")].some(b => b.textContent === "Reload store")).toBe(false);
  const footer = document.querySelector(".favorites-manager__footer")!;
  expect(footer.contains(saveButton())).toBe(true);
  expect(saveButton().getAttribute("form")).toBe("favorite-manager-form");
  expect(footer.contains(button("Remove favorite"))).toBe(true);
});
