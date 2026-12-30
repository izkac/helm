// favorites-only-picker 4.2 and 4.4: one bounded outline window, movement past it, and folding.
import { beforeEach, expect, it, vi } from "vitest";
import type { FolderOpenContext, FolderSearchArgs } from "../generated/api";
import { CoreError } from "../coreError";
import { fakeOutline, type FakeOutline } from "./outlineFixture";

const boundary = vi.hoisted(() => ({ query: vi.fn(), execute: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandGateway", () => ({ coreCommands: { capture: (work: () => unknown) => work() }, execute: boundary.execute }));
import { FolderPickerController, folderViews, pickerItems, type FolderPickerState } from "./folderPicker";

const context = { source: { pane: "left", tab: 1, route_generation: 1 }, other: { pane: "right", tab: 2, route_generation: 1 } } as unknown as FolderOpenContext;
let core: FakeOutline, asked: FolderSearchArgs[], state: FolderPickerState, controller: FolderPickerController;
const settle = async () => { for (let i = 0; i < 30; i++) await Promise.resolve(); };
/** `groups` groups of `each` favorites, after `loose` ungrouped ones. */
const collection = (loose: number, groups: number, each: number) => ({
  ungrouped: Array.from({ length: loose }, (_, n) => `loose-${n}`),
  groups: Array.from({ length: groups }, (_, g) => ({ id: `g${g}`, name: `Group ${g}`, entries: Array.from({ length: each }, (_, n) => `g${g}-${n}`) })),
});

beforeEach(() => {
  core = fakeOutline(collection(2, 40, 25));
  asked = [];
  boundary.query.mockReset().mockImplementation(async (request: { FolderSearch?: { query: FolderSearchArgs } }) => {
    asked.push(request.FolderSearch!.query);
    return { FolderSearch: core.search(request.FolderSearch!.query) };
  });
  boundary.execute.mockReset().mockImplementation(async (id: string, args: { folded: boolean; group_ids?: string[]; all?: boolean }) => {
    if (id === "hotlist.fold_groups") core.fold(args);
    return null;
  });
  controller = new FolderPickerController(context, next => { state = next; });
});

it("asks for an outline of at most 200 positions and highlights the position core names", async () => {
  await controller.search("", "favorites");
  expect(asked).toMatchObject([{ outline: true, offset: 0, len: 200, source: "favorites" }]);
  expect(state.selectedId).toBe("loose-0");
  expect(pickerItems(state.page)).toHaveLength(200);
  core.initial = 3;
  await controller.search("g0", "favorites");
  expect(state.selectedId).toBe("g0-3");
});

it("moves over open headings and stops on folded ones", async () => {
  core.fold({ folded: true, group_ids: ["g1"] });
  await controller.search("", "favorites");
  controller.move(2);
  expect(state.selectedId).toBe("g0-0");
  controller.move(-1);
  expect(state.selectedId).toBe("loose-1");
  controller.move(27);
  expect(state.selectedId).toBe("group:g1");
  expect(controller.selected()).toBeNull();
  controller.move(1);
  expect(state.selectedId).toBe("g2-0");
});

it("moves past the loaded window, adding up moves made while it loads", async () => {
  await controller.search("", "favorites");
  controller.move(199);
  controller.move(1);
  controller.move(1);
  expect(state.loading).toBe(true);
  await settle();
  expect(state.loading).toBe(false);
  // 2 loose, then 26 positions a group: 201 is entry 16 of group 7.
  expect(state.selectedId).toBe("g7-16");
  expect(Math.max(...asked.map(args => args.len ?? 0))).toBe(200);
});

it("jumps by group to the last group of 1,000 favorites in bounded replies", async () => {
  await controller.search("", "favorites");
  for (let press = 0; press < 45; press++) { controller.moveGroup(1); await settle(); }
  expect(state.selectedId).toBe("g39-0");
  expect(state.position).toBe(2 + 39 * 26 + 1);
  controller.moveGroup(-1); await settle();
  expect(state.selectedId).toBe("g38-0");
  expect(asked.every(args => (args.len ?? 0) <= 200)).toBe(true);
});

it("End and Home reach both ends of a list that is not loaded", async () => {
  await controller.search("", "favorites");
  controller.move(Infinity); await settle();
  expect(state.selectedId).toBe("g39-24");
  controller.move(-Infinity); await settle();
  expect(state.selectedId).toBe("loose-0");
});

it("scrolling loads another window and keeps the highlighted favorite, which still opens", async () => {
  await controller.search("", "favorites");
  controller.show(500, 520); await settle();
  expect(state.page!.offset).toBeLessThanOrEqual(500);
  expect(state.page!.offset + pickerItems(state.page).length).toBeGreaterThanOrEqual(520);
  expect(state.selectedId).toBe("loose-0");
  expect(controller.selected()?.id).toBe("loose-0");
  controller.move(1); await settle();
  expect(state.selectedId).toBe("loose-1");
});

it("ignores a reply that a newer search has overtaken", async () => {
  await controller.search("", "favorites");
  let release!: () => void;
  const held = new Promise<void>(resolve => { release = resolve; });
  boundary.query.mockImplementationOnce(async (request: { FolderSearch: { query: FolderSearchArgs } }) => {
    const late = core.search(request.FolderSearch.query); await held; return { FolderSearch: late };
  });
  controller.show(500, 520);
  await controller.search("g1", "favorites");
  release(); await settle();
  expect(state.page).toMatchObject({ text: "g1", offset: 0 });
});

it("reloads around the selected favorite when core refuses an outdated revision", async () => {
  await controller.search("", "favorites");
  controller.move(195);
  const selected = state.selectedId;
  core.data.ungrouped.unshift("added-0", "added-1");
  core.revision += 1;
  controller.move(10); await settle();
  // The list changed under the move: the same favorite stays highlighted.
  expect(state.selectedId).toBe(selected);
  expect(state.position).toBe(197);
  expect(state.error).toBeNull();
});

it("finds the selected favorite again when an outside change moved it out of the window", async () => {
  await controller.search("", "favorites");
  controller.moveGroup(-1); controller.move(900); await settle();
  const selected = state.selectedId;
  core.data.ungrouped.unshift(...Array.from({ length: 300 }, (_, n) => `added-${n}`));
  core.revision += 1;
  await controller.refresh();
  expect(state.selectedId).toBe(selected);
  expect(state.selectionMissing).toBe(false);
  expect(controller.selected()?.id).toBe(selected);
});

it("selects nothing when the selected favorite is gone", async () => {
  await controller.search("", "favorites");
  core.data.ungrouped.shift(); core.revision += 1;
  await controller.refresh();
  expect(state).toMatchObject({ selectedId: null, selectionMissing: true });
});

it("a window refused for another reason keeps the list and says why", async () => {
  await controller.search("", "favorites");
  boundary.query.mockRejectedValueOnce(new CoreError({ kind: "Vfs", reason: "Core stopped", target: null, action: null }));
  controller.show(500, 520); await settle();
  expect(state.error).toContain("Core stopped");
  expect(state.selectedId).toBe("loose-0");
});

it("folding the selected favorite's group highlights its heading; unfolding highlights its first entry", async () => {
  await controller.search("", "favorites");
  controller.move(6);
  await controller.fold(true);
  expect(boundary.execute).toHaveBeenLastCalledWith("hotlist.fold_groups", { folded: true, group_ids: ["g0"] });
  expect(state.selectedId).toBe("group:g0");
  await controller.fold(false);
  expect(state.selectedId).toBe("g0-0");
});

it("folding another group leaves the highlight alone, and folding all keeps it in sight", async () => {
  await controller.search("", "favorites");
  controller.move(40);
  const selected = state.selectedId;
  await controller.fold(true, "g0");
  expect(state.selectedId).toBe(selected);
  await controller.foldAll(true);
  expect(boundary.execute).toHaveBeenLastCalledWith("hotlist.fold_groups", { folded: true, all: true });
  expect(state.selectedId).toBe("group:g1");
  expect(state.page!.outline!.total).toBe(42);
});

it("does not fold while text is typed or an ungrouped favorite is selected", async () => {
  await controller.search("", "favorites");
  await controller.fold(true);
  await controller.search("g1", "favorites");
  await controller.fold(true);
  expect(boundary.execute).not.toHaveBeenCalled();
});

it("a refused fold says why and changes nothing", async () => {
  await controller.search("", "favorites");
  controller.move(6);
  boundary.execute.mockRejectedValueOnce(new Error("This group no longer exists"));
  await controller.fold(true);
  expect(state.error).toContain("no longer exists");
  expect(state.selectedId).toBe("g0-3");
});

/** Holds the next list reply until released. */
function holdReply() {
  let release!: () => void;
  const held = new Promise<void>(resolve => { release = resolve; });
  boundary.query.mockImplementationOnce(async (request: { FolderSearch: { query: FolderSearchArgs } }) => {
    asked.push(request.FolderSearch.query);
    const late = core.search(request.FolderSearch.query); await held; return { FolderSearch: late };
  });
  return release;
}
/** Holds the next fold until released. */
function holdFold() {
  let release!: () => void;
  const held = new Promise<void>(resolve => { release = resolve; });
  boundary.execute.mockImplementationOnce(async (_id: string, args: { folded: boolean; group_ids?: string[] }) => { await held; core.fold(args); return null; });
  return release;
}

it("a fold that finishes after the view changed leaves the new view alone", async () => {
  await controller.search("", "favorites");
  controller.move(6);
  const release = holdFold(), fold = controller.fold(true);
  await controller.search("", "recent");
  release(); await fold; await settle();
  expect(state).toMatchObject({ source: "recent", selectedId: "loose-0", selectionMissing: false, loading: false });
});

it("a fold that finishes after returning to Favorites is shown there", async () => {
  await controller.search("", "favorites");
  controller.move(6);
  const release = holdFold(), fold = controller.fold(true);
  await controller.search("", "recent");
  await controller.search("", "favorites");
  release(); await fold; await settle();
  expect(state.page!.outline!.sections.find(section => section.id === "g0")?.folded).toBe(true);
});

it("a late fold does not reload the list under a folder that is being opened", async () => {
  await controller.search("", "favorites");
  controller.move(6);
  const release = holdFold(), fold = controller.fold(true);
  await controller.search("", "recent");
  await controller.search("", "favorites");
  boundary.execute.mockImplementation(() => new Promise(() => {}));
  void controller.activateGroup("g1", false);
  expect(state.opening).toBe(true);
  const before = asked.length;
  release(); await fold; await settle();
  expect(asked).toHaveLength(before);
  expect(state.loading).toBe(false);
});

it("folds only in the Favorites view", async () => {
  await controller.search("", "recent");
  controller.move(6);
  await controller.fold(true, "g0");
  expect(boundary.execute).not.toHaveBeenCalled();
});

it("a scroll that ends inside the part just loaded asks for nothing more", async () => {
  await controller.search("", "favorites");
  const release = holdReply();
  controller.show(500, 520);
  controller.show(505, 525);
  release(); await settle();
  expect(asked).toHaveLength(2);
});

it("folding never says the selected folder is gone", async () => {
  const seen: boolean[] = [];
  controller = new FolderPickerController(context, next => { state = next; seen.push(next.selectionMissing); });
  await controller.search("", "favorites");
  controller.move(6);
  await controller.fold(true);
  await controller.fold(false);
  expect(state.selectedId).toBe("g0-0");
  expect(seen).not.toContain(true);
});

it("a favorite that disappeared does not hand the highlight to its group on a later fold", async () => {
  await controller.search("", "favorites");
  controller.move(4);
  expect(state.selectedId).toBe("g0-1");
  core.data.groups[0]!.entries.splice(1, 1); core.revision += 1;
  await controller.refresh();
  expect(state.selectionMissing).toBe(true);
  await controller.fold(true, "g0");
  expect(state).toMatchObject({ selectedId: null, selectionMissing: true });
});

it("Home before End has loaded wins: the late window does not push out the highlighted row", async () => {
  await controller.search("", "favorites");
  const release = holdReply();
  controller.move(Infinity);
  controller.move(-Infinity);
  release(); await settle();
  expect(state).toMatchObject({ selectedId: "loose-0", loading: false });
  expect(state.page!.offset).toBe(0);
});

it("moving the highlight while a scrolled-to part loads keeps the highlighted row loaded", async () => {
  await controller.search("", "favorites");
  const release = holdReply();
  controller.show(500, 520);
  controller.move(1);
  release(); await settle();
  expect(state.selectedId).toBe("loose-1");
  expect(state.page!.offset).toBe(0);
});

it("offers Favorites, Recent and Open tabs, then Project and Suggested when they have something", () => {
  expect(folderViews(false, false).map(view => view.id)).toEqual(["favorites", "recent", "open_tabs"]);
  expect(folderViews(true, true).map(view => view.id)).toEqual(["favorites", "recent", "open_tabs", "project", "suggested"]);
});
