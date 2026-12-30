/** @vitest-environment jsdom */
// favorites-only-picker 4.1, 4.3 and 4.4: views, one-line rows, group headings and folding.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import type { FolderSearchArgs, FolderSearchPairRow, FolderSearchRow, FolderSearchWindow } from "../generated/api";
import { fakeOutline, outlineRow, type FakeOutline } from "./outlineFixture";

const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn(), invalidated: () => {} }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("../events", () => ({
  onFavoritesInvalidated: async (listener: () => void) => { boundary.invalidated = listener; return () => {}; },
  onProjectPlacesChanged: async () => () => {},
}));
const { HotlistOverlay } = await import("./HotlistOverlay");
const { setup, settle, press, context } = await import("./dynamicPickerFixture");

let core: FakeOutline, asked: FolderSearchArgs[], project: string | undefined, bindings: { chord: string; args: unknown }[];
/** Replaces the made-up outline's plain rows, by id. */
let details: Record<string, Partial<FolderSearchRow>>;
let reply: ((page: FolderSearchWindow, args: FolderSearchArgs) => FolderSearchWindow) | undefined;
let dispose: (() => void) | undefined, cancelled: ReturnType<typeof vi.fn<() => void>>;
const folds = () => boundary.send.mock.calls.map(([c]) => c.Execute).filter(c => c?.id === "hotlist.fold_groups").map(c => c.args);

beforeEach(() => {
  setup(boundary);
  core = fakeOutline({ ungrouped: ["alpha", "beta"], groups: [{ id: "media", name: "Media", entries: ["films", "music"] }, { id: "work", name: "Work", entries: ["client", "docs"] }] });
  asked = []; project = undefined; details = {}; reply = undefined; bindings = [{ chord: "Ctrl+D", args: null }]; cancelled = vi.fn<() => void>();
  const query = boundary.query.getMockImplementation()!, send = boundary.send.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => {
    if (q.Commands) return { Commands: [{ id: "hotlist.go", title: "Favorites", binding_details: bindings }] };
    if (q.Hotlist) return { Hotlist: { entries: [], groups: [], revision: "store", offset: 0, total: 6, mutations_available: true } };
    if (!q.FolderSearch) return query(q);
    const args: FolderSearchArgs = q.FolderSearch.query; asked.push(args);
    let page = core.search(args);
    page.rows = page.rows.map(row => ({ ...row, ...details[row.id] }));
    page.bindings = (await query("FolderPickerBindings")).FolderPickerBindings;
    if (project) page.project = { status: project, root: "/work/box", file: null, revision: "1", diagnostics: [] } as unknown as FolderSearchWindow["project"];
    if (reply) page = reply(page, args);
    return { FolderSearch: page };
  });
  boundary.send.mockImplementation(async (c: any) => {
    if (c.Execute?.id === "hotlist.fold_groups") { core.fold(c.Execute.args); return null; }
    if (c.Execute?.id === "hotlist.open_group") return { GroupOpen: { group_id: c.Execute.args.group_id, pane: "right", eligible: 2, entries: [], not_attempted: 0, skipped_pair_ids: [], skipped_pairs: 0, undo_available: true } };
    return send(c);
  });
});
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.unstubAllGlobals(); });

