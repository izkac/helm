/**
 * Test support for the Find dialog's jsdom and controller tests: one fake
 * core find session that answers every find query the frontend can make —
 * the legacy `Query::Find` window, `Query::FindStatus`, the refined
 * `Query::FindResults` page and `Query::FindExtensionGroups` — from the same
 * fixture hits, and records every dispatched command.
 *
 * Before `find.start` is dispatched (and unless `live` is set) every session
 * query is refused with core's typed `NoFindSession`, exactly as a fresh
 * workspace answers the dialog's mount probe.
 *
 * Not imported by any production module.
 */
import type {
  ApiError,
  Command,
  EnumerationPhase,
  FindCoverage,
  FindCriteriaDraft,
  FindExtensionGroup,
  FindOutcome,
  FindPreview,
  FindPreviewContent,
  FindQueryInfo,
  FindQueryRoot,
  FindResultHit,
  FindResultSort,
  FindSkippedEntry,
  FindStatus,
  Query,
  QueryResult,
  RecentSearchDraft,
  RecentSearchList,
  Row,
  SavedSearchDraft,
  SavedSearchInfo,
  SavedSearchRootState,
} from "../generated/api";

export interface FakeHit {
  path: string;
  size?: number;
  mtime?: number | null;
  is_dir?: boolean;
}

export interface FindBackendOptions {
  progress?: FindStatus["progress"];
  hits: FakeHit[];
  /** Folders the session searched (what core resolved at `find.start`). */
  roots?: string[];
  complete?: boolean;
  /** Session id core reports (`FindStatus.session`, `FindResultsPage.session`). */
  session?: number;
  groups?: FindExtensionGroup[];
  /** A session already exists before the dialog dispatches `find.start`. */
  live?: boolean;
  /** Initial result cursor (hit id), as core would report it. */
  cursor?: number | null;
  /**
   * The submitted roots exactly as core reports them (`FindQueryInfo.roots`)
   * — use for remote identities; overrides `roots`.
   */
  rootInfo?: FindQueryRoot[];
  /** `SelectionSummary.selected_count` of the active tab. */
  selectedCount?: number;
  /**
   * Refuse a `find.start` (throw the returned error, e.g. core's typed
   * `InvalidFindCriteria`) instead of starting; null lets it through.
   */
  refuse?: (args: Record<string, unknown>) => unknown;
  /** How the walk ends (default: `exhausted`, or `running` when not complete). */
  outcome?: FindOutcome;
  /** Coverage core reports (default: complete for an exhausted walk). */
  coverage?: FindCoverage;
  /** The search's failure (with `outcome: "failed"`). */
  failure?: ApiError | null;
  /** Entries `Query::FindSkipped` pages through. */
  skipped?: FindSkippedEntry[];
  /**
   * Saved searches already in core's store (canonical criteria, in saved
   * order). Omitted: an empty store. The store obeys core's name rules
   * (trimmed, unique case-insensitively, at most 120 bytes, at most 100).
   */
  saved?: FakeSavedSearch[];
  /** `[find] record_recent_searches` at the start (default: off). */
  recording?: boolean;
  /** The recent-searches history at the start, newest first. */
  recent?: FindCriteriaDraft[];
  /**
   * Refuse every saved-search / recent-history mutation with this error
   * (thrown as core's `ApiError`), leaving the store as it was.
   */
  savedFailure?: unknown;
  /** Refuse the saved-search list / load queries with this error. */
  savedReadFailure?: unknown;
  /** Custom-root paths whose remote connection is unavailable on load. */
  unavailableRoots?: string[];
  /** Why the shell could not attach the saved-searches store (`saved_searches_error`). */
  storeError?: string;
  /**
   * What `Query::FindPreview` answers per hit path (default: a one-line
   * text preview naming the path).
   */
  previews?: Record<string, { changed?: boolean; content: FindPreviewContent }>;
}

