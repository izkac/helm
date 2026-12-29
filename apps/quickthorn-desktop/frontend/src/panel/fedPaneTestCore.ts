/**
 * Test support for the fed pane's Close results path (workspace-find-redesign
 * 4.4/4.5): a small fake core with two panes of file tabs, any of which can
 * show fed find results over its own live folder listing, answering exactly
 * what the production pane path sends — `find.close_results { tab }` through
 * the real `CoreCommandGateway` (tests build it over `send`; this module
 * stays out of the production gateway audit), `Query::PaneChrome` / `Query::ListWindow`
 * for the real orchestrator, and `Query::Workspace`-shaped snapshots.
 *
 * It models the core contract the group-2 core tests pin (close resolves the
 * explicit tab, never the active one; a missing tab is `UnknownTab`; nothing
 * activates), and `exportFiles` answers file-tool targets the way core's
 * `export_files` does: a source must be the listing the tab shows NOW (fed:
 * the find session's rows, full hit paths; closed: the folder's own rows).
 *
 * Not imported by any production module.
 */
import { CoreError } from "../coreError";
import type {
  Command,
  FileSource,
  PaneChromeSnapshot,
  PaneSide,
  Query,
  QueryResult,
  Row,
  WindowResult,
  WorkspaceSnapshot,
} from "../generated/api";

export interface FakeTab {
  tab: number;
  side: PaneSide;
  /** The tab's real folder. */
  path: string;
  /** Its folder's entry names. */
  entries: string[];
  /** Folder cursor (index into `entries`). */
  cursor: number;
  /** Shows fed find results over the folder. */
  fed: boolean;
  /** The folder's committed quick filter (core keeps reporting it while fed). */
  filter?: string | null;
  /** The folder's sort direction (core keeps reporting it while fed). */
  sortDirection?: "Asc" | "Desc";
}

/** The find session's `source_id` — every fed window shares it. */
export const FIND_SOURCE = 900;
/** A folder listing's `source_id` is derived from its tab so each is distinct. */
export const folderSource = (tab: number) => 100 + tab;

function row(name: string): Row {
  return {
    name,
    size: 1,
    mtime: null,
    is_dir: false,
    is_symlink: false,
    is_hidden: false,
    selected: false,
  } as unknown as Row;
}

export function fedPaneCore(options: { hits: string[]; tabs: FakeTab[]; activeSide: PaneSide }) {
  const tabs = new Map(options.tabs.map((tab) => [tab.tab, { ...tab }]));
  const active: Record<PaneSide, number> = {
    left: options.tabs.find((tab) => tab.side === "left")!.tab,
    right: options.tabs.find((tab) => tab.side === "right")!.tab,
  };
  let activeSide = options.activeSide;
  const commands: Command[] = [];
  /** A pending `release()` holds every command until called. */
  let hold: Promise<void> | null = null;
  /** Throw this for the next `find.close_results`, instead of closing. */
  let refusal: CoreError | null = null;

  const live = (tab: number) => {
    const found = tabs.get(tab);
    if (found == null) {
      throw new CoreError({ kind: "UnknownTab", reason: `No open tab has id ${tab}`, target: String(tab), action: null });
    }
    return found;
  };

  const workspace = (): WorkspaceSnapshot => {
    const pane = (side: PaneSide) => ({
      side,
      active_tab: active[side],
      tabs: [...tabs.values()].filter((tab) => tab.side === side).map((tab) => ({
        tab: tab.tab,
        path: tab.path,
        total: tab.fed ? options.hits.length : tab.entries.length,
        listing_kind: tab.fed ? "find_results" : "directory",
        sort_key: "Name",
        sort_direction: "Asc",
        route: { kind: "file", path: tab.path },
      })),
    });
    return { active_side: activeSide, left: pane("left"), right: pane("right") } as unknown as WorkspaceSnapshot;
  };

  const chrome = (tab: number): PaneChromeSnapshot => {
    const found = live(tab);
    return {
      breadcrumbs: [],
      path: found.path,
      provider_kind: "Local",
      provider_label: "Local",
      sort_key: "Name",
      sort_direction: found.sortDirection ?? "Asc",
      filter: found.filter ?? null,
      listing_kind: found.fed ? "find_results" : "directory",
      find_results: found.fed ? { pattern: "*.log", root: "/search", total: options.hits.length } : null,
    } as PaneChromeSnapshot;
  };

  const window = (tab: number, offset: number, len: number): WindowResult => {
    const found = live(tab);
    const names = found.fed ? options.hits : found.entries;
    return {
      complete: true,
      cursor_index: found.fed ? 0 : found.cursor,
      enumeration_phase: "Complete",
      generation: 1,
      listing_error: null,
      rows: names.slice(offset, offset + len).map(row),
      source_id: found.fed ? FIND_SOURCE : folderSource(tab),
      total: names.length,
    } as WindowResult;
  };

  const send = async (command: Command): Promise<QueryResult | null> => {
    commands.push(command);
    if (hold != null) await hold;
    if (typeof command === "object" && "Execute" in command) {
      const { id, args } = command.Execute;
      if (id === "tab.activate") {
        const tab = live((args as { tab: number }).tab);
        active[tab.side] = tab.tab;
        activeSide = tab.side;
        return null;
      }
      if (id === "find.close_results") {
        if (refusal != null) {
          const error = refusal;
          refusal = null;
          throw error;
        }
        const explicit = (args as { tab?: number } | undefined)?.tab;
        const tab = live(explicit ?? active[activeSide]);
        tab.fed = false;
        return null;
      }
    }
    return null;
  };

  const query = async (value: Query): Promise<QueryResult> => {
    if (typeof value === "object" && "PaneChrome" in value) return { PaneChrome: chrome(value.PaneChrome.tab) };
    if (typeof value === "object" && "ListWindow" in value) {
      const { tab, offset, len } = value.ListWindow;
      return { Window: window(tab, offset, len) };
    }
    throw new Error(`unexpected query ${JSON.stringify(value)}`);
  };

  return {
    send,
    query,
    workspace: async () => workspace(),
    commands,
    tab: (id: number) => tabs.get(id),
    activeSide: () => activeSide,
    activeTab: (side: PaneSide) => active[side],
    /** Show another existing tab in `side` (no command — what the shell sees after one). */
    showTab(side: PaneSide, tab: number) {
      active[side] = tab;
    },
    /** Close a tab behind the pane's back; the pane shows `next`. */
    closeTab(tab: number, next: number) {
      const side = tabs.get(tab)!.side;
      tabs.delete(tab);
      active[side] = next;
    },
    /** Hold every command until the returned release is called. */
    holdCommands(): () => void {
      let release!: () => void;
      hold = new Promise<void>((resolve) => {
        release = resolve;
      });
      return () => {
        hold = null;
        release();
      };
    },
    refuseNextClose(error: CoreError) {
      refusal = error;
    },
    /**
     * Core's file-tool export for a captured source: the full paths of the
     * listing the tab shows now, or a stale-source refusal.
     */
    exportFiles(source: FileSource): string[] {
      const found = live(source.tab);
      if (found.fed) {
        if (source.source_id !== FIND_SOURCE) throw new Error("stale source: the tab shows find results");
        return [options.hits[0]!];
      }
      if (source.source_id !== folderSource(found.tab)) throw new Error("stale source: the tab shows its folder");
      return [`${found.path}/${found.entries[found.cursor]!}`];
    },
  };
}