async function mount(keymapRevision: () => number = () => 0) {
  const host = document.body.appendChild(document.createElement("div"));
  dispose = render(() => createComponent(HotlistOverlay, { capture: Promise.resolve(context), get keymapRevision() { return keymapRevision(); }, onConfirm: vi.fn(), onCancel: cancelled }), host);
  await settle();
  return document.querySelector<HTMLInputElement>('[data-testid="favorites-search"]')!;
}
const lines = () => [...document.querySelectorAll<HTMLElement>(".favorites-picker__line")];
const names = () => lines().map(line => line.querySelector(".favorites-picker__line-name")?.textContent ?? line.textContent);
const line = (name: string) => lines().find(line => line.querySelector(".favorites-picker__line-name")?.textContent === name)!;
const selected = () => document.querySelector('[role="option"][aria-selected="true"] .favorites-picker__line-name')?.textContent;
const cues = (name: string) => [...line(name).querySelectorAll(".favorites-picker__cues > span")].map(cue => cue.textContent);
const views = () => [...document.querySelectorAll<HTMLButtonElement>("[data-view]")].map(view => view.dataset.view);
const view = () => document.querySelector<HTMLElement>('[data-view][aria-pressed="true"]')?.dataset.view;
const labelled = (label: string) => [...document.querySelectorAll<HTMLButtonElement>("button")].find(b => (b.getAttribute("aria-label") ?? b.textContent?.trim()) === label);
async function key(target: Element, name: string, init: KeyboardEventInit = {}) { const event = press(target, name, init); await settle(); return event; }
async function type(input: HTMLInputElement, value: string) { input.value = value; input.dispatchEvent(new Event("input", { bubbles: true })); await settle(); }

describe("4.1 views", () => {
it("opens on Favorites and lists ungrouped favorites, then each group under its heading", async () => {
  await mount();
  expect(asked[0]).toMatchObject({ source: "favorites", text: "", outline: true, len: 200 });
  expect(view()).toBe("favorites");
  expect(names()).toEqual(["alpha", "beta", "Media", "films", "music", "Work", "client", "docs"]);
  expect(selected()).toBe("alpha");
  expect(line("Media").querySelector(".favorites-picker__count")?.textContent).toBe("2");
  expect(document.querySelector('[data-view="favorites"]')?.textContent).toContain("6");
  expect(views()).toEqual(["favorites", "recent", "open_tabs"]);
});

it.each([[undefined, ["recent", "open_tabs", "favorites"]], ["active", ["recent", "open_tabs", "project", "favorites"]]] as const)(
  "pressing the picker's own shortcut again walks the views, project status %s", async (status, order) => {
    project = status; const input = await mount();
    for (const next of order) {
      const event = await key(input, "d", { ctrlKey: true });
      expect(event.defaultPrevented).toBe(true); expect(view()).toBe(next); expect(document.activeElement).toBe(input);
    }
    expect(cancelled).not.toHaveBeenCalled();
  });

it("the view key keeps the typed text, ignores auto-repeat, and Escape still clears before it closes", async () => {
  const input = await mount(); await type(input, "a");
  await key(input, "d", { ctrlKey: true, repeat: true }); expect(view()).toBe("favorites");
  await key(input, "d", { ctrlKey: true });
  expect(view()).toBe("recent"); expect(input.value).toBe("a"); expect(asked.at(-1)).toMatchObject({ source: "recent", text: "a" });
  await key(input, "Escape"); expect(input.value).toBe(""); expect(view()).toBe("recent"); expect(cancelled).not.toHaveBeenCalled();
  await key(input, "Escape"); expect(cancelled).toHaveBeenCalledOnce();
});

it("follows the live shortcut: a rebind moves the view key, and a chord that opens one favorite is not it", async () => {
  bindings = [{ chord: "Ctrl+D", args: { id: "alpha" } }, { chord: "Ctrl+G", args: null }];
  const [revision, setRevision] = createSignal(0), input = await mount(revision);
  await key(input, "d", { ctrlKey: true }); expect(view()).toBe("favorites");
  await key(input, "g", { ctrlKey: true }); expect(view()).toBe("recent");
  expect(document.querySelector(".favorites-picker__hints")?.textContent).toContain("Ctrl+G · Open tabs");
  bindings = [{ chord: "Ctrl+J", args: null }]; setRevision(1); await settle();
  await key(input, "g", { ctrlKey: true }); expect(view()).toBe("recent");
  await key(input, "j", { ctrlKey: true }); expect(view()).toBe("open_tabs");
});

it("offers Project only for an active or invalid project, and marks the invalid one in words", async () => {
  project = "pending"; await mount(); expect(views()).not.toContain("project"); dispose!(); document.body.replaceChildren();
  project = "invalid"; await mount();
  expect(document.querySelector('[data-view="project"]')?.textContent).toContain("Invalid");
  expect(document.querySelector('[data-testid="project-warning"]')).toBeNull();
  document.querySelector<HTMLButtonElement>('[data-view="project"]')!.click(); await settle();
  expect(document.querySelector('[data-testid="project-warning"]')).not.toBeNull();
});
});