/** A `FindPreviewContent::Text` for `lines`, the match (if any) on `matchLine`. */
export function textPreview(
  lines: string[],
  options: { matchLine?: number | null; match?: string; first?: number } = {},
): FindPreviewContent {
  const first = options.first ?? 0;
  let offset = 0;
  return {
    kind: "text",
    lines: lines.map((text, index) => {
      const line = first + index;
      const at = options.match != null && line === options.matchLine ? text.indexOf(options.match) : -1;
      const entry = {
        line,
        byte_offset: offset,
        text,
        clipped_start: false,
        clipped_end: false,
        matches: at >= 0 ? [{ start: at, end: at + options.match!.length }] : [],
      };
      offset += text.length + 1;
      return entry;
    }),
    match_line: options.matchLine ?? null,
    content_searched: options.match != null,
    scanned_bytes: offset,
    scan_complete: true,
  };
}

export interface FakeSavedSearch {
  name: string;
  criteria: FindCriteriaDraft;
}

/** A typed core refusal, shaped like the bridge's `ApiError` rejection. */
export function apiError(kind: unknown, reason: string, action?: string) {
  return { kind, target: null, reason, action: action ?? null };
}

function leaf(path: string): string {
  const cut = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"));
  return cut < 0 ? path : path.slice(cut + 1);
}

/**
 * The canonical criteria core would store for `find.start` arguments — every
 * criterion explicit, legacy arguments mapped (a small mirror of
 * `FindStartArgs::saved_criteria().draft()` for the arguments the dialog
 * sends).
 */
export function draftFromArgs(a: Record<string, unknown>): FindCriteriaDraft {
  const roots = Array.isArray(a.roots)
    ? (a.roots as { path: string; remote?: unknown }[])
    : typeof a.root === "string" && a.root !== ""
      ? [{ path: a.root }]
      : [];
  const scope =
    (a.scope as FindCriteriaDraft["scope"] | undefined) ?? (roots.length > 0 ? "custom" : "current_pane");
  const content = typeof a.content === "string" && a.content !== "" ? a.content : null;
  const legacyCase = a.match_case === true;
  const regex = a.regex === true || a.name_mode === "regex";
  const modified =
    (a.modified as FindCriteriaDraft["modified"] | undefined) ??
    (typeof a.modified_within_days === "number"
      ? { kind: "within" as const, amount: a.modified_within_days, unit: "days" as const }
      : null);
  return {
    ...(a.index != null ? { index: a.index as FindCriteriaDraft["index"] } : {}),
    name: typeof a.name === "string" ? a.name : "",
    content,
    content_mode:
      content == null ? "contains" : ((a.content_mode as FindCriteriaDraft["content_mode"]) ?? "contains"),
    content_match_case:
      content != null && (a.content_match_case === true || (a.content_match_case == null && legacyCase)),
    content_whole_word: content != null && (a.content_whole_word === true || a.whole_words === true),
    name_mode: regex ? "regex" : ((a.name_mode as FindCriteriaDraft["name_mode"]) ?? "text"),
    name_target: (a.name_target as FindCriteriaDraft["name_target"]) ?? "name",
    name_match_case: a.name_match_case === true || (a.name_match_case == null && legacyCase),
    scope,
    ...(scope === "custom" ? { roots: roots as FindCriteriaDraft["roots"] } : {}),
    target: (a.target as FindCriteriaDraft["target"]) ?? "all",
    size_min: typeof a.size_min === "number" ? a.size_min : null,
    size_max: typeof a.size_max === "number" ? a.size_max : null,
    modified,
    hidden: (a.hidden as FindCriteriaDraft["hidden"]) ?? "include",
    exclude_files: Array.isArray(a.exclude_files) ? (a.exclude_files as string[]) : [],
    exclude_folders: Array.isArray(a.exclude_folders) ? (a.exclude_folders as string[]) : [],
    extension_groups: Array.isArray(a.extension_groups) ? (a.extension_groups as string[]) : [],
    max_depth: typeof a.max_depth === "number" ? a.max_depth : null,
    search_archives: a.search_archives === true,
    max_archive_depth: typeof a.max_archive_depth === "number" ? a.max_archive_depth : 2,
  };
}

const SAVED_SEARCHES_MAX = 100;
const SAVED_SEARCH_NAME_MAX_BYTES = 120;
const RECENT_SEARCHES_MAX = 10;

