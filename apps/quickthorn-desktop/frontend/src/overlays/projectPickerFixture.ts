import { vi } from "vitest";
import type { Command, FolderOpenContext, FolderSearchRow, FolderSearchWindow, ProjectPlacesState, Query, QueryResult } from "../generated/api";

export const projectContext: FolderOpenContext = {
  source: { pane: "right", tab: 27, route_generation: 4 },
  other: { pane: "left", tab: 3, route_generation: 12 },
};
export const local = (...names: string[]) => ({ kind: "local" as const, segments: names.map(value => ({ kind: "text" as const, value })) });
export const projectPlace: FolderSearchRow = {
  id: "opaque-project-docs", name: "Project docs", path: "/work/quickthorn/docs", target: local("work", "quickthorn", "docs"),
  project: { project_root: "/work/quickthorn", relative_target: "docs" }, group: "Reference",
  availability: { kind: "ready" }, existing_tabs: [], recent: false,
};
export const savedPlace: FolderSearchRow = {
  id: "saved", favorite_id: "saved", name: "Personal", path: "/personal", target: local("personal"),
  availability: { kind: "ready" }, existing_tabs: [], recent: false,
};
export function activeProject(): ProjectPlacesState {
  return { status: "active", root: "/work/quickthorn", file: "/work/quickthorn/.quickthorn/places.toml", revision: "project-1", diagnostics: [] };
}
export async function settleProject() { for (let i = 0; i < 60; i++) await Promise.resolve(); }
export function projectKey(target: HTMLElement, key: string, init: KeyboardEventInit = {}) {
  target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init }));
}
export function projectButton(label: string) {
  return [...document.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.trim() === label);
}

/** IPC is the only mocked boundary; components, gateway and controllers remain real. */
export function projectPickerFixture(boundary: { query: ReturnType<typeof vi.fn>; send: ReturnType<typeof vi.fn> }) {
  const fixture = {
    rows: [savedPlace, projectPlace], project: activeProject(), revision: "search-1",
    searchReply: null as ((page: FolderSearchWindow) => Promise<QueryResult>) | null,
    addReply: null as (() => Promise<QueryResult>) | null,
    showFileReply: () => ({ FolderOpen: { intent: "show-file", status: "opened", tab: 27 } }) as unknown,
    openPoll: null as (() => Promise<QueryResult>) | null,
    openReply: () => ({ FolderOpen: { intent: "open-1", status: "opened", tab: 27 } }) as unknown,
  };
  boundary.query.mockReset(); boundary.send.mockReset();
  boundary.query.mockImplementation(async (request: Query): Promise<QueryResult> => {
    if (typeof request === "string") {
      if (request === "FolderPickerBindings") return { FolderPickerBindings: { open: "Enter", new_tab: "Ctrl+Enter", other: "Alt+Enter", quick_key_modifier: "Alt", copy_here: "F5", move_here: "F6" } } as QueryResult;
      throw new Error(`Unexpected query: ${request}`);
    }
    if ("FolderContext" in request) return { FolderContext: projectContext };
    if ("Commands" in request) return { Commands: [] } as unknown as QueryResult;
    if ("Hotlist" in request) return { Hotlist: { entries: [], groups: [], revision: "store-1", offset: 0, total: 0, mutations_available: true } } as QueryResult;
    if ("FolderFavoriteDraft" in request) throw new Error("Fixture route cannot be saved");
    if ("PlaceAvailability" in request) return { PlaceAvailability: { add_both_panes: { state: "available" }, undo_open: { state: "unavailable", reasons: [] } } } as QueryResult;
    if ("FolderSuggestions" in request) return { FolderSuggestions: { records: [], total: 0, more: false, epoch: 1, status: { kind: "disabled_by_setting" } } } as unknown as QueryResult;
    if ("FolderOpen" in request && fixture.openPoll) return fixture.openPoll();
    if ("FolderSearch" in request) {
      const args = request.FolderSearch.query;
      const rows = args.source === "project" ? fixture.rows.filter(row => row.project) : fixture.rows;
      const page = { rows, pairs: [], pairs_total: 0, groups: [], project: fixture.project, revision: fixture.revision, store_revision: "store-1",
        text: args.text, source: args.source, mode: "browse", generation: args.generation, offset: args.offset ?? 0, more: false,
        total: rows.length, quick_keys: [], bindings: { open: "Enter", new_tab: "Ctrl+Enter", other: "Alt+Enter", quick_key_modifier: "Alt", copy_here: "F5", move_here: "F6" } } as FolderSearchWindow;
      return fixture.searchReply ? fixture.searchReply(page) : { FolderSearch: page };
    }
    throw new Error(`Unexpected query: ${JSON.stringify(request)}`);
  });
  boundary.send.mockImplementation(async (command: Command) => {
    if (typeof command !== "string" && "Execute" in command) {
      const { id } = command.Execute;
      if (id === "folders.open") return fixture.openReply();
      if (id === "folders.cancel") return null;
      if (id === "hotlist.project_show_file") return fixture.showFileReply();
      if (id === "hotlist.project_add_favorite") return fixture.addReply?.();
    }
    throw new Error(`Unexpected command: ${JSON.stringify(command)}`);
  });
  return fixture;
}
