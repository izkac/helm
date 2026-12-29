/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { render } from "solid-js/web";
import { CoreError } from "../coreError";
import type { FavoriteGroup, FavoriteMutation, HotlistEntry, Query, QueryResult } from "../generated/api";

const mocks = vi.hoisted(() => ({ query: vi.fn(), execute: vi.fn(), invalidate: undefined as (() => void) | undefined }));
vi.mock("../api", () => ({ query: mocks.query }));
vi.mock("../coreCommandGateway", () => ({ execute: mocks.execute }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async (callback: () => void) => { mocks.invalidate = callback; return () => {}; } }));
const { FavoritesManagerOverlay } = await import("./FavoritesManagerOverlay");
HTMLDialogElement.prototype.showModal = function () { this.open = true; };
HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
let dispose: (() => void) | undefined;
let groups: FavoriteGroup[], revision: string;
const record: HotlistEntry = { id: "favorite", name: "Source", path: "/source", target: { kind: "local", segments: [{ kind: "text", value: "source" }] } };
const conflict = new CoreError({ kind: "FavoriteConflict", reason: "Favorites changed outside this editor", action: "Reload Favorites", target: null });

beforeEach(() => {
  groups = [{ id: "work", name: "Work" }, { id: "personal", name: "Personal" }]; revision = "observed-group-revision";
  mocks.query.mockReset(); mocks.execute.mockReset(); mocks.invalidate = undefined;
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  mocks.query.mockImplementation(async (request: Query): Promise<QueryResult> => {
    if (request === "Connections") return { Connections: [] };
    const entries = typeof request === "object" && "Hotlist" in request && request.Hotlist.len === 0 ? [] : [record];
    return { Hotlist: { entries, revision, offset: 0, total: 1, groups: groups.map(group => ({ ...group })), mutations_available: true } };
  });
  mocks.execute.mockImplementation(async (_command: string, args: { expected_revision: string; mutation: FavoriteMutation }) => {
    if (args.expected_revision !== revision) throw conflict;
    if (args.mutation.kind !== "save_group") throw new Error("unexpected mutation");
    const saved = args.mutation.group;
    groups = saved.id ? groups.map(group => group.id === saved.id ? { ...saved } : group) : [...groups, { ...saved, id: "created" }];
    revision += "-saved";
    return { FavoriteMutation: { revision, changed: true, undo_token: "group-undo" } };
  });
});
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });
async function settle() { for (let turn = 0; turn < 20; turn += 1) await Promise.resolve(); }
function button(text: string, parent: ParentNode = document): HTMLButtonElement {
  const result = [...parent.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === text);
  expect(result, `button ${text}`).toBeDefined(); return result!;
}
function groupDialog(): HTMLDialogElement { return document.querySelector<HTMLDialogElement>(".favorite-groups")!; }
function nameInput(): HTMLInputElement { return document.querySelector<HTMLInputElement>("#favorite-group-name")!; }
function enterName(name: string) { nameInput().value = name; nameInput().dispatchEvent(new Event("input", { bubbles: true })); }
async function openGroups() {
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => FavoritesManagerOverlay({ initialId: record.id, onClose: () => {} }), host);
  await settle(); button("Manage groups").click(); await settle();
}
async function submit() { groupDialog().querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle(); }

it("retains the dirty group ID, name and conflict instead of overwriting an external rename", async () => {
  await openGroups(); button("Work", groupDialog()).click(); enterName("My pending group");
  const observedRevision = revision;
  groups = [{ id: "work", name: "External group rename" }, groups[1]!]; revision = "external-group-revision";
  mocks.invalidate!(); await settle();
  expect(nameInput().value).toBe("My pending group");
  expect(button("External group rename", groupDialog()).getAttribute("aria-pressed")).toBe("true");
  await submit();
  expect(mocks.execute).toHaveBeenCalledWith("hotlist.group_save", { expected_revision: observedRevision, mutation: { kind: "save_group", group: { id: "work", name: "My pending group" } } });
  expect(groups[0]).toEqual({ id: "work", name: "External group rename" });
  expect(nameInput().value).toBe("My pending group");
  expect(document.querySelector("#favorite-group-error")?.textContent).toBe(conflict.message);
  expect(document.querySelector(".favorites-picker__feedback")).toBeNull();
  revision += "-later"; mocks.invalidate!(); await settle();
  expect(document.querySelector("#favorite-group-error")?.textContent).toBe(conflict.message);
  expect(nameInput().value).toBe("My pending group");
  await submit();
  expect(mocks.execute.mock.calls.at(-1)?.[1].expected_revision).toBe(observedRevision);
  button("Personal", groupDialog()).click();
  expect(groupDialog().querySelector('[role="alertdialog"]')).not.toBeNull();
  button("Keep editing", groupDialog()).click();
  expect(nameInput().value).toBe("My pending group");
  button("Close", groupDialog()).click();
  expect(groupDialog().open).toBe(true);
  expect(groupDialog().querySelector('[role="alertdialog"]')).not.toBeNull();
  button("Discard changes", groupDialog()).click(); await settle();
  expect(document.querySelector(".favorite-groups")).toBeNull();
});

it("starts the next group draft at the successfully saved revision", async () => {
  await openGroups(); button("Work", groupDialog()).click(); enterName("Renamed work"); await submit();
  expect(groups[0]).toEqual({ id: "work", name: "Renamed work" });
  expect(button("Save group", groupDialog()).disabled).toBe(true);
  const savedRevision = revision;
  enterName("A new group"); await submit();
  expect(mocks.execute.mock.calls.at(-1)?.[1].expected_revision).toBe(savedRevision);
  expect(groups.at(-1)).toEqual({ id: "created", name: "A new group" });
});