export function findBackend(options: FindBackendOptions) {
  const commands: Command[] = [];
  const queries: Query[] = [];
  let started = options.live === true;
  let cursor: number | null = options.cursor ?? null;
  let lastArgs: Record<string, unknown> = {};
  const session = options.session ?? 7;
  const rootInfo: FindQueryRoot[] =
    options.rootInfo ??
    (options.roots ?? ["/search"]).map((path) => ({ path: { text: path, truncated: false } }));
  const roots = rootInfo.map((root) => root.path.text);
  let outcome: FindOutcome =
    options.outcome ?? ((options.complete ?? true) ? "exhausted" : "running");
  /** A refresh failure every session query answers with, while set. */
  let failing: unknown = null;
  /** Core's saved-search store and recent history, as this fake holds them. */
  let saved: FakeSavedSearch[] = (options.saved ?? []).map((entry) => ({ ...entry }));
  let recording = options.recording === true;
  let recent: FindCriteriaDraft[] = [...(options.recent ?? [])];
  let savedFailure: unknown = options.savedFailure ?? null;
  let savedReadFailure: unknown = options.savedReadFailure ?? null;
  /** While set, `find.refine` is refused with it. */
  let refineFailure: unknown = null;
  /** While set, saved-search writes wait on it before they take effect. */
  let savedGate: Promise<void> | null = null;
  const unavailableRoots = new Set(options.unavailableRoots ?? []);
  /** Core's refined view spec (`find.refine`) and its generation. */
  let refineFilter = "";
  let refineSort: FindResultSort = "discovery";
  let refineDescending = false;
  let viewGeneration = 1;
  /** While set, every `Query::FindPreview` waits to be released. */
  let previewGate: PreviewGate | null = null;
  /** Commands core refuses (by id) with the given error, while set. */
  const commandFailures = new Map<string, unknown>();
  /** Commands (by id) that wait on a gate before core answers them. */
  const commandGates = new Map<string, Promise<void>>();

  const resultHits: FindResultHit[] = options.hits.map((hit, index) => ({
    hit: index,
    name: leaf(hit.path),
    path: hit.path,
    size: hit.size ?? 1,
    mtime: hit.mtime ?? null,
    is_dir: hit.is_dir ?? false,
    is_hidden: false,
    is_symlink: false,
  }));
  const rows: Row[] = resultHits.map((hit) => ({
    name: hit.path,
    size: hit.size,
    mtime: hit.mtime ?? null,
    is_dir: hit.is_dir,
    is_hidden: false,
    is_symlink: false,
    selected: false,
  }));

  const text = (value: unknown) => ({ text: typeof value === "string" ? value : "", truncated: false });
  const strings = (value: unknown): string[] => (Array.isArray(value) ? (value as string[]) : []);
  const bool = (value: unknown, fallback: boolean) => (typeof value === "boolean" ? value : fallback);
  const num = (value: unknown) => (typeof value === "number" ? value : null);

  /** The criteria as core records them from the last `find.start`. */
  function queryInfo(): FindQueryInfo {
    const a = lastArgs;
    const matchCase = a.match_case === true;
    const regex = a.regex === true || a.name_mode === "regex";
    const content = typeof a.content === "string" && a.content !== "" ? a.content : null;
    return {
      name: text(a.name),
      root: { text: roots[0] ?? "", truncated: false },
      roots: rootInfo,
      scope: (a.scope as FindQueryInfo["scope"]) ?? (a.root != null ? "custom" : "current_pane"),
      match_case: bool(a.name_match_case, matchCase),
      name_match_case: bool(a.name_match_case, matchCase),
      regex,
      name_mode: regex ? "regex" : ((a.name_mode as FindQueryInfo["name_mode"]) ?? "text"),
      name_target: (a.name_target as FindQueryInfo["name_target"]) ?? "name",
      content: content == null ? null : text(content),
      content_mode: (a.content_mode as FindQueryInfo["content_mode"]) ?? "contains",
      content_match_case: bool(a.content_match_case, matchCase),
      content_whole_word: bool(a.content_whole_word, a.whole_words === true),
      whole_words: bool(a.content_whole_word, a.whole_words === true),
      target: (a.target as FindQueryInfo["target"]) ?? "all",
      size_min: num(a.size_min),
      size_max: num(a.size_max),
      max_depth: num(a.max_depth),
      modified_within_days: num(a.modified_within_days),
      modified:
        (a.modified as FindQueryInfo["modified"]) ??
        (typeof a.modified_within_days === "number"
          ? { kind: "within", amount: a.modified_within_days, unit: "days" }
          : null),
      hidden: (a.hidden as FindQueryInfo["hidden"]) ?? "include",
      exclude_files: strings(a.exclude_files),
      exclude_folders: strings(a.exclude_folders),
      extension_groups: strings(a.extension_groups),
      search_archives: a.search_archives === true,
      max_archive_depth: typeof a.max_archive_depth === "number" ? a.max_archive_depth : 2,
    };
  }

  function coverage(): FindCoverage {
    if (options.coverage != null) return options.coverage;
    return {
      complete: outcome === "exhausted",
      roots: rootInfo.map(() => ({ state: outcome === "exhausted" ? "complete" : "searching" })),
    };
  }

  const noSession = { kind: "NoFindSession" };

  function rootStates(criteria: FindCriteriaDraft): SavedSearchRootState[] {
    return (criteria.roots ?? []).map((root) =>
      unavailableRoots.has(root.path) ? "unavailable" : "available",
    );
  }

  /** Core's name rules: trimmed, non-empty, no control characters, bounded. */
  function checkedName(raw: unknown): string {
    const name = typeof raw === "string" ? raw.trim() : "";
    if (name === "") {
      throw apiError({ SavedSearchNameInvalid: { problem: { kind: "empty" } } }, "a saved search needs a name");
    }
    // eslint-disable-next-line no-control-regex
    if (/[\u0000-\u001f\u007f]/.test(name)) {
      throw apiError(
        { SavedSearchNameInvalid: { problem: { kind: "control_character" } } },
        "a saved search name cannot hold control characters",
      );
    }
    if (new TextEncoder().encode(name).length > SAVED_SEARCH_NAME_MAX_BYTES) {
      throw apiError(
        { SavedSearchNameInvalid: { problem: { kind: "too_long", max_bytes: SAVED_SEARCH_NAME_MAX_BYTES } } },
        "that name is too long",
      );
    }
    return name;
  }

  const indexOfName = (name: string) =>
    saved.findIndex((entry) => entry.name.toLowerCase() === name.trim().toLowerCase());

  function savedCommand(id: string, args: Record<string, unknown>): void {
    if (savedFailure != null) throw savedFailure;
    if (id === "find.saved.save") {
      const name = checkedName(args.name);
      const at = indexOfName(name);
      const criteria = draftFromArgs((args.criteria ?? {}) as Record<string, unknown>);
      if (at >= 0) {
        if (args.overwrite !== true) {
          throw apiError("SavedSearchNameTaken", `a saved search named ${name} already exists`);
        }
        saved = saved.map((entry, index) => (index === at ? { name, criteria } : entry));
        return;
      }
      if (saved.length >= SAVED_SEARCHES_MAX) {
        throw apiError({ SavedSearchLimitReached: { max: SAVED_SEARCHES_MAX } }, "the saved-search list is full");
      }
      saved = [...saved, { name, criteria }];
    } else if (id === "find.saved.rename") {
      const at = indexOfName(String(args.name ?? ""));
      if (at < 0) throw apiError("UnknownSavedSearch", `no saved search named ${String(args.name)}`);
      const name = checkedName(args.new_name);
      const other = indexOfName(name);
      if (other >= 0 && other !== at) {
        throw apiError("SavedSearchNameTaken", `a saved search named ${name} already exists`);
      }
      saved = saved.map((entry, index) => (index === at ? { ...entry, name } : entry));
    } else if (id === "find.saved.delete") {
      const at = indexOfName(String(args.name ?? ""));
      if (at < 0) throw apiError("UnknownSavedSearch", `no saved search named ${String(args.name)}`);
      saved = saved.filter((_, index) => index !== at);
    } else if (id === "find.recent.clear") {
      recent = [];
    }
  }

  async function query(q: Query): Promise<QueryResult> {
    queries.push(q);
    if (q === "FindExtensionGroups") {
      return { FindExtensionGroups: { schema_version: 1, groups: options.groups ?? [] } };
    }
    if (q === "SavedSearches") {
      if (savedReadFailure != null) throw savedReadFailure;
      return {
        SavedSearches: saved.map(
          (entry): SavedSearchInfo => ({
            name: entry.name,
            scope: entry.criteria.scope,
            criteria: { ...entry.criteria },
          }),
        ),
      };
    }
    if (q === "RecentSearches") {
      if (savedReadFailure != null) throw savedReadFailure;
      const list: RecentSearchList = { entries: recent.map((entry) => ({ ...entry })), recording };
      return { RecentSearches: list };
    }
    if (typeof q !== "object") throw new Error(`unexpected query ${JSON.stringify(q)}`);
    if ("SavedSearch" in q) {
      if (savedReadFailure != null) throw savedReadFailure;
      const at = indexOfName(q.SavedSearch.name);
      const entry = saved[at];
      if (entry == null) throw apiError("UnknownSavedSearch", `no saved search named ${q.SavedSearch.name}`);
      const draft: SavedSearchDraft = {
        name: entry.name,
        criteria: { ...entry.criteria },
        roots: rootStates(entry.criteria),
      };
      return { SavedSearch: draft };
    }
    if ("RecentSearch" in q) {
      if (savedReadFailure != null) throw savedReadFailure;
      const entry = recent[q.RecentSearch.index];
      if (entry == null) throw apiError("UnknownRecentSearch", "that recent search is no longer in the history");
      const draft: RecentSearchDraft = {
        index: q.RecentSearch.index,
        criteria: { ...entry },
        roots: rootStates(entry),
      };
      return { RecentSearch: draft };
    }
    if ("SelectionSummary" in q) {
      return {
        SelectionSummary: {
          selected_count: options.selectedCount ?? 0,
          hidden_selected_count: 0,
          known_bytes: 0,
          revision: 1,
          unknown_size_count: 0,
        },
      };
    }
    if (!started) throw noSession;
    if (failing != null) throw failing;
    const complete = outcome !== "running";
    const phase: EnumerationPhase =
      outcome === "failed" ? "Failed" : complete ? "Complete" : "Streaming";
    const failure = outcome === "failed" ? (options.failure ?? null) : null;
    if ("Find" in q) {
      const { offset, len } = q.Find;
      return {
        Find: {
          find_cursor: cursor ?? 0,
          scanned: rows.length * 3,
          current_dir: complete ? null : roots[0] ?? null,
          outcome,
          query: queryInfo(),
          window: {
            rows: rows.slice(offset, offset + len),
            total: rows.length,
            complete,
            enumeration_phase: phase,
            generation: 1,
            listing_error: failure,
            cursor_index: null,
            source_id: session,
          },
        },
      };
    }
    if ("FindStatus" in q) {
      return {
        FindStatus: {
          session,
          progress: options.progress,
          complete,
          enumeration_phase: phase,
          generation: 1,
          outcome,
          query: queryInfo(),
          coverage: coverage(),
          scanned: rows.length * 3,
          current_dir: complete ? null : roots[0] ?? null,
          failure,
          total: rows.length,
        },
      };
    }
    if ("FindSkipped" in q) {
      const all = options.skipped ?? [];
      const offset = q.FindSkipped.offset ?? 0;
      return {
        FindSkipped: {
          session,
          offset,
          entries: all.slice(offset, offset + q.FindSkipped.len),
          retained: all.length,
          total: all.length,
          more_not_retained: false,
        },
      };
    }
    if ("FindResults" in q) {
      const offset = q.FindResults.offset ?? 0;
      const len = q.FindResults.len ?? 50;
      if (q.FindResults.session != null && q.FindResults.session !== session) {
        throw { kind: { StaleFindSession: { expected: q.FindResults.session, actual: session } } };
      }
      const pinned = q.FindResults.view;
      if (pinned != null && pinned !== viewGeneration) {
        throw {
          kind: { StaleFindView: { expected: pinned, actual: viewGeneration } },
          target: null,
          reason: "the result view changed",
          action: null,
        };
      }
      const view = refinedView();
      const start = Math.min(offset, view.length);
      const at = cursor == null ? -1 : view.findIndex((hit) => hit.hit === cursor);
      return {
        FindResults: {
          session,
          view_generation: viewGeneration,
          collected: resultHits.length,
          filtered: view.length,
          complete,
          outcome,
          filter: refineFilter,
          sort: refineSort,
          descending: refineDescending,
          offset: start,
          hits: view.slice(start, start + len),
          cursor: cursor == null ? null : { hit: cursor, position: at < 0 ? null : at },
        },
      };
    }
    if ("FindPreview" in q) {
      const { session: asked, hit } = q.FindPreview;
      if (asked !== session) {
        throw { kind: { StaleFindSession: { expected: asked, actual: session } } };
      }
      const found = resultHits[hit];
      if (found == null) throw { kind: "FindHitOutOfRange", target: null, reason: "no such hit", action: null };
      if (previewGate != null) await previewGate.wait(hit);
      const configured = options.previews?.[found.path];
      const answer: FindPreview = {
        session,
        hit,
        path: found.path,
        changed: configured?.changed ?? false,
        content: configured?.content ?? textPreview([`contents of ${found.path}`]),
      };
      return { FindPreview: answer };
    }
    throw new Error(`unexpected query ${JSON.stringify(q)}`);
  }

  async function dispatch(command: Command): Promise<QueryResult | null> {
    commands.push(command);
    const call = (command as { Execute?: { id: string; args?: Record<string, unknown> } }).Execute;
    if (call != null) {
      const gate = commandGates.get(call.id);
      if (gate != null) await gate;
      if (commandFailures.has(call.id)) throw commandFailures.get(call.id);
    }
    if (call?.id === "find.cancel") {
      // Core drops the workspace search (and its fed views): every session
      // query is NoFindSession from now on.
      started = false;
    }
    if (call?.id === "find.start") {
      const refusal = options.refuse?.(call.args ?? {});
      if (refusal != null) throw refusal;
      started = true;
      lastArgs = call.args ?? {};
      cursor = null;
      if (recording) {
        const draft = draftFromArgs(lastArgs);
        recent = [draft, ...recent.filter((entry) => JSON.stringify(entry) !== JSON.stringify(draft))].slice(
          0,
          RECENT_SEARCHES_MAX,
        );
      }
    }
    if (call != null && (call.id.startsWith("find.saved.") || call.id === "find.recent.clear")) {
      // A write core has not finished yet: nothing is changed until it is.
      if (savedGate != null) await savedGate;
      savedCommand(call.id, call.args ?? {});
    }
    const update = (command as { UpdateSettings?: { record_recent_searches?: boolean | null } })
      .UpdateSettings;
    if (update != null && typeof update.record_recent_searches === "boolean") {
      if (savedFailure != null) throw savedFailure;
      recording = update.record_recent_searches;
      if (!recording) recent = [];
    }
    if (call?.id === "find.stop" && outcome === "running") {
      outcome = "stopped";
    }
    if (call?.id === "find.set_cursor" && typeof call.args?.hit === "number") {
      cursor = call.args.hit;
    }
    if (call?.id === "find.refine") {
      if (refineFailure != null) throw refineFailure;
      const args = call.args ?? {};
      if (args.session != null && args.session !== session) {
        throw { kind: { StaleFindSession: { expected: args.session, actual: session } } };
      }
      refineFilter = typeof args.filter === "string" ? args.filter : "";
      refineSort = (args.sort as FindResultSort | undefined) ?? "discovery";
      refineDescending = args.descending === true;
      viewGeneration += 1;
    }
    return null;
  }

  /**
   * Core's refined view: the collected hits the filter keeps (a
   * case-insensitive substring of the name or path — the fixtures' stand-in
   * for core's matcher), sorted by the key with ties by ascending hit id in
   * both directions, as core documents.
   */
  function refinedView(): FindResultHit[] {
    const needle = refineFilter.toLowerCase();
    const kept = resultHits.filter(
      (hit) => needle === "" || hit.name.toLowerCase().includes(needle) || hit.path.toLowerCase().includes(needle),
    );
    const key = (hit: FindResultHit): number | string => {
      if (refineSort === "name") return hit.name.toLowerCase();
      if (refineSort === "size") return hit.size;
      if (refineSort === "modified") return hit.mtime ?? Number.NEGATIVE_INFINITY;
      return hit.hit;
    };
    return [...kept].sort((a, b) => {
      const ka = key(a);
      const kb = key(b);
      const order =
        typeof ka === "string" && typeof kb === "string"
          ? ka.localeCompare(kb, undefined, { numeric: true })
          : (ka as number) - (kb as number);
      if (order !== 0) return refineDescending ? -order : order;
      return a.hit - b.hit;
    });
  }

  /** Ids of every `Execute` command dispatched so far, in order. */
  function executed(): string[] {
    return commands.flatMap((command) => {
      const call = (command as { Execute?: { id: string } }).Execute;
      return call == null ? [] : [call.id];
    });
  }

  /** Every `find.start` args object dispatched so far, in order. */
  function starts(): Record<string, unknown>[] {
    return commands.flatMap((command) => {
      const call = (command as { Execute?: { id: string; args?: Record<string, unknown> } }).Execute;
      return call?.id === "find.start" ? [call.args ?? {}] : [];
    });
  }

  return {
    query,
    dispatch,
    commands,
    queries,
    executed,
    starts,
    session,
    hits: resultHits,
    /** The saved searches core holds now, in saved order. */
    savedNow: () => saved.map((entry) => ({ ...entry })),
    /** The recent history core holds now, newest first. */
    recentNow: () => [...recent],
    /** Whether recording is on now. */
    recordingNow: () => recording,
    /** Make every saved-search / history mutation fail with `error` (null restores). */
    setSavedFailure: (error: unknown) => {
      savedFailure = error;
    },
    /**
     * Hold every saved-search write until the returned function is called —
     * the window in which core has not yet confirmed the write.
     */
    holdSavedWrites: (): (() => void) => {
      let release: () => void = () => undefined;
      savedGate = new Promise<void>((resolve) => {
        release = () => {
          savedGate = null;
          resolve();
        };
      });
      return release;
    },
    /** Make `find.refine` fail with `error` (null restores). */
    setRefineFailure: (error: unknown) => {
      refineFailure = error;
    },
    /** What the shell reports about the saved-searches store (its attach failure), if any. */
    storeStatus: async (): Promise<string | null> => options.storeError ?? null,
    /** Make the saved-search / history reads fail with `error` (null restores). */
    setSavedReadFailure: (error: unknown) => {
      savedReadFailure = error;
    },
    /** Make every session query fail with `error` (null restores answers). */
    setFailing: (error: unknown) => {
      failing = error;
    },
    /** Every `find.refine` args object dispatched so far, in order. */
    refines: (): Record<string, unknown>[] =>
      commands.flatMap((command) => {
        const call = (command as { Execute?: { id: string; args?: Record<string, unknown> } }).Execute;
        return call?.id === "find.refine" ? [call.args ?? {}] : [];
      }),
    /** Core's view moved on (new hits absorbed): a pinned page is now stale. */
    bumpView: () => {
      viewGeneration += 1;
    },
    /** The view generation core holds now. */
    viewGeneration: () => viewGeneration,
    /**
     * Hold every `Query::FindPreview` until released — the window in which a
     * preview read is still in flight. Returns the gate.
     */
    holdPreviews: (): PreviewGate => {
      previewGate = new PreviewGate();
      return previewGate;
    },
    /** Make core refuse the command `id` with `error` (null accepts it again). */
    failCommand: (id: string, error: unknown) => {
      if (error == null) commandFailures.delete(id);
      else commandFailures.set(id, error);
    },
    /**
     * Hold the command `id` until the returned function is called — the
     * window in which core has not answered it yet.
     */
    holdCommand: (id: string): (() => void) => {
      let release: () => void = () => undefined;
      commandGates.set(
        id,
        new Promise<void>((resolve) => {
          release = () => {
            commandGates.delete(id);
            resolve();
          };
        }),
      );
      return release;
    },
    /** Settle a running walk the way it would on its own. */
    settleAs: (next: FindOutcome) => {
      outcome = next;
    },
  };
}