describe("4.3 rows", () => {
it("keeps each row to one line: same-named folders by path, cues only when they say something", async () => {
  details = {
    alpha: { name: "src", path: "/home/me/client-a/src", quick_key: 2 }, beta: { name: "src", path: "/home/me/client-b/src", recent: true },
    films: { alias: "f", health: { last_failure: "2026-12-29", last_outcome: "failure", last_failure_cause: "not_found" } as unknown as FolderSearchRow["health"] },
    music: { existing_tabs: [{ pane: "right", tab: 9, route_generation: 1 }], switch_tab: { pane: "right", tab: 9, route_generation: 1 } },
  };
  await mount();
  const paths = lines().filter(line => line.textContent?.includes("src")).map(line => line.querySelector(".favorites-picker__line-path")?.textContent);
  expect(paths).toEqual(["/home/me/client-a/src", "/home/me/client-b/src"]);
  // The start is what is cut, so the parents that differ stay visible.
  expect(line("src").querySelector(".favorites-picker__line-path > bdi")?.getAttribute("dir")).toBe("ltr");
  expect(cues("src")).toEqual(["Alt+2"]); expect(cues("music")).toEqual([]);
  expect(cues("films")).toEqual(["Not found", "@f"]);
  expect(line("films").getAttribute("aria-label")).toMatch(/films.*Alias f/);
  expect(document.body.textContent).not.toMatch(/Favorite\s*Recent/);
});

it("says where the open tab, the full path and the group are: tab and path in the detail line, group while typing", async () => {
  details = { client: { group: "Work", existing_tabs: [{ pane: "right", tab: 9, route_generation: 1 }] } };
  const input = await mount(); line("client").dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })); await settle();
  const detail = document.querySelector('[data-testid="favorites-detail"]')!;
  expect(detail.textContent).toContain("/fixture/client"); expect(detail.textContent).toContain("Open in a right-pane tab");
  expect(cues("client")).toEqual([]);
  await key(input, "Escape"); await type(input, "client"); expect(cues("client")).toEqual(["Work"]);
});

it("shows a pair as one line in its saved place, with both full sides in the detail line", async () => {
  const side = (side: "left" | "right", path: string) => ({ side, path, target: { kind: "local", segments: [] }, availability: { kind: "ready" } });
  const pair = { id: "pair", name: "Sync", alias: "s", left: side("left", "/me/out"), right: side("right", "/srv/in") } as unknown as FolderSearchPairRow;
  reply = page => ({ ...page, pairs: [pair], outline: { ...page.outline!, items: page.outline!.items.map((item, index) => index === 1 ? { kind: "pair", pair: 0 } : item) } });
  const input = await mount();
  expect(names().slice(0, 3)).toEqual(["alpha", "Sync", "Media"]);
  expect(line("Sync").querySelector(".favorites-picker__line-pair")?.textContent).toBe("/me/out↔/srv/in");
  expect(cues("Sync")).toEqual(["@s"]);
  await key(input, "ArrowDown"); expect(selected()).toBe("Sync");
  expect(document.querySelector('[data-testid="favorites-detail"]')?.textContent).toMatch(/Left pane: \/me\/out.*Right pane: \/srv\/in/);
});