/** Held `Query::FindPreview` reads, released one hit at a time. */
export class PreviewGate {
  private waiting: Array<{ hit: number; release: () => void }> = [];

  wait(hit: number): Promise<void> {
    return new Promise((resolve) => this.waiting.push({ hit, release: resolve }));
  }

  /** Hits whose preview reads are still held, oldest first. */
  pending(): number[] {
    return this.waiting.map((entry) => entry.hit);
  }

  /** Let the oldest held read for `hit` answer. */
  release(hit: number): void {
    const at = this.waiting.findIndex((entry) => entry.hit === hit);
    if (at < 0) throw new Error(`no preview read for hit ${hit} is held`);
    const [entry] = this.waiting.splice(at, 1);
    entry!.release();
  }
}

// ------------------------------------------------ stepped session states ---

/**
 * One observed state of a find session, as core would answer it at one poll:
 * the `FindStatus` and the hits its `FindResults` pages are cut from. Hit ids
 * are `firstHit + index` (discovery order), so a fixture can hold a later
 * page on its own (`firstHit: 50`).
 */
export interface SessionState {
  status: FindStatus;
  hits: FindResultHit[];
  /** Core's result cursor (hit id), if one is set. */
  cursor: number | null;
}

export function sessionState(
  options: {
    paths?: string[];
    firstHit?: number;
    total?: number;
    complete?: boolean;
    phase?: EnumerationPhase;
    failure?: ApiError | null;
    cursor?: number | null;
    scanned?: number;
    current_dir?: string | null;
    session?: number;
    /** Overrides the outcome derived from phase/complete. */
    outcome?: FindOutcome;
    coverage?: FindCoverage;
  } = {},
): SessionState {
  const paths = options.paths ?? [];
  const first = options.firstHit ?? 0;
  const phase = options.phase ?? "Streaming";
  const complete = options.complete ?? false;
  const failed = phase === "Failed";
  return {
    status: {
      session: options.session ?? 1,
      complete,
      enumeration_phase: phase,
      generation: 1,
      outcome: options.outcome ?? (failed ? "failed" : complete ? "exhausted" : "running"),
      ...(options.coverage != null ? { coverage: options.coverage } : {}),
      scanned: options.scanned ?? 0,
      current_dir: options.current_dir ?? null,
      failure: options.failure ?? null,
      total: options.total ?? first + paths.length,
    },
    hits: paths.map((path, index) => ({
      hit: first + index,
      name: leaf(path),
      path,
      size: 1,
      mtime: null,
      is_dir: false,
      is_hidden: false,
      is_symlink: false,
    })),
    cursor: options.cursor ?? null,
  };
}

/** Answer one `FindStatus` / `FindResults` query from a session state. */
export function answerFrom(state: SessionState, q: Query): QueryResult {
  if (typeof q === "object" && "FindStatus" in q) return { FindStatus: state.status };
  if (typeof q === "object" && "FindResults" in q) {
    const offset = q.FindResults.offset ?? 0;
    const len = q.FindResults.len ?? 50;
    const hits = state.hits.filter((hit) => hit.hit >= offset && hit.hit < offset + len);
    const cursor = state.cursor;
    return {
      FindResults: {
        session: state.status.session,
        view_generation: 1,
        collected: state.status.total,
        filtered: state.status.total,
        complete: state.status.complete,
        outcome: state.status.outcome,
        filter: "",
        sort: "discovery",
        descending: false,
        offset,
        hits,
        cursor: cursor == null ? null : { hit: cursor, position: cursor },
      },
    };
  }
  throw new Error(`unexpected query ${JSON.stringify(q)}`);
}

/**
 * A query function stepping through `states`: each fetch (one `FindStatus`
 * and then its `FindResults` page) sees the next state; the last one repeats.
 * `queries` records everything asked, `fetches()` counts status reads.
 */
export function steppedSession(states: SessionState[]) {
  const queries: Query[] = [];
  let fetch = -1;
  const query = async (q: Query): Promise<QueryResult> => {
    queries.push(q);
    if (typeof q === "object" && "FindStatus" in q) fetch += 1;
    const state = states[Math.max(0, Math.min(fetch, states.length - 1))]!;
    return answerFrom(state, q);
  };
  const fetches = () =>
    queries.filter((q) => typeof q === "object" && "FindStatus" in q).length;
  return { query, queries, fetches };
}