it("puts other matches under Not in favorites with their origin, and can save them", async () => {
  reply = (page, args) => !args.text ? page : { ...page,
    rows: [outlineRow("recent:t", { favorite_id: null, name: "test", recent: true }), outlineRow("place", { favorite_id: null, name: "test-data", project: { project_root: "/work/box", relative_target: "test" } })],
    outline: { total: 3, initial: 1, sections: [{ kind: "elsewhere", offset: 0, count: 2, eligible: 0, folded: false }], items: [{ kind: "heading", section: 0 }, { kind: "folder", row: 0 }, { kind: "folder", row: 1 }] } } as unknown as FolderSearchWindow;
  const input = await mount(); await type(input, "test");
  expect(names()).toEqual(["Not in favorites", "test", "test-data"]); expect(selected()).toBe("test");
  expect(document.querySelector(".favorites-picker__empty")?.textContent).toBe("No favorite matches.");
  expect(cues("test")).toEqual(["Recent"]); expect(cues("test-data")).toEqual(["Project"]);
  labelled("More folder actions")!.click(); await settle();
  expect(labelled("Add to favorites")).toBeDefined();
});
});

describe("5.2 states", () => {
  const status = () => document.querySelector(".favorites-picker__empty")?.textContent;

  it("an empty store says how to start, and each empty view says what is missing", async () => {
    core.data = { ungrouped: [], groups: [] }; const input = await mount();
    expect(status()).toContain("No favorites yet"); expect(labelled("Fold all")).toBeUndefined();
    await key(input, "d", { ctrlKey: true }); expect(status()).toBe("No recent folders yet.");
    await key(input, "d", { ctrlKey: true }); expect(status()).toBe("No folder tabs are open.");
    await type(input, "zzz"); expect(status()).toContain("No matching folders");
  });

  it("an unreadable store shows its cause and nothing that reads as an empty list", async () => {
    core.data = { ungrouped: [], groups: [] }; reply = page => ({ ...page, diagnostic: "Favorites could not be read: hotlist.toml line 4" });
    await mount();
    expect(document.querySelector('[role="alert"]')?.textContent).toContain("line 4"); expect(status()).toBeUndefined();
  });

  it("folding that could not be saved still works and says why it will not be remembered", async () => {
    reply = page => ({ ...page, outline: { ...page.outline!, fold_diagnostic: "Folded groups could not be saved: the disk is full" } });
    const input = await mount(); await key(input, "ArrowDown"); await key(input, "ArrowDown"); await key(input, "ArrowLeft");
    expect(selected()).toBe("Media");
    expect(document.querySelector('[data-testid="fold-diagnostic"]')?.textContent).toContain("the disk is full");
  });

  it("a refused fold shows its cause and leaves the list alone", async () => {
    const send = boundary.send.getMockImplementation()!;
    boundary.send.mockImplementation(async (c: any) => { if (c.Execute?.id === "hotlist.fold_groups") throw new Error("Unknown group"); return send(c); });
    await mount(); line("Media").click(); await settle();
    expect(document.querySelector('[data-testid="favorites-error"]')?.textContent).toContain("Unknown group"); expect(names()).toContain("films");
  });

  it("every fixed row has the same class, so the unloaded gaps match it", async () => {
    core.fold({ folded: true, group_ids: ["work"] }); await mount();
    const rows = [...document.querySelectorAll("#favorites-results > li:not(.favorites-picker__gap)")];
    expect(rows).toHaveLength(6); expect(rows.every(row => row.classList.contains("favorites-picker__line"))).toBe(true);
  });
});

describe("4.4 groups", () => {
it("Left folds the selected favorite's group and Right unfolds it, highlighting its first entry", async () => {
  const input = await mount(); for (let i = 0; i < 3; i++) await key(input, "ArrowDown");
  expect(selected()).toBe("music");
  expect((await key(input, "ArrowLeft")).defaultPrevented).toBe(true);
  expect(folds()).toEqual([{ folded: true, group_ids: ["media"] }]);
  expect(names()).toEqual(["alpha", "beta", "Media", "Work", "client", "docs"]); expect(selected()).toBe("Media");
  expect(line("Media").getAttribute("aria-label")).toBe("Media, group, 2 favorites, folded");
  await key(input, "ArrowRight");
  expect(names()).toContain("films"); expect(selected()).toBe("films");
});

it("Left and Right move the caret while text is typed, and do nothing to an ungrouped favorite", async () => {
  const input = await mount(); expect((await key(input, "ArrowLeft")).defaultPrevented).toBe(false);
  await type(input, "films");
  for (const name of ["ArrowLeft", "ArrowRight"]) expect((await key(input, name)).defaultPrevented).toBe(false);
  expect(folds()).toEqual([]);
});

it("Enter unfolds a folded heading, Ctrl+Enter opens its group as tabs, and Up and Down skip open headings", async () => {
  core.fold({ folded: true, group_ids: ["media"] });
  const input = await mount(); await key(input, "ArrowDown"); await key(input, "ArrowDown"); expect(selected()).toBe("Media");
  await key(input, "ArrowDown"); expect(selected()).toBe("client");
  await key(input, "ArrowUp"); expect(selected()).toBe("Media");
  await key(input, "Enter"); expect(selected()).toBe("films");
  await key(input, "ArrowLeft"); expect(selected()).toBe("Media");
  await key(input, "Enter", { ctrlKey: true });
  expect(boundary.send.mock.calls.map(([c]) => c.Execute).find(c => c.id === "hotlist.open_group")?.args).toEqual({ group_id: "media", context, accept_truncation: false });
});

it("Ctrl+Down and Ctrl+Up walk the groups", async () => {
  const input = await mount();
  await key(input, "ArrowDown", { ctrlKey: true }); expect(selected()).toBe("films");
  await key(input, "ArrowDown", { ctrlKey: true }); expect(selected()).toBe("client");
  await key(input, "ArrowDown", { ctrlKey: true }); expect(selected()).toBe("client");
  await key(input, "ArrowUp", { ctrlKey: true }); expect(selected()).toBe("films");
});

it("clicking a heading folds it, and one button folds or unfolds every group", async () => {
  await mount(); line("Work").click(); await settle();
  expect(names()).toEqual(["alpha", "beta", "Media", "films", "music", "Work"]);
  labelled("Unfold all")!.click(); await settle(); expect(names()).toContain("docs");
  labelled("Fold all")!.click(); await settle(); expect(names()).toEqual(["alpha", "beta", "Media", "Work"]);
  expect(folds().slice(-2)).toEqual([{ folded: false, all: true }, { folded: true, all: true }]);
});

it("offers no Fold all for a single group", async () => {
  core.data.groups.pop(); await mount(); expect(labelled("Fold all")).toBeUndefined();
});

it("reaches the last group of 1,000 favorites while never holding more than 200 positions", async () => {
  core = fakeOutline({ ungrouped: [], groups: Array.from({ length: 40 }, (_, g) => ({ id: `g${g}`, name: `Group ${g}`, entries: Array.from({ length: 25 }, (_, n) => `g${g}-${n}`) })) });
  const input = await mount();
  // Eight groups down is past the first window; End is the last favorite of all.
  for (let i = 0; i < 8; i++) await key(input, "ArrowDown", { ctrlKey: true });
  expect(selected()).toBe("g8-0");
  await key(input, "End"); expect(selected()).toBe("g39-24");
  await key(input, "ArrowDown", { ctrlKey: true }); expect(selected()).toBe("g39-24");
  expect(asked.every(args => args.len! <= 200)).toBe(true);
  expect(lines().length).toBeLessThanOrEqual(201); // and the heading of the group that starts above
  // Loaded lines and the two gaps add up to the whole list, so the scrollbar is honest.
  const gaps = [...document.querySelectorAll<HTMLElement>(".favorites-picker__gap")].map(gap => Number(gap.style.getPropertyValue("--positions")));
  expect(gaps[0]! + lines().length + gaps[1]!).toBe(1040);
  expect(document.querySelector(".favorites-picker__paging")).toBeNull();
});

it("an outside insertion keeps the highlighted favorite", async () => {
  const input = await mount(); await key(input, "ArrowDown"); expect(selected()).toBe("beta");
  core.data.ungrouped.unshift("new"); core.revision += 1; boundary.invalidated(); await settle();
  expect(names()[0]).toBe("new"); expect(selected()).toBe("beta");
});
});
