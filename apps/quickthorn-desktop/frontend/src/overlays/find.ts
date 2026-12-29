/**
 * Pure find-panel controller — form state, bounded polling (~250 ms while
 * open until complete) of `Query::FindStatus` plus one `Query::FindResults`
 * page of the reported session, window paging, a result cursor held by
 * stable hit id, and honest Failed-root footer state. No DOM; overlay chrome
 * is FindOverlay.tsx.
 * Jump / feed / dismiss helpers live here so close wiring stays
 * unit-testable without rendering Solid (same split as viewer.ts).
 *
 * The form covers the full power-search surface (`find.start` args): name
 * patterns, content, root, match-case / regex / whole-words flags, entry
 * target, size bounds with K/M/G suffixes, modified-within window, and a
 * max walk depth. {@link buildFindStartArgs} marshals only non-default
 * fields onto the wire and refuses malformed size/depth input before any
 * dispatch leaves the shell.
 */
import { CoreError } from "../coreError";
import { displayPath, logicalPath, pathHost } from "../nativePath";
import type {
  AliasPathError,
  FolderDestinationResolution,
  ResolvedAliasPath,
  Command,
  EnumerationPhase,
  FindAgeUnit,
  FindContentMode,
  FindCoverage,
  FindCriteriaDraft,
  FindExtensionGroup,
  FindHidden,
  FindModified,
  FindNameMode,
  FindNameTarget,
  FindOutcome,
  FindPreview,
  FindPreviewContent,
  FindPreviewUnsupported,
  FindIndexMode,
  FindIndexSetting,
  FindIndexStatus,
  FindRoot,
  FindQueryInfo,
  FindResultHit,
  FindResultSort,
  FindResultsPage,
  FindScope,
  FindSkippedPage,
  FindSkipReason,
  FindStatus,
  Query,
  QueryResult,
  RemoteRouteIdentity,
  SavedSearchInfo,
  SavedSearchRootState,
  WorkspaceSnapshot,
} from "../generated/api";
import { formatBytes } from "../panel/format";
import { remoteEndpointLabel, remoteProtocolLabel } from "../panel/recoveryPane";
import { hasIndexResults, indexFallbackLabel, isIndexUnavailable, readFindIndexStatus } from "./findIndex";
import { aliasError, aliasErrorText, aliasExpectation } from "./aliasPath";
import { DynamicTargetPreview, resolvedDestination, type DynamicDetail } from "./dynamicTarget";

/**
 * Page size for every `Query::FindResults` request.
 *
 * Matches the CLI `query find` / `ls` default (length 50) so desktop and
 * headless stay on the same memory discipline — never the whole hit list.
 */
export const FIND_WINDOW_LEN = 50;

/** Poll interval while the panel is open and the find session is incomplete. */
export const FIND_POLL_MS = 250;

/**
 * Poll interval while the dialog is hidden and its search still runs: one
 * rows-free `Query::FindStatus` read per tick (never a result window), for
 * the workspace's background-search status. Stops once the walk settles.
 */
export const FIND_BACKGROUND_POLL_MS = 1000;

/**
 * Consecutive failed background status reads after which the hidden
 * dialog's watch gives up (the counts stay, labelled not refreshed; Reopen
 * reads again). One transient failure never ends the watch.
 */
export const FIND_BACKGROUND_MAX_FAILURES = 5;

/**
 * How long the result filter waits for typing to pause before asking core
 * to refine (`find.refine`); Enter applies it at once.
 */
export const FIND_REFINE_DEBOUNCE_MS = 200;

/** Skipped-entry details per page (core allows up to `FIND_SKIPPED_PAGE_MAX`). */
export const FIND_SKIPPED_PAGE_LEN = 50;

export type FindQueryFn = (q: Query) => Promise<QueryResult>;
export type FindDispatchFn = (command: Command) => Promise<QueryResult | null>;
/** Shell `execute(id)` — used by the dismiss-with-cancel path (`find.cancel`). */
export type FindExecuteFn = (id: string) => Promise<unknown>;

/** Entry kinds the walk may hit — the `find.start` `target` arg. */
export type FindTarget = "all" | "files" | "dirs";

/**
 * The Modified choice: `""` any time; a day count is a legacy
 * `modified_within_days` preset; `within` / `older_than` take an editable
 * age (`modifiedAmount` + `modifiedUnit`) and `range` a local calendar range
 * (`modifiedFrom` / `modifiedTo`) — core's typed `modified` criterion.
 */
export type FindModifiedChoice = "" | "1" | "7" | "30" | "365" | "within" | "older_than" | "range";

/** The legacy day-count presets of {@link FindModifiedChoice}. */
const MODIFIED_PRESETS: Record<string, string> = {
  "1": "Last 24 hours",
  "7": "Last 7 days",
  "30": "Last 30 days",
  "365": "Last 365 days",
};

/** Largest age core accepts (`quickthorn_api::FIND_AGE_MAX_AMOUNT`). */
export const FIND_AGE_MAX_AMOUNT = 100_000;

/**
 * The opt-in "common project exclusions" preset — a mirror of
 * `quickthorn_api::FIND_COMMON_PROJECT_EXCLUDED_FOLDERS` (which the generated
 * types do not carry); `findAdvanced.test.ts` reads the Rust constant and
 * fails if the two drift. Nothing is excluded unless the user chooses it.
 */
export const COMMON_PROJECT_EXCLUDED_FOLDERS: readonly string[] = [".git", "node_modules", "target"];

/**
 * Form fields. Size bounds and max depth stay raw strings until
 * {@link buildFindStartArgs} parses them, so what the user typed is what
 * stays on screen (and what an inline error can quote) — the same
 * draft-vs-stored split the settings text control documents.
 */
export interface FindFormState {
  index?: FindIndexMode;
  name: string;
  content: string;
  /**
   * Where to search. `current_pane` / `custom` search the Search in `root`
   * (prefilled with the active pane's folder); `both_panes` and
   * `selected_folders` are resolved by core when the search is submitted.
   */
  scope: FindScope;
  /** The Search in location (one folder). */
  root: string;
  /**
   * Extension group ids from core's table (`Query::FindExtensionGroups`), in
   * the order they were chosen; empty = any type. Several groups are ORed by
   * core (a hit has any of them).
   */
  fileTypes: string[];
  matchCase: boolean;
  regex: boolean;
  wholeWords: boolean;
  target: FindTarget;
  /** Raw size lower bound — plain bytes or a `K`/`M`/`G` suffix ("500K"). */
  sizeMin: string;
  /** Raw size upper bound — same grammar as {@link FindFormState.sizeMin}. */
  sizeMax: string;
  modified: FindModifiedChoice;
  /** Raw max walk depth; empty means unlimited, `0` the root's own entries. */
  maxDepth: string;
  /** Search inside supported archives (zip, tar, tar.gz, 7z, and rar when enabled). */
  searchArchives: boolean;
  skipGitIgnored: boolean;
  /** Raw max nested archive depth (`1..=8`); empty means core default (`2`). */
  maxArchiveDepth: string;
  /**
   * How name parts match. The legacy `regex` flag, when set, wins (it is
   * `name_mode: regex` on the wire); the dialog keeps the two in step.
   */
  nameMode: FindNameMode;
  /** Match the pattern against the entry name or its path below the root. */
  nameTarget: FindNameTarget;
  /**
   * Content case, independent of the name's. `null` = the legacy shared
   * meaning of `matchCase` (case-sensitive name AND content) — what callers
   * that predate the split get; the dialog pins it the moment the user
   * touches either case box.
   */
  contentMatchCase: boolean | null;
  /** Contains / does not contain / regex (only with content text). */
  contentMode: FindContentMode;
  hidden: FindHidden;
  /** `;`-separated basename wildcards for files that are never hits. */
  excludeFiles: string;
  /** `;`-separated basename wildcards for folders that are not searched. */
  excludeFolders: string;
  /** Raw age for `modified: within | older_than`. */
  modifiedAmount: string;
  modifiedUnit: FindAgeUnit;
  /** First included local day (`YYYY-MM-DD`) for `modified: range`. */
  modifiedFrom: string;
  /** Last included local day (`YYYY-MM-DD`) for `modified: range`. */
  modifiedTo: string;
  /**
   * Time zone of `modified: range` — `local` unless a loaded saved search
   * named one (kept, so loading and saving again does not change its meaning).
   */
  modifiedTimezone: string;
  /**
   * The custom folder list: folders added one by one (typed, or from either
   * pane), or named by a loaded saved search — several folders, or a remote
   * one with its saved identity. While the scope is `custom` and this is not
   * empty it is the search's location, in place of `root` (which is then
   * only the text of the next folder to add); choosing another scope drops it.
   */
  roots: FindFormRoot[];
}

/** One loaded custom folder (see {@link FindFormState.roots}). */
export interface FindFormRoot {
  path: string;
  /** The remote identity it was saved or picked with; sent back verbatim. */
  remote?: RemoteRouteIdentity | null;
  /** Its saved connection is not available now (`SavedSearchRootState`). */
  unavailable: boolean;
}

/** A criterion a validation error can be attributed to. */
export type FindField =
  | "index"
  | "name"
  | "content"
  | "root"
  | "maxDepth"
  | "maxArchiveDepth"
  | "skipGitIgnored"
  | "scope"
  | "fileType"
  | "sizeMin"
  | "sizeMax"
  | "modified"
  | "modifiedAmount"
  | "modifiedFrom"
  | "modifiedTo"
  | "excludeFiles"
  | "excludeFolders";

const SEARCH_PAGE_FIELDS: ReadonlySet<FindField> = new Set<FindField>([
  "index",
  "name",
  "content",
  "root",
  "maxDepth",
  "scope",
  "fileType",
]);

/** Which dialog page owns each validated field (errors reveal that page). */
export function findFieldPage(field: FindField): "search" | "advanced" {
  return SEARCH_PAGE_FIELDS.has(field) ? "search" : "advanced";
}

/**
 * A dialog action core refused: which one, core's reason, and what it
 * addressed — enough for any later mount of the dialog (the controller
 * outlives a hide) to offer Try again for exactly that action.
 */
export interface FindActionError {
  action: "jump" | "feed" | "stop" | "discard";
  message: string;
  /** The hit a refused Jump was for (by stable id); null for the others. */
  hit: number | null;
  /** The session the action was sent for. */
  session: number | null;
}

export interface FindSnapshot {
  form: FindFormState;
  /** Whether the Advanced (size / modified / depth) section is expanded. */
  advancedOpen: boolean;
  /** One bounded page of the session's result view, each hit with its stable id. */
  hits: FindResultHit[];
  /** Hits collected so far (`FindStatus.total`). */
  total: number;
  /** Hits in the result view the page was cut from (paging bound). */
  filtered: number;
  /**
   * Hits the result view has collected (`FindResultsPage.collected`) — the
   * "of M" beside the filtered count, kept distinct from it.
   */
  collected: number;
  /** The result filter core applied (`find.refine`); empty = every hit. */
  resultFilter: string;
  /** The result sort core applied (`find.refine`); discovery by default. */
  resultSort: FindResultSort;
  resultDescending: boolean;
  /** The view generation the hits on screen were cut from; null before a page. */
  viewGeneration: number | null;
  /** The cursor's index in the refined view; null while unknown or filtered out. */
  cursorPosition: number | null;
  /** The session the hits belong to; `null` before the first answer. */
  session: number | null;
  /** The criteria core recorded at `find.start` — labels and location basis. */
  query: FindQueryInfo | null;
  /** How the walk ended so far, as core reports it. */
  outcome: FindOutcome | null;
  /** Entries the walk has visited so far — progress, not hits. */
  scanned: number;
  progress?: FindStatus["progress"];
  /** Directory the walk is currently listing; null once the walk settles. */
  currentDir: string | null;
  phase: EnumerationPhase | null;
  complete: boolean;
  /** The result cursor, by hit id; the dialog's highlighted hit. */
  cursorHit: number | null;
  offset: number;
  loading: boolean;
  error: string | null;
  /** The field `error` is about, when it is one criterion's problem. */
  errorField: FindField | null;
  /**
   * With `errorField: "root"`: the custom-list row the problem is about
   * (core's `roots[i]`), or null when it is the Search in field's own.
   */
  errorRoot: number | null;
  /** File types core offers (`Query::FindExtensionGroups`), in display order. */
  extensionGroups: FindExtensionGroup[];
  /**
   * The session on screen failed (core's `outcome: failed` / phase Failed —
   * honest failure, not "0 hits"). Only a status read or a search that
   * replaced the session changes it: a refused Search leaves it as it was.
   */
  failed: boolean;
  /**
   * Why that session failed (core's typed `FindStatus.failure`), kept apart
   * from `error` — which a refused request overwrites — so the failure's
   * label, cause and Retry outlive a refusal. Null unless `failed`.
   */
  failure: string | null;
  open: boolean;
  polling: boolean;
  /**
   * Entries selected in the active pane (`Query::SelectionSummary`), or
   * null when unknown — `0` makes the Selected folders scope unavailable.
   */
  selectedCount: number | null;
  /**
   * The draft differs from the criteria of the last search this dialog
   * submitted, so the results on screen are not what the form now says.
   * False when nothing was submitted from here (nothing to compare).
   */
  draftChanged: boolean;
  /** What the walk covered (`FindStatus.coverage`); null before an answer. */
  coverage: FindCoverage | null;
  /**
   * A refresh of the results on screen failed (`error` says why): the rows,
   * counts and query are the last good answer, shown as not refreshed.
   */
  stale: boolean;
  /** The skipped-entry details loaded so far (`Query::FindSkipped`), or null. */
  skipped: FindSkippedPage | null;
  /** {@link FindController.retry} can repeat the submitted search exactly. */
  retryable: boolean;
  /**
   * The last Jump / Show in pane / Stop / Discard core refused, until the
   * next action or search — shown in the dialog, never only logged; the
   * search and its rows are what they were.
   */
  actionError: FindActionError | null;
  /**
   * Core accepted Discard search (`find.cancel`): the workspace search and
   * every pane's fed results are gone. Cleared by the next search.
   */
  discarded: boolean;
}

/** One saved search as the Saved page lists it. */
export interface SavedEntryView {
  name: string;
  scope: FindScope;
  /** {@link criteriaSummary}, or empty when the entry could not be read. */
  summary: string;
  /** Why the entry could not be read (its criteria are not shown), if so. */
  unreadable: string | null;
}

/** One recent search as the Saved page lists it (`index` addresses it in core). */
export interface RecentEntryView {
  index: number;
  summary: string;
}

/** The outcome of the last Saved-page action — said only once core answered. */
export interface SavedFeedback {
  /** `progress` while core has not answered yet; never a claim of success. */
  tone: "success" | "error" | "progress";
  text: string;
}

/**
 * What the Saved searches page shows. Held beside the search state, not in
 * it: nothing here starts, stops or replaces a search.
 */
export interface SavedPageState {
  /** The saved list was asked for at least once. */
  listed: boolean;
  entries: SavedEntryView[];
  /** Why the saved list could not be read (unreadable store), if so. */
  listError: string | null;
  feedback: SavedFeedback | null;
  /** A save was refused as a duplicate of this name and awaits Overwrite. */
  overwriteName: string | null;
  /** A write is in flight (buttons wait; nothing is claimed yet). */
  pending: boolean;
  /** What a load / reset left in the draft, shown on the Search page until it is submitted. */
  notice: string | null;
  /** `[find] record_recent_searches`; null until the history was read. */
  recording: boolean | null;
  recent: RecentEntryView[];
  /** Why the history could not be read, if so. */
  recentError: string | null;
  /** Why the last recording failed (core's `record_error`), if so. */
  recordError: string | null;
  /**
   * Why the shell could not attach the saved-searches store at startup, if
   * so — every saved-search operation then fails, and this says why.
   */
  storeError: string | null;
}

/**
 * The F3 text context (`Query::FindPreview`) — held beside the search state:
 * it reads one hit's file only while open and never changes the results.
 */
export interface FindPreviewState {
  open: boolean;
  /** The session and hit the preview is for (what was last asked). */
  session: number | null;
  hit: number | null;
  /** A read for `hit` is in flight; `result` is null until it answers. */
  loading: boolean;
  /** Core's answer for exactly this session + hit, never another's. */
  result: FindPreview | null;
  /** Why the preview could not be read (a refused query), if so. */
  error: string | null;
}

/** What a result refinement changes; omitted parts keep what core applied. */
export interface FindRefineSpec {
  filter?: string;
  sort?: FindResultSort;
  descending?: boolean;
}

/** The dialog's own place, kept by the controller while the dialog is hidden. */
export interface FindDialogMemory {
  /** The main tab the dialog was on. */
  page: "search" | "advanced" | "saved";
  /** The narrow layout's Criteria / Results choice. */
  view: "criteria" | "results";
  /** The result list's scroll offset. */
  scrollTop: number;
}

export interface FindController {
  /** Cache-only raw-path observation; no navigation or connection admission. */
  rootPathPreview: (text: string) => FindRootPathPreview | null;
  showRootTarget: (text: string) => Promise<void>;
  cancelRootTarget: (text: string) => void;
  snapshot: () => FindSnapshot;
  /** Where the dialog was when it was last hidden (page, view, result scroll). */
  dialogMemory: () => FindDialogMemory;
  /** Record where the dialog is, for the next time it is shown. */
  rememberDialog: (memory: Partial<FindDialogMemory>) => void;
  /**
   * Hide the dialog without touching the search (no `find.cancel`): the
   * dialog's result polling stops, and while the walk runs it is watched
   * with bounded `Query::FindStatus` reads only (every
   * {@link FIND_BACKGROUND_POLL_MS}) until it settles — what the workspace's
   * background status shows. Showing the dialog again ends the watch.
   */
  hide: () => void;
  /** The F3 text context's state. */
  preview: () => FindPreviewState;
  /**
   * Show the text context of `hit` (`Query::FindPreview {session, hit}`),
   * read now. An answer that lands after a later request (another hit, or a
   * close) is dropped: it can never replace the current hit's context.
   */
  showPreview: (hit: number) => Promise<void>;
  openHit: (id: "view.open" | "file.edit", hit: FindResultHit) => Promise<unknown>;
  /** Close the text context; a read still in flight is ignored when it lands. */
  hidePreview: () => void;
  /**
   * Narrow / sort the collected hits in core (`find.refine`) and read the
   * page that holds the result cursor (the first page when it is filtered
   * out). Nothing is searched again and nothing is filtered here.
   */
  refine: (spec: FindRefineSpec) => Promise<void>;
  /** The Saved searches page's state (list, recent history, feedback, draft notice). */
  saved: () => SavedPageState;
  /** Read the saved list and the recent history (and summarize each entry). */
  refreshSaved: () => Promise<void>;
  /**
   * Save the draft's criteria under `name` (`find.saved.save`). Success is
   * reported only after core confirmed the write; a taken name is refused
   * unless `overwrite`. Resolves whether it was saved. The draft, the search
   * and its results are untouched either way.
   */
  duplicateSaved: (from: string, name: string) => Promise<boolean>;
  saveCurrent: (name: string, overwrite?: boolean) => Promise<boolean>;
  /** Load a saved search into the draft only (`Query::SavedSearch`); never starts a search. */
  loadSaved: (name: string) => Promise<boolean>;
  /** Load a recent search into the draft only (`Query::RecentSearch`); never starts a search. */
  loadRecent: (index: number) => Promise<boolean>;
  renameSaved: (name: string, newName: string) => Promise<boolean>;
  /** `find.saved.delete` — a running search is unaffected. */
  deleteSaved: (name: string) => Promise<boolean>;
  /** `find.recent.clear`. */
  clearRecent: () => Promise<boolean>;
  /** Turn recording of recent searches on or off (off also forgets the history). */
  setRecording: (enabled: boolean) => Promise<boolean>;
  /** Draft back to the defaults (the folder a pane scope resolves against kept); results untouched. */
  resetCriteria: (root?: string) => void;
  /**
   * Be told after every state change — including each background poll
   * application. The overlay renders from `snapshot()` behind a manual
   * tick; without this the 250 ms poll loop updated state invisibly, so a
   * long search froze at its first window (no scanned progress, and the
   * Start/Stop button kept saying Stop after completion until any click
   * happened to repaint). Returns the unsubscribe.
   */
  subscribe: (listener: () => void) => () => void;
  setForm: (partial: Partial<FindFormState>) => void;
  loadIndexDefault: () => Promise<void>;
  indexDefault: () => FindIndexSetting;
  indexStatus: (roots: FindRoot[]) => Promise<FindIndexStatus>;
  searchFolders: () => Promise<void>;
  /** Load the File type choices from core's extension-group table. */
  loadExtensionGroups: () => Promise<void>;
  /** Read how many entries the active tab has selected (Selected folders scope). */
  loadSelection: (tab: number) => Promise<void>;
  prefillRoot: (root: string) => void;
  /**
   * Add a folder to the custom list: a pane's folder, or (null) the text in
   * Search in. True when added; refused with the reason on the Search in
   * field (limit, `.`/`..`, not a full path) and the draft untouched.
   */
  addRoot: (entry: FindPaneFolder | null) => boolean;
  /** Drop one folder from the custom list. */
  removeRoot: (index: number) => void;
  setAdvancedOpen: (open: boolean) => void;
  setOpen: (open: boolean) => void;
  /** Dispatch `find.start` from the form, fetch the first window, then poll. */
  start: (indexOverride?: FindIndexMode) => Promise<void>;
  /**
   * Dispatch `find.stop` — halt the walk, keep results queryable — then
   * observe it: the result window while the dialog is open, the rows-free
   * status alone while it is hidden. Resolves whether core accepted the
   * stop; a refusal is recorded in `actionError` and the walk is still
   * observed.
   */
  stop: () => Promise<boolean>;
  /** Re-read the current window (after a failed refresh); polls again while running. */
  refresh: () => Promise<void>;
  /** Start the submitted search again (a failed search's Retry) — not the draft. */
  retry: () => Promise<void>;
  /** Load one page of skipped-entry details from `offset` (appends after the first). */
  loadSkipped: (offset: number) => Promise<void>;
  /** Re-query / resume polling for a live session without re-dispatching start. */
  resume: () => Promise<void>;
  /**
   * Read the page at `offset` of the view on screen (named by its
   * generation); if core's view has moved on, the current view is read at
   * the same place instead — never a page of one view beside another's.
   */
  page: (offset: number) => Promise<void>;
  stopPolling: () => void;
  /**
   * Core notified that `session` landed hits or settled (`Event::FindUpdated`).
   * Triggers an immediate single-flight refresh (or one trailing refresh if a
   * read is already in flight) instead of waiting for the fallback poll timer.
   */
  onFindUpdated: (session: number) => void;
  /** Dispatch `find.cancel` and stop polling. */
  cancel: () => Promise<void>;
  /**
   * Discard search: dispatch `find.cancel`, which removes the workspace
   * search and every pane's fed results. Only once core accepted it are the
   * results dropped and `discarded` set (the draft is kept); a refusal keeps
   * everything, records `actionError` and keeps observing. Resolves whether
   * it was discarded.
   */
  discard: () => Promise<boolean>;
  /** Move the result cursor to a hit (`find.set_cursor {session, hit}`). */
  setCursor: (hit: number) => Promise<void>;
  /**
   * Dispatch `find.jump {session, hit}` for a hit by its stable id.
   * Resolves whether core accepted it; a refusal is recorded in
   * `actionError` and the search is still observed.
   */
  jump: (hit: number) => Promise<boolean>;
  /** Dispatch `find.feed_to_listbox`; resolves and records like {@link jump}. */
  feedToListbox: () => Promise<boolean>;
}

/** Empty form with an optional root prefill (Alt+F7 active-pane path). */
export function defaultFindForm(root = ""): FindFormState {
  return {
    name: "",
    content: "",
    scope: "current_pane",
    root,
    fileTypes: [],
    matchCase: false,
    regex: false,
    wholeWords: false,
    target: "all",
    sizeMin: "",
    sizeMax: "",
    modified: "",
    maxDepth: "",
    searchArchives: false,
    skipGitIgnored: false,
    maxArchiveDepth: "",
    nameMode: "text",
    nameTarget: "name",
    contentMatchCase: null,
    contentMode: "contains",
    hidden: "include",
    excludeFiles: "",
    excludeFolders: "",
    modifiedAmount: "",
    modifiedUnit: "days",
    modifiedFrom: "",
    modifiedTo: "",
    modifiedTimezone: "local",
    roots: [],
  };
}

/**
 * Parse one size-bound input into bytes.
 *
 * Returns `null` for an empty/blank field (no bound), the byte count for a
 * valid bound, and `undefined` for malformed input — three outcomes, so
 * "absent" and "invalid" never collapse into each other. Grammar: an
 * integer, optional whitespace, and an optional case-insensitive `K`/`M`/`G`
 * suffix (a trailing `B` — "10MB" — is tolerated); binary multiples, so
 * `500K` is 512000 bytes.
 */
export function parseSizeInput(raw: string): number | null | undefined {
  const text = raw.trim();
  if (text === "") return null;
  const match = /^(\d+)\s*([KMGT]?)B?$/i.exec(text);
  if (!match) return undefined;
  const suffix = (match[2] ?? "").toUpperCase();
  const multiplier =
    suffix === "K"
      ? 1024
      : suffix === "M"
        ? 1024 ** 2
        : suffix === "G"
          ? 1024 ** 3
          : suffix === "T"
            ? 1024 ** 4
            : 1;
  return Number(match[1]) * multiplier;
}

/** Largest `max_depth` the wire accepts (`u32`). */
const MAX_DEPTH_LIMIT = 4294967295;

/** Default and maximum nested archive depth (`quickthorn_api::FIND_ARCHIVE_DEPTH_*`). */
export const FIND_ARCHIVE_DEPTH_DEFAULT = 2;
export const FIND_ARCHIVE_DEPTH_MAX = 8;

/** Most folders one search covers (`quickthorn_api::FIND_MAX_ROOTS`; `findLocations.test.ts` reads the Rust constant). */
export const FIND_MAX_ROOTS = 16;

/** Longest root path in UTF-8 bytes (`quickthorn_api::FIND_ROOT_PATH_MAX_BYTES`, kept in step by test). */
export const FIND_ROOT_PATH_MAX_BYTES = 4096;

function rootLimitMessage(): string {
  return `A search can cover at most ${FIND_MAX_ROOTS} folders`;
}

/**
 * Why `path` cannot be a search folder, or null. Core refuses the same
 * things on `roots[i].path` (an absolute virtual path, no `.` / `..`
 * segments, bounded length); saying so before anything is sent keeps the
 * reason next to the row.
 */
export function validateRootPath(path: string, aliasPaths?: ReadonlySet<string>): string | null {
  if (aliasPaths?.has(path)) return null;
  const typed = path.trim();
  const text = logicalPath(typed);
  if (text === "") return "Enter a folder to add";
  if (text.includes("\u0000")) return "The path contains an invalid character";
  if (new TextEncoder().encode(text).length > FIND_ROOT_PATH_MAX_BYTES) {
    return `The path is too long (at most ${FIND_ROOT_PATH_MAX_BYTES} bytes)`;
  }
  if (!text.startsWith("/")) {
    return pathHost() === "windows"
      ? `“${typed}” is not a full path — it must begin with a drive, like C:\\Users\\me`
      : `“${typed}” is not a full path — it must begin with /`;
  }
  if (text.split("/").some((segment) => segment === "." || segment === "..")) {
    return "A folder path cannot contain . or .. segments";
  }
  return null;
}

/** The canonical form core reads a path as: doubled and trailing slashes gone. */
function normalizeRootPath(path: string): string {
  // A native Windows path typed or shown in the field is the same folder.
  const text = logicalPath(path.trim());
  if (!text.startsWith("/")) return text;
  return `/${text.split("/").filter((part) => part !== "").join("/")}`;
}

/** A folder to add to the custom list — a pane's, with the identity its route carries. */
export interface FindPaneFolder {
  path: string;
  remote?: RemoteRouteIdentity | null;
}

/** What adding or removing a list folder changes in the draft. */
export interface RootsEdit {
  scope: "custom";
  root: string;
  roots: FindFormRoot[];
}

/**
 * The draft after adding a folder to the custom list: `entry` (a pane's
 * folder), or — null — the text typed in Search in, which then empties for
 * the next one. The single folder already in Search in joins the list first,
 * so adding a pane's folder never loses it. Refused (`error`) past the
 * limit or for a path core would refuse; repeats are allowed (and flagged by
 * {@link rootNotes}) because core searches a repeated folder once.
 */
export function withRootAdded(
  form: FindFormState,
  entry: FindPaneFolder | null,
  aliasPaths?: ReadonlySet<string>,
): RootsEdit | { error: string } {
  const typed = entry == null;
  const problem = validateRootPath(typed ? form.root : entry.path, aliasPaths);
  if (problem != null) return { error: problem };
  let base = form.roots;
  if (base.length === 0 && !typed && form.scope === "custom" && form.root.trim() !== "") {
    const single = validateRootPath(form.root, aliasPaths);
    if (single != null) return { error: single };
    base = [{ path: aliasPaths?.has(form.root) ? form.root : normalizeRootPath(form.root), unavailable: false }];
  }
  if (base.length >= FIND_MAX_ROOTS) return { error: rootLimitMessage() };
  const added: FindFormRoot = {
    path: typed && aliasPaths?.has(form.root) ? form.root : normalizeRootPath(typed ? form.root : entry.path),
    ...(entry?.remote != null ? { remote: entry.remote } : {}),
    unavailable: false,
  };
  return {
    scope: "custom",
    root: typed || form.roots.length === 0 ? "" : form.root,
    roots: [...base, added],
  };
}

/** The draft after removing the list folder at `index`. */
export function withRootRemoved(form: FindFormState, index: number): RootsEdit {
  return {
    scope: "custom",
    root: form.root,
    roots: form.roots.filter((_, at) => at !== index),
  };
}

/**
 * A folder path as its own name plus where it lives — the name is what tells
 * listed folders apart in a narrow column, so it is shown first and whole
 * while the parent path gives way.
 */
export function rootParts(path: string): { name: string; parent: string } {
  const name = pathSegments(path).at(-1);
  if (name == null) return { name: path, parent: "" };
  const stripped = path.replace(/[/\\]+$/, "");
  const parent = stripped.slice(0, stripped.length - name.length).replace(/[/\\]+$/, "");
  return { name, parent: parent === "" ? "/" : parent };
}

function pathSegments(path: string): string[] {
  return path.split(/[/\\]+/).filter((part) => part !== "");
}

/**
 * A short note per listed folder that is a repeat of an earlier one, or lies
 * inside another listed folder (compared by whole path segments, so
 * `/ab` is not inside `/a`); null when the folder stands on its own. Core
 * searches such places once — the note tells the user why nothing more turns up.
 */
export function rootNotes(roots: readonly FindFormRoot[]): (string | null)[] {
  const segments = roots.map((root) => pathSegments(root.path));
  const isPrefix = (outer: string[], inner: string[]) =>
    outer.length <= inner.length && outer.every((part, at) => part === inner[at]);
  return roots.map((_, index) => {
    const mine = segments[index]!;
    const repeat = segments.findIndex((other, at) => at < index && isPrefix(other, mine) && other.length === mine.length);
    if (repeat >= 0) return "already listed above";
    const container = segments.findIndex(
      (other, at) => at !== index && other.length < mine.length && isPrefix(other, mine),
    );
    return container >= 0 ? `searched once — inside ${roots[container]!.path}` : null;
  });
}

/**
 * The first malformed criterion, in page order — Search's fields before
 * Advanced's, so the error that is revealed is the one nearest the user —
 * or null. Nothing is dispatched while this reports a problem.
 */
export function validateFindForm(
  form: FindFormState,
  context: { selectedCount?: number | null; aliasPaths?: ReadonlySet<string> } = {},
): { field: FindField; message: string; rootIndex?: number } | null {
  const depthText = form.maxDepth.trim();
  if (depthText !== "") {
    const depth = Number(depthText);
    if (!Number.isInteger(depth) || depth < 0 || depth > MAX_DEPTH_LIMIT) {
      return { field: "maxDepth", message: `Invalid max depth: ${form.maxDepth}` };
    }
  }
  const archiveDepthText = form.maxArchiveDepth.trim();
  if (archiveDepthText !== "") {
    const archiveDepth = Number(archiveDepthText);
    if (!Number.isInteger(archiveDepth) || archiveDepth < 1 || archiveDepth > FIND_ARCHIVE_DEPTH_MAX) {
      return {
        field: "maxArchiveDepth",
        message: `Archive depth must be between 1 and ${FIND_ARCHIVE_DEPTH_MAX}`,
      };
    }
  }
  if (form.scope === "custom" && form.roots.length === 0 && form.root.trim() === "") {
    return { field: "root", message: "Enter a folder to search in" };
  }
  if (form.scope === "custom" && form.roots.length > 0) {
    // A list is the search's location: text left beside it is refused, not
    // silently ignored, and every listed folder must be one core can take.
    if (form.roots.length > FIND_MAX_ROOTS) {
      return { field: "root", message: rootLimitMessage() };
    }
    if (form.root.trim() !== "") {
      return {
        field: "root",
        message: `“${form.root.trim()}” is typed in Search in but not on the list — add it, or clear the field`,
      };
    }
    for (const [rootIndex, root] of form.roots.entries()) {
      // A remote folder's path is core's or a saved identity's, not typed.
      if (root.remote != null) continue;
      const problem = validateRootPath(root.path, context.aliasPaths);
      if (problem != null) return { field: "root", message: problem, rootIndex };
    }
  }
  if (form.scope === "selected_folders" && context.selectedCount === 0) {
    return { field: "scope", message: "No folders are selected in the active pane" };
  }
  const sizeMin = parseSizeInput(form.sizeMin);
  if (sizeMin === undefined) {
    return { field: "sizeMin", message: `Invalid minimum size: ${form.sizeMin}` };
  }
  const sizeMax = parseSizeInput(form.sizeMax);
  if (sizeMax === undefined) {
    return { field: "sizeMax", message: `Invalid maximum size: ${form.sizeMax}` };
  }
  // Core takes reversed bounds as "matches nothing"; a dialog user almost
  // certainly swapped them, so the bound is named instead of searched.
  if (sizeMin != null && sizeMax != null && sizeMin > sizeMax) {
    return { field: "sizeMax", message: "Maximum size is smaller than the minimum" };
  }
  const modified = validateModified(form);
  if (modified != null) return modified;
  for (const [field, noun] of [
    ["excludeFiles", "file"],
    ["excludeFolders", "folder"],
  ] as const) {
    const pathShaped = splitPatterns(form[field]).find((part) => /[/\\]/.test(part));
    if (pathShaped != null) {
      return { field, message: `Use ${noun} names, not paths: ${pathShaped}` };
    }
  }
  return null;
}

function validateModified(form: FindFormState): { field: FindField; message: string } | null {
  if (form.modified === "within" || form.modified === "older_than") {
    const text = form.modifiedAmount.trim();
    const amount = Number(text);
    if (text === "" || !Number.isInteger(amount) || amount < 1 || amount > FIND_AGE_MAX_AMOUNT) {
      return {
        field: "modifiedAmount",
        message: `Enter a whole number from 1 to ${FIND_AGE_MAX_AMOUNT}`,
      };
    }
  }
  if (form.modified === "range") {
    const from = form.modifiedFrom.trim();
    const to = form.modifiedTo.trim();
    if (from === "" && to === "") {
      return { field: "modifiedFrom", message: "Enter a start or an end date" };
    }
    if (from !== "" && !isCalendarDay(from)) {
      return { field: "modifiedFrom", message: "Enter a real date (YYYY-MM-DD)" };
    }
    if (to !== "" && !isCalendarDay(to)) {
      return { field: "modifiedTo", message: "Enter a real date (YYYY-MM-DD)" };
    }
    // Same-width ISO days compare as strings.
    if (from !== "" && to !== "" && to < from) {
      return { field: "modifiedTo", message: "End date is before the start date" };
    }
  }
  return null;
}

/** A real `YYYY-MM-DD` calendar day (no 30 February). */
function isCalendarDay(text: string): boolean {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(text);
  if (match == null) return false;
  const [year, month, day] = [Number(match[1]), Number(match[2]), Number(match[3])];
  const date = new Date(Date.UTC(year, month - 1, day));
  return (
    date.getUTCFullYear() === year && date.getUTCMonth() === month - 1 && date.getUTCDate() === day
  );
}

/** A `;`-separated pattern list, trimmed, without empty parts. */
function splitPatterns(text: string): string[] {
  return text
    .split(";")
    .map((part) => part.trim())
    .filter((part) => part !== "");
}

/**
 * Add the common-project folders to a folder-exclusion list, keeping what is
 * there and never repeating a name — the preset fills the field visibly.
 */
export function withCommonProjectExclusions(current: string): string {
  const parts = splitPatterns(current);
  for (const name of COMMON_PROJECT_EXCLUDED_FOLDERS) {
    if (!parts.includes(name)) parts.push(name);
  }
  return parts.join("; ");
}

/** The name mode the draft actually asks for (the legacy flag wins). */
function effectiveNameMode(form: FindFormState): FindNameMode {
  return form.regex ? "regex" : form.nameMode;
}

/** `2 weeks`, `1 day`. */
function ageText(amount: number | string, unit: FindAgeUnit): string {
  const singular = unit.slice(0, -1);
  return `${amount} ${Number(amount) === 1 ? singular : unit}`;
}

const NAME_MODE_LABEL: Partial<Record<FindNameMode, string>> = {
  wildcard: "Wildcards",
  exact: "Exact name",
  regex: "Regex name",
};

const CONTENT_MODE_LABEL: Partial<Record<FindContentMode, string>> = {
  not_contains: "Content: does not contain",
  regex: "Content regex",
};

const TARGET_LABEL: Partial<Record<FindTarget, string>> = {
  files: "Files only",
  dirs: "Folders only",
};

function modifiedLabel(modified: FindModified): string {
  switch (modified.kind) {
    case "within":
      return `Within ${ageText(modified.amount, modified.unit)}`;
    case "older_than":
      return `Older than ${ageText(modified.amount, modified.unit)}`;
    case "range":
      if (modified.from != null && modified.to != null) return `${modified.from} – ${modified.to}`;
      return modified.from != null ? `Since ${modified.from}` : `Until ${modified.to ?? ""}`;
  }
}

/** The draft's `modified` choice as the typed criterion (null: none or a preset). */
function draftModified(form: FindFormState): FindModified | null {
  if (form.modified === "within" || form.modified === "older_than") {
    return { kind: form.modified, amount: Number(form.modifiedAmount.trim()), unit: form.modifiedUnit };
  }
  if (form.modified === "range") {
    const range: FindModified = { kind: "range", timezone: form.modifiedTimezone || "local" };
    if (form.modifiedFrom.trim() !== "") range.from = form.modifiedFrom.trim();
    if (form.modifiedTo.trim() !== "") range.to = form.modifiedTo.trim();
    return range;
  }
  return null;
}

/**
 * Active options on the Advanced page, one short label each, in page order —
 * what the Search page shows so off-page criteria are never invisible, and
 * what {@link advancedOptionCount} counts. The everyday Search fields (name,
 * content, scope, maximum depth, location, file type) never appear: they are
 * already on screen beside the results.
 */
export function advancedSummary(form: FindFormState): string[] {
  const out: string[] = [];
  const nameMode = NAME_MODE_LABEL[effectiveNameMode(form)];
  if (nameMode != null) out.push(nameMode);
  if (form.nameTarget === "relative_path") out.push("Match relative path");
  if (form.matchCase) out.push("Name case");
  const contentMode = CONTENT_MODE_LABEL[form.contentMode];
  if (contentMode != null) out.push(contentMode);
  if (form.contentMatchCase === true) out.push("Content case");
  if (form.wholeWords) out.push("Whole words");
  const target = TARGET_LABEL[form.target];
  if (target != null) out.push(target);
  if (form.sizeMin.trim() !== "") out.push(`≥ ${form.sizeMin.trim()}`);
  if (form.sizeMax.trim() !== "") out.push(`≤ ${form.sizeMax.trim()}`);
  const preset = MODIFIED_PRESETS[form.modified];
  if (preset != null) out.push(preset);
  if (form.modified === "within" || form.modified === "older_than") {
    // The raw amount, so an unfinished age reads as typed (never "NaN").
    const age = ageText(form.modifiedAmount.trim() || "…", form.modifiedUnit);
    out.push(form.modified === "within" ? `Within ${age}` : `Older than ${age}`);
  }
  if (form.modified === "range") out.push(modifiedLabel(draftModified(form)!));
  if (form.hidden === "exclude") out.push("No hidden");
  if (form.searchArchives) {
    const archiveDepth = form.maxArchiveDepth.trim();
    out.push(
      archiveDepth !== "" && archiveDepth !== String(FIND_ARCHIVE_DEPTH_DEFAULT)
        ? `Search archives (depth ${archiveDepth})`
        : "Search archives",
    );
  }
  if (form.skipGitIgnored) out.push("Skip Git-ignored entries");
  const files = splitPatterns(form.excludeFiles);
  if (files.length > 0) out.push(`Skip files: ${files.join("; ")}`);
  const folders = splitPatterns(form.excludeFolders);
  if (folders.length > 0) out.push(`Skip folders: ${folders.join("; ")}`);
  return out;
}

/**
 * Active options on the Advanced page — what its tab label counts (see
 * {@link advancedSummary}). Maximum depth is an everyday field: never counted.
 */
export function advancedOptionCount(form: FindFormState): number {
  return advancedSummary(form).length;
}

/** `“text”`, marked when core kept only a prefix of it. */
function quoted(text: { text: string; truncated: boolean }): string {
  return `“${text.text}${text.truncated ? "…" : ""}”`;
}

/**
 * What the SUBMITTED search looked for, one short label per criterion that
 * narrowed it, from the query core recorded at `find.start` — never from the
 * (possibly edited, unsent) draft. The name pattern comes first; an empty
 * one is "Any name". Locations are {@link submittedLocations}.
 */
export function submittedSummary(query: FindQueryInfo): string[] {
  const out: string[] = [query.name.text === "" ? "Any name" : quoted(query.name)];
  const content = query.content ?? null;
  if (content != null && content.text !== "") {
    const mode = query.content_mode ?? "contains";
    out.push(
      mode === "not_contains"
        ? `without ${quoted(content)}`
        : mode === "regex"
          ? `content regex ${quoted(content)}`
          : `containing ${quoted(content)}`,
    );
    if (query.content_match_case ?? query.match_case) out.push("Content case");
    if (query.content_whole_word ?? query.whole_words) out.push("Whole words");
  }
  const nameMode = NAME_MODE_LABEL[query.name_mode ?? (query.regex ? "regex" : "text")];
  if (nameMode != null) out.push(nameMode);
  if (query.name_target === "relative_path") out.push("Match relative path");
  if (query.name_match_case ?? query.match_case) out.push("Name case");
  const target = TARGET_LABEL[query.target];
  if (target != null) out.push(target);
  if (query.size_min != null) out.push(`≥ ${formatBytes(query.size_min)}`);
  if (query.size_max != null) out.push(`≤ ${formatBytes(query.size_max)}`);
  const modified =
    query.modified ??
    (query.modified_within_days != null
      ? ({ kind: "within", amount: query.modified_within_days, unit: "days" } as const)
      : null);
  if (modified != null) out.push(modifiedLabel(modified));
  if (query.hidden === "exclude") out.push("No hidden");
  if (query.search_archives) {
    out.push("Search archives");
    if (query.max_archive_depth != null && query.max_archive_depth !== FIND_ARCHIVE_DEPTH_DEFAULT) {
      out.push(`Archive depth ${query.max_archive_depth}`);
    }
  }
  if (query.skip_git_ignored) out.push("Skip Git-ignored entries");
  if ((query.exclude_files ?? []).length > 0) out.push(`Skip files: ${query.exclude_files!.join("; ")}`);
  if ((query.exclude_folders ?? []).length > 0) {
    out.push(`Skip folders: ${query.exclude_folders!.join("; ")}`);
  }
  if ((query.extension_groups ?? []).length > 0) out.push(`Types: ${query.extension_groups!.join(", ")}`);
  if (query.max_depth != null) out.push(`Depth ${query.max_depth}`);
  return out;
}

/** One searched folder as the results header names it. */
export interface SubmittedLocation {
  /** Readable identity: the path for a local folder, the location for a remote one. */
  label: string;
  /** The actual path core searched — for inspection and copying. */
  path: string;
  remote: boolean;
}

function lastSegment(path: string): string {
  return path.split(/[/\\]+/).filter((part) => part !== "").at(-1) ?? "";
}

/**
 * The folders the SUBMITTED search covered, as core resolved them. A remote
 * root reads as its location (protocol, endpoint, trailing folder — the
 * route identity core recorded), never a URI rebuilt from a mount path; its
 * actual path stays available. A local root is its own path.
 */
export function submittedLocations(query: FindQueryInfo): SubmittedLocation[] {
  const roots = (query.roots ?? []).length > 0 ? query.roots! : [{ path: query.root }];
  return roots.map((root) => {
    const remote = "remote" in root ? (root.remote ?? null) : null;
    return {
      label: rootLabel({ path: root.path.text, remote }),
      path: displayPath(root.path.text),
      remote: remote != null,
    };
  });
}

/**
 * How a folder reads to people: its path when local, its location (protocol,
 * endpoint, trailing folder — the identity core recorded) when remote. The
 * real path stays for inspection and copying.
 */
export function rootLabel(root: { path: string; remote?: RemoteRouteIdentity | null }): string {
  if (root.remote == null) return displayPath(root.path);
  const folder = lastSegment(root.remote.relative_path);
  const parts = [remoteProtocolLabel(root.remote), remoteEndpointLabel(root.remote)];
  if (folder !== "") parts.push(folder);
  return parts.join(" · ");
}

/**
 * A listed folder as its row shows it: the folder itself first (whole), then
 * where it is — the parent path, or a remote root's protocol and endpoint —
 * which is the part that gives way. {@link rootLabel} is the whole label.
 */
export function rootLabelParts(root: { path: string; remote?: RemoteRouteIdentity | null }): {
  name: string;
  parent: string;
} {
  if (root.remote == null) {
    const parts = rootParts(root.path);
    return { name: parts.name, parent: displayPath(parts.parent) };
  }
  const where = `${remoteProtocolLabel(root.remote)} · ${remoteEndpointLabel(root.remote)}`;
  const folder = lastSegment(root.remote.relative_path);
  return folder === "" ? { name: where, parent: "" } : { name: folder, parent: where };
}

/**
 * The searched places in one compact phrase for the results header — a single
 * folder by name, a custom search as "3 folders", a pane scope by its name —
 * with every real path as the tooltip. From the SUBMITTED query only.
 */
export function locationsSummary(query: FindQueryInfo): { text: string; title: string; count: number } {
  const locations = submittedLocations(query);
  const count = locations.length;
  const title = locations.map((location) => location.path).join("\n");
  if (query.scope === "both_panes") return { text: "Both pane folders", title, count };
  if (query.scope === "selected_folders") {
    return { text: `${count} selected folder${count === 1 ? "" : "s"}`, title, count };
  }
  return { text: count === 1 ? locations[0]!.label : `${count} folders`, title, count };
}

/** What the File type field shows: Any type, the label(s), or a count from three. */
export function fileTypeSummary(fileTypes: readonly string[], groups: readonly FindExtensionGroup[]): string {
  if (fileTypes.length === 0) return "Any type";
  if (fileTypes.length > 2) return `${fileTypes.length} types`;
  return fileTypes.map((id) => groups.find((group) => group.id === id)?.label ?? id).join(", ");
}

/**
 * What Show in pane (`find.feed_to_listbox`) does, for its tooltip and
 * accessible description: it feeds every collected match — the whole session,
 * not just the rows listed here or a narrowed view — and what the fed pane
 * offers there (UX-10: sort, marks and batch file operations).
 */
export function showInPaneDescription(total: number): string {
  if (total <= 0) return "There are no collected matches to show in the pane yet.";
  const which = total === 1 ? "the 1 collected match" : `all ${total} collected matches`;
  return (
    `Shows ${which} in the active pane, not only the rows listed here. ` +
    "You can sort and mark them there, then copy, move, delete or pack the marked files."
  );
}

/** A pane's folder for the custom list — its active tab's file route, else null. */
export function findPaneFolder(workspace: WorkspaceSnapshot, side: "left" | "right"): FindPaneFolder | null {
  const column = side === "left" ? workspace.left : workspace.right;
  const route = column.tabs.find((tab) => tab.tab === column.active_tab)?.route;
  if (route == null) return null;
  if (route.kind === "git_revision") return { path: route.path };
  if (route.kind !== "file") return null;
  return route.remote != null ? { path: route.path, remote: route.remote } : { path: route.path };
}

/**
 * Marshal the form into `find.start` args, omitting every default so the
 * wire only carries what the user actually narrowed (no `match_case:false`).
 * The legacy flags keep their meaning (`match_case` = name and content case,
 * `regex` = regex names, `whole_words`, `modified_within_days` presets);
 * the typed criteria go under their own arguments (`name_mode`,
 * `name_target`, per-field case when the two differ, `content_mode` — only
 * with content text —, `modified`, `hidden`, `exclude_files` /
 * `exclude_folders`), so no contradicting pair core refuses is ever sent.
 *
 * The location: a pane scope (`both_panes`, `selected_folders`) is sent as
 * `scope` and resolved by core at submission; the current folder and one
 * typed location are sent as the one `root` in the Search in field (the
 * current folder's is the active pane's path, prefilled); a custom list is
 * sent as `scope: custom` with its `roots`, in order. File types are their
 * extension groups.
 *
 * Malformed size/depth input short-circuits to an error string the caller
 * surfaces inline — no dispatch leaves the shell with half-parsed criteria.
 */
export function buildFindStartArgs(
  form: FindFormState,
  aliasPaths?: ReadonlySet<string>,
): { args: Record<string, unknown> } | { error: string } {
  const invalid = validateFindForm(form, { aliasPaths });
  if (invalid != null) {
    return { error: invalid.message };
  }
  const args: Record<string, unknown> = { name: form.name };
  if (form.index != null) args.index = form.index;
  const hasContent = form.content !== "";
  if (hasContent) {
    args.content = form.content;
  }
  if (form.scope === "both_panes" || form.scope === "selected_folders") {
    args.scope = form.scope;
  } else if (form.scope === "custom" && form.roots.length > 0) {
    // Loaded folders go back exactly as they were saved — a remote one with
    // its identity, never re-derived from its display path.
    args.scope = "custom";
    args.roots = form.roots.map((root) =>
      root.remote != null ? { path: root.path, remote: root.remote } : { path: root.path },
    );
  } else if (form.root !== "") {
    // Search in shows a native path on Windows; core reads the logical one.
    args.root = aliasPaths?.has(form.root) ? form.root : logicalPath(form.root);
  }
  // Case: the legacy shared `match_case` whenever it says what the draft
  // means (no content override, no content, or both cases agree); otherwise
  // the per-field flags — never `match_case` beside a contradicting `false`,
  // which core refuses.
  const contentCase = form.contentMatchCase ?? form.matchCase;
  if (form.contentMatchCase == null || !hasContent || contentCase === form.matchCase) {
    if (form.matchCase) args.match_case = true;
  } else {
    if (form.matchCase) args.name_match_case = true;
    if (contentCase) args.content_match_case = true;
  }
  const nameMode = effectiveNameMode(form);
  if (nameMode === "regex") {
    args.regex = true;
  } else if (nameMode !== "text") {
    args.name_mode = nameMode;
  }
  if (form.nameTarget !== "name") {
    args.name_target = form.nameTarget;
  }
  if (form.wholeWords) {
    args.whole_words = true;
  }
  // Content options mean nothing without content text (core refuses them).
  if (hasContent && form.contentMode !== "contains") {
    args.content_mode = form.contentMode;
  }
  if (form.target !== "all") {
    args.target = form.target;
  }
  const sizeMin = parseSizeInput(form.sizeMin);
  if (sizeMin != null) {
    args.size_min = sizeMin;
  }
  const sizeMax = parseSizeInput(form.sizeMax);
  if (sizeMax != null) {
    args.size_max = sizeMax;
  }
  if (MODIFIED_PRESETS[form.modified] != null) {
    args.modified_within_days = Number(form.modified);
  }
  const modified = draftModified(form);
  if (modified != null) {
    args.modified = modified;
  }
  const depthText = form.maxDepth.trim();
  if (depthText !== "") {
    args.max_depth = Number(depthText);
  }
  if (form.searchArchives) {
    args.search_archives = true;
  }
  if (form.skipGitIgnored) args.skip_git_ignored = true;
  const archiveDepthText = form.maxArchiveDepth.trim();
  if (archiveDepthText !== "") {
    args.max_archive_depth = Number(archiveDepthText);
  }
  const fileTypes = [...new Set(form.fileTypes)];
  if (fileTypes.length > 0) {
    args.extension_groups = fileTypes;
  }
  if (form.hidden !== "include") {
    args.hidden = form.hidden;
  }
  const excludeFiles = splitPatterns(form.excludeFiles);
  if (excludeFiles.length > 0) {
    args.exclude_files = excludeFiles;
  }
  const excludeFolders = splitPatterns(form.excludeFolders);
  if (excludeFolders.length > 0) {
    args.exclude_folders = excludeFolders;
  }
  return { args };
}

/**
 * Where a find stands, as the dialog presents it — one state per
 * observation, derived from core's authoritative `outcome` and `coverage`,
 * never from the legacy `complete` flag alone:
 *
 * - `ready` — nothing searched yet; `starting` — `find.start` in flight;
 * - `searching` — the walk runs (`outcome: running`);
 * - `stopped` — `find.stop` ended it: partial results;
 * - `complete` — exhausted AND every root/entry covered;
 * - `incomplete` — exhausted, but something could not be searched
 *   (`coverage.complete === false`: counts by reason, paged details);
 * - `finished` — ended, but core did not say how (`unknown` outcome) or
 *   reported no coverage (an older core): never claimed complete;
 * - `empty` — exhausted with no match;
 * - `failed` — the search itself failed (cause in `error`);
 * - `stale` — a refresh of prior results failed: they stay, labelled;
 * - `error` — no results to show and the last request failed.
 *
 * A refusal about one criterion (`errorField`) is that field's; the results
 * keep their own state.
 */
export type FindViewState =
  | "ready"
  | "starting"
  | "searching"
  | "stopped"
  | "complete"
  | "incomplete"
  | "finished"
  | "empty"
  | "failed"
  | "stale"
  | "error";

export function findViewState(
  snap: Pick<
    FindSnapshot,
    | "failed"
    | "stale"
    | "error"
    | "errorField"
    | "loading"
    | "phase"
    | "session"
    | "polling"
    | "complete"
    | "outcome"
    | "coverage"
    | "total"
  >,
): FindViewState {
  if (snap.failed) return "failed";
  if (snap.stale) return "stale";
  if (snap.loading && snap.phase == null) return "starting";
  if (snap.session == null) {
    return snap.error != null && snap.errorField == null ? "error" : "ready";
  }
  if (snap.outcome === "running" || !snap.complete) return "searching";
  if (snap.outcome === "stopped") return "stopped";
  if (snap.outcome !== "exhausted" || hasIndexResults(snap.coverage)) return "finished";
  if (snap.total === 0) return "empty";
  if (snap.coverage == null) return "finished";
  return snap.coverage.complete === true ? "complete" : "incomplete";
}

const fileCount = new Intl.NumberFormat();

function searchDuration(ms: number): string {
  if (ms < 1000) return ms === 0 ? "<1 ms" : ms + " ms";
  if (ms < 60000) return Math.floor(ms / 100) / 10 + "s";
  const seconds = Math.floor(ms / 1000);
  const two = (n: number) => String(n).padStart(2, "0");
  if (seconds < 3600) return Math.floor(seconds / 60) + "m " + two(seconds % 60) + "s";
  return Math.floor(seconds / 3600) + "h " + two(Math.floor(seconds / 60) % 60) + "m " + two(seconds % 60) + "s";
}

/** The candidate set can grow until every folder has been listed. */
export function findWorkLabel(progress: FindSnapshot["progress"]): string {
  const work = progress?.content;
  if (!work || !work.discovered) return "Finding files…";
  const { processed, discovered, discovery_complete: final } = work;
  const count = fileCount.format(processed) + " of " + fileCount.format(discovered);
  const unit = discovered === 1 ? " file" : " files";
  let label = "Processed " + count + unit + (final ? "" : " found so far");
  if (final) label += " · " + Math.floor(100 * processed / discovered) + "%";
  // A session average is noisy on startup. Never extrapolate to unseen folders.
  const elapsed = progress.elapsed_ms;
  if (processed >= 10 && elapsed >= 2000 && processed < discovered) {
    const remaining = Math.ceil(elapsed * (discovered - processed) / processed / 1000);
    label += " · ~" + searchDuration(remaining * 1000) + (final ? " left" : " for known files");
  } else if (!final && processed === discovered) {
    label += " · Finding more…";
  }
  return label;
}

/**
 * Honest progress footer copy — the one status line of the dialog. Failed
 * never collapses to "0 hits"; a session that has reported progress always
 * names the scanned count alongside the hit count, and while the walk runs
 * the directory being listed (`current_dir`; null once settled). With an
 * `outcome` observation the wording follows {@link findViewState}: Stopped,
 * Complete only for full coverage, "Finished, some items skipped", "No
 * matches", "Not refreshed" for stale rows — never Complete for an unknown
 * outcome. Callers without an `outcome` (it is omitted, not null) keep the
 * legacy wording from `complete` / `phase`. Pure so vitest can pin it.
 */
export function findFooterLabel(
  snap: Pick<
    FindSnapshot,
    | "failed"
    | "error"
    | "complete"
    | "phase"
    | "total"
    | "scanned"
    | "currentDir"
    | "loading"
    | "polling"
  > &
    Partial<Pick<FindSnapshot, "outcome" | "coverage" | "stale" | "errorField" | "failure" | "progress">>,
): string {
  const time = snap.progress == null ? "" : " · " + searchDuration(snap.progress.elapsed_ms) + (snap.complete ? "" : " elapsed");
  if (snap.failed) {
    // The session's own cause; `error` may since hold a refused request's.
    const cause = snap.failure !== undefined ? snap.failure : snap.error;
    return (cause != null && cause !== "" ? `Failed: ${cause}` : "Failed") + time;
  }
  const hits = `${snap.total} hit${snap.total === 1 ? "" : "s"}`;
  const content = snap.progress?.content;
  const scanned = (content && snap.complete
    ? " · " + fileCount.format(content.processed) + (content.processed === 1 ? " file processed" : " files processed")
    : content ? " · " + fileCount.format(snap.scanned) + " entries visited"
    : " · " + (snap.progress ? fileCount.format(snap.scanned) : snap.scanned) + " scanned") + time;
  if (snap.stale === true) {
    return `Not refreshed · ${hits}${scanned}`;
  }
  // A refusal about one criterion is shown on that field; the status keeps
  // describing the results.
  if (snap.error != null && snap.error !== "" && snap.errorField == null) {
    return snap.error;
  }
  if (snap.loading && snap.phase == null) {
    return "Starting…";
  }
  // Nothing has run yet (fresh panel, no session): an honest idle label,
  // not a "0 hits" that reads like a finished search's result.
  if (
    snap.phase == null
    && !snap.complete
    && !snap.polling
    && !snap.loading
    && snap.total === 0
    && snap.scanned === 0
  ) {
    // A refused Search leaves nothing running: say so, not "Ready".
    return snap.errorField != null ? "Search not started" : "Ready";
  }
  const dir =
    !snap.complete && snap.currentDir != null && snap.currentDir !== ""
      ? ` · ${snap.currentDir}`
      : "";
  if (snap.complete) {
    if (snap.outcome === "complete_from_index" || (hasIndexResults(snap.coverage) && snap.outcome !== "stopped")) {
      return `Index results · ${hits}` + time;
    }
    if (snap.outcome === undefined) return `Complete · ${hits}${scanned}`;
    if (snap.outcome === "stopped") return `Stopped · ${hits}${scanned}`;
    if (snap.outcome !== "exhausted") return `Finished · ${hits}${scanned}`;
    const gaps = snap.coverage != null && snap.coverage.complete !== true;
    if (snap.total === 0) return `No matches${gaps ? ", some items skipped" : ""}${scanned}`;
    if (snap.coverage == null) return `Finished · ${hits}${scanned}`;
    return gaps
      ? `Finished, some items skipped · ${hits}${scanned}`
      : `Complete · ${hits}${scanned}`;
  }
  if (snap.phase === "Slow") {
    return `Slow · ${hits}${scanned}${dir}`;
  }
  if (snap.phase === "Streaming" || snap.polling) {
    return `Searching… ${hits}${scanned}${dir}`;
  }
  if (snap.phase != null) {
    return `${snap.phase} · ${hits}${scanned}${dir}`;
  }
  return hits;
}

const SKIP_REASON_COUNTS: Array<[keyof FindCoverage, string, string]> = [
  ["skipped_unreadable", "unreadable", "unreadable"],
  ["skipped_invalid_encoding", "not UTF-8 text", "not UTF-8 text"],
  ["skipped_binary", "binary", "binary"],
  ["skipped_over_limit", "too large to scan", "too large to scan"],
  ["skipped_online_only", "online only (not downloaded)", "online only (not downloaded)"],
  ["skipped_unknown_metadata", "without a modified time", "without a modified time"],
  ["skipped_listing_failures", "folder could not be listed", "folders could not be listed"],
  ["skipped_archives_encrypted", "encrypted archive", "encrypted archives"],
  ["skipped_archives_corrupt", "corrupt archive", "corrupt archives"],
  ["skipped_archives_truncated", "truncated archive", "truncated archives"],
];

/**
 * What a finished search could not cover, one "N reason" label per non-zero
 * counter (and failed search folders), for the incomplete-coverage line.
 * With the submitted `query`, failed folders are named (coverage roots are
 * in `query.roots` order). Intentional exclusions are never listed: they are
 * not gaps.
 */
export function coverageReasons(coverage: FindCoverage, query: FindQueryInfo | null = null): string[] {
  const out: string[] = [];
  for (const [key, one, many] of SKIP_REASON_COUNTS) {
    const count = (coverage[key] as number | undefined) ?? 0;
    if (count > 0) out.push(`${count} ${count === 1 ? one : many}`);
  }
  const locations = query == null ? [] : submittedLocations(query);
  const roots = coverage.roots ?? [];
  const unavailable = roots.flatMap((root, index) => root.git_ignore === "unavailable"
    ? [locations[index]?.label ?? `Folder ${index + 1}`] : []);
  if (unavailable.length > 0) out.push(`Git ignore rules unavailable (${unavailable.join(", ")})`);
  const failed = roots.flatMap((root, index) => (root.state === "failed" ? [index] : []));
  if (failed.length > 0) {
    const names = failed.flatMap((index) => {
      const location = locations[index];
      return location == null ? [] : [location.remote ? location.label : lastSegment(location.path) || location.path];
    });
    const named = names.length === failed.length ? ` (${names.join(", ")})` : "";
    out.push(`${failed.length} search folder${failed.length === 1 ? "" : "s"} failed${named}`);
  }
  return out;
}

export function gitIgnoreCoverageNotes(coverage: FindCoverage, query: FindQueryInfo | null): string[] {
  const notes: string[] = [];
  const skipped = coverage.skipped_git_ignored ?? 0;
  if (skipped > 0) notes.push(`${skipped} Git-ignored ${skipped === 1 ? "entry" : "entries"} skipped`);
  const locations = query == null ? [] : submittedLocations(query);
  for (const [index, root] of (coverage.roots ?? []).entries()) {
    const reason = {
      applied: null,
      outside_worktree: "outside a Git worktree",
      non_local: "non-local folder",
      unavailable: null,
    }[root.git_ignore ?? "applied"];
    if (reason != null) notes.push(`${locations[index]?.label ?? `Folder ${index + 1}`}: ${reason}`);
  }
  return notes;
}

export function matchPosition(line?: number | null, column?: number | null): string | null {
  return line == null ? null : column == null ? String(line) : `${line}:${column}`;
}

/** How one skipped entry's reason reads in the details list. */
export const SKIP_REASON_LABEL: Record<FindSkipReason, string> = {
  unknown_metadata: "no modified time",
  unreadable: "unreadable",
  invalid_encoding: "not UTF-8 text",
  binary: "binary",
  over_limit: "too large to scan",
  online_only: "online only, not downloaded",
  listing_failed: "could not be listed",
  root_failed: "search folder failed",
  archive_encrypted: "encrypted archive",
  archive_corrupt: "corrupt archive",
  archive_truncated: "archive exceeded limit",
  git_ignore_unavailable: "Git ignore rules unavailable",
};

/**
 * `find.start` arguments that repeat a recorded search exactly — the typed
 * criteria core captured (`FindQueryInfo`, whose field names are
 * `find.start`'s), its resolved folders as `custom` roots with their remote
 * identity — or null when core kept only a prefix of some text, which must
 * not be resubmitted as if it were the original. Legacy arguments are never
 * sent, so nothing can contradict.
 */
export function argsFromQuery(query: FindQueryInfo): Record<string, unknown> | null {
  const roots = (query.roots ?? []).length > 0 ? query.roots! : [{ path: query.root }];
  const texts = [query.name, ...(query.content != null ? [query.content] : []), ...roots.map((r) => r.path)];
  if (texts.some((text) => text.truncated)) return null;
  const args: Record<string, unknown> = {
    name: query.name.text,
    scope: "custom",
    roots: roots.map((root) => {
      const remote = "remote" in root ? root.remote : null;
      return remote != null ? { path: root.path.text, remote } : { path: root.path.text };
    }),
  };
  if (query.index != null) args.index = query.index;
  const nameMode = query.name_mode ?? (query.regex ? "regex" : "text");
  if (nameMode !== "text") args.name_mode = nameMode;
  if (query.name_target != null && query.name_target !== "name") args.name_target = query.name_target;
  if (query.name_match_case ?? query.match_case) args.name_match_case = true;
  const content = query.content ?? null;
  if (content != null && content.text !== "") {
    args.content = content.text;
    if (query.content_mode != null && query.content_mode !== "contains") args.content_mode = query.content_mode;
    if (query.content_match_case ?? query.match_case) args.content_match_case = true;
    if (query.content_whole_word ?? query.whole_words) args.content_whole_word = true;
  }
  if (query.target !== "all") args.target = query.target;
  if (query.size_min != null) args.size_min = query.size_min;
  if (query.size_max != null) args.size_max = query.size_max;
  const modified =
    query.modified ??
    (query.modified_within_days != null
      ? { kind: "within", amount: query.modified_within_days, unit: "days" }
      : null);
  if (modified != null) args.modified = modified;
  if (query.hidden === "exclude") args.hidden = "exclude";
  if ((query.exclude_files ?? []).length > 0) args.exclude_files = [...query.exclude_files!];
  if ((query.exclude_folders ?? []).length > 0) args.exclude_folders = [...query.exclude_folders!];
  if ((query.extension_groups ?? []).length > 0) args.extension_groups = [...query.extension_groups!];
  if (query.max_depth != null) args.max_depth = query.max_depth;
  if (query.search_archives) args.search_archives = true;
  if (query.skip_git_ignored) args.skip_git_ignored = true;
  if (query.max_archive_depth != null && (query.search_archives || query.max_archive_depth !== FIND_ARCHIVE_DEPTH_DEFAULT)) {
    args.max_archive_depth = query.max_archive_depth;
  }
  return args;
}

// --------------------------------------------- saved and recent criteria ---

/** `500K`, `3G`, or plain bytes — the largest exact unit {@link parseSizeInput} reads back. */
function sizeText(bytes: number): string {
  for (const [unit, size] of [
    ["T", 1024 ** 4],
    ["G", 1024 ** 3],
    ["M", 1024 ** 2],
    ["K", 1024],
  ] as const) {
    if (bytes >= size && bytes % size === 0) return `${bytes / size}${unit}`;
  }
  return String(bytes);
}

/**
 * The dialog draft for stored criteria — every field replaced, nothing kept
 * from the draft it replaces except the folder a pane scope resolves
 * against (`root`).
 */
function formOfCriteria(
  criteria: FindCriteriaDraft,
  rootStates: readonly SavedSearchRootState[],
  root: string,
): FindFormState {
  const form = defaultFindForm(root);
  form.name = criteria.name;
  form.content = criteria.content ?? "";
  form.scope = criteria.scope;
  if (criteria.scope === "custom") {
    const roots = criteria.roots ?? [];
    const single = roots[0];
    if (roots.length === 1 && single != null && single.remote == null && rootStates[0] !== "unavailable") {
      form.root = single.path;
    } else {
      form.root = "";
      form.roots = roots.map((entry, index) => ({
        path: entry.path,
        ...(entry.remote != null ? { remote: entry.remote } : {}),
        unavailable: rootStates[index] === "unavailable",
      }));
    }
  }
  form.nameMode = criteria.name_mode;
  form.regex = criteria.name_mode === "regex";
  form.index = criteria.index ?? undefined;
  form.nameTarget = criteria.name_target;
  form.matchCase = criteria.name_match_case;
  form.contentMatchCase = criteria.content_match_case;
  form.contentMode = criteria.content_mode;
  form.wholeWords = criteria.content_whole_word;
  form.target = criteria.target;
  form.sizeMin = criteria.size_min != null ? sizeText(criteria.size_min) : "";
  form.sizeMax = criteria.size_max != null ? sizeText(criteria.size_max) : "";
  const modified = criteria.modified ?? null;
  if (modified != null) {
    if (modified.kind === "range") {
      form.modified = "range";
      form.modifiedFrom = modified.from ?? "";
      form.modifiedTo = modified.to ?? "";
      form.modifiedTimezone = modified.timezone;
    } else {
      form.modified = modified.kind;
      form.modifiedAmount = String(modified.amount);
      form.modifiedUnit = modified.unit;
    }
  }
  form.maxDepth = criteria.max_depth != null ? String(criteria.max_depth) : "";
  form.searchArchives = criteria.search_archives === true;
  form.skipGitIgnored = criteria.skip_git_ignored === true;
  form.maxArchiveDepth =
    criteria.max_archive_depth != null && criteria.max_archive_depth !== FIND_ARCHIVE_DEPTH_DEFAULT
      ? String(criteria.max_archive_depth)
      : "";
  form.fileTypes = [...(criteria.extension_groups ?? [])];
  form.hidden = criteria.hidden;
  form.excludeFiles = (criteria.exclude_files ?? []).join("; ");
  form.excludeFolders = (criteria.exclude_folders ?? []).join("; ");
  return form;
}

/**
 * Turn stored criteria (a saved search, a recent entry) into the draft the
 * dialog edits: the draft only — submitting it is the user's next, explicit
 * step. `rootStates` is core's availability per custom folder; `base`
 * supplies the folder a pane scope resolves against (the pane the dialog was
 * opened for). The dialog holds every criterion a search can store (several
 * folders, several file types), so a load never changes what a later save
 * would store; the `error` arm stays for a criteria shape it could not hold.
 */
export function formFromCriteria(
  criteria: FindCriteriaDraft,
  rootStates: readonly SavedSearchRootState[],
  base: FindFormState,
): { form: FindFormState } | { error: string } {
  return { form: formOfCriteria(criteria, rootStates, base.root) };
}

/**
 * The `find.start`-shaped criteria to save for the current draft, or the
 * first malformed field's message. The current folder is saved as the scope
 * `current_pane` — "the folder the dialog is opened on when it is loaded" —
 * not as whichever folder happened to be active; a typed folder, loaded
 * folders and pane scopes are saved as they stand. A selection is not needed
 * to save a Selected folders search.
 */
export function savedCriteriaArgs(
  form: FindFormState,
): { args: Record<string, unknown> } | { error: string } {
  const built = buildFindStartArgs(form);
  if ("error" in built) return built;
  const args = { ...built.args };
  if (form.scope === "current_pane") {
    delete args.root;
    args.scope = "current_pane";
  }
  return { args };
}

/** A compact one-line description of stored criteria, for the Saved page. */
export function criteriaSummary(criteria: FindCriteriaDraft): string {
  const form = formOfCriteria(criteria, [], "");
  const out: string[] = [criteria.name === "" ? "Any name" : `“${criteria.name}”`];
  const content = criteria.content ?? null;
  if (content != null && content !== "") {
    out.push(
      criteria.content_mode === "not_contains"
        ? `without “${content}”`
        : criteria.content_mode === "regex"
          ? `content regex “${content}”`
          : `containing “${content}”`,
    );
  }
  // The content mode is already said above.
  out.push(
    ...advancedSummary(form).filter(
      (label) => label !== CONTENT_MODE_LABEL.not_contains && label !== CONTENT_MODE_LABEL.regex,
    ),
  );
  const groups = criteria.extension_groups ?? [];
  if (groups.length > 0) out.push(`Types: ${groups.join(", ")}`);
  if (criteria.index != null) out.push({ off: "Search folders", auto: "Auto", require: "Index only" }[criteria.index]);
  if (criteria.max_depth != null) out.push(`Depth ${criteria.max_depth}`);
  const roots = criteria.roots ?? [];
  const first = roots[0];
  if (criteria.scope === "custom") {
    out.push(
      first == null
        ? "Custom location"
        : roots.length > 1
          ? `${first.path} + ${roots.length - 1} more`
          : first.path,
    );
  } else {
    out.push(SCOPE_LABEL[criteria.scope]);
  }
  return out.join(" · ");
}

const SCOPE_LABEL: Record<FindScope, string> = {
  current_pane: "Current folder",
  both_panes: "Both pane folders",
  selected_folders: "Selected folders",
  custom: "Custom location",
};

/** How a saved-search or history operation was refused, in words for the UI. */
export interface SavedSearchProblem {
  kind:
    | "name_taken"
    | "name_invalid"
    | "limit"
    | "unsupported_version"
    | "syntax"
    | "io"
    | "unknown_saved"
    | "unknown_recent"
    | "invalid_criteria"
    | "other";
  /** Actionable text: core's reason and action, or a plainer sentence for name rules. */
  message: string;
}

/** The core `ApiError` inside a rejection: the bridge's wrapper or the bare object. */
function apiErrorOf(err: unknown): { kind?: unknown; reason?: unknown; action?: unknown } | null {
  if (typeof err !== "object" || err === null) return null;
  const wrapped = (err as { api?: unknown }).api;
  if (typeof wrapped === "object" && wrapped !== null) return wrapped;
  return "kind" in err || "reason" in err ? (err as { kind?: unknown; reason?: unknown; action?: unknown }) : null;
}

/**
 * Read one of core's typed saved-search refusals (`SavedSearchNameTaken`,
 * `SavedSearchNameInvalid`, `SavedSearchLimitReached`,
 * `SavedSearchUnsupportedVersion`, `SavedSearchSyntax`, `SavedSearchIo`,
 * `UnknownSavedSearch`, `UnknownRecentSearch`, `InvalidFindCriteria`) — the
 * kind lets the page react (offer Overwrite), the message says what to do.
 * Anything else keeps core's own reason, or the error's text.
 */
export function savedSearchProblem(err: unknown): SavedSearchProblem {
  const api = apiErrorOf(err);
  const core = (): string => {
    if (api != null && typeof api.reason === "string") {
      return typeof api.action === "string" && api.action !== "" ? `${api.reason} — ${api.action}` : api.reason;
    }
    return err instanceof Error ? err.message : String(err);
  };
  const kind = api?.kind;
  if (kind === "SavedSearchNameTaken") {
    return { kind: "name_taken", message: "A saved search with that name already exists." };
  }
  // Core's own action for these two names an API query; the user gets words.
  if (kind === "UnknownSavedSearch") {
    return {
      kind: "unknown_saved",
      message: "That saved search is no longer in the list — it may have been deleted or renamed elsewhere.",
    };
  }
  if (kind === "UnknownRecentSearch") {
    return { kind: "unknown_recent", message: "That recent search is no longer in the history." };
  }
  if (kind === "SavedSearchSyntax") return { kind: "syntax", message: core() };
  if (kind === "SavedSearchIo") return { kind: "io", message: core() };
  if (typeof kind === "object" && kind !== null) {
    if ("SavedSearchNameInvalid" in kind) {
      const problem = (kind as { SavedSearchNameInvalid: { problem?: { kind?: string; max_bytes?: number } } })
        .SavedSearchNameInvalid.problem;
      const message =
        problem?.kind === "too_long"
          ? `Use a name of at most ${problem.max_bytes ?? 120} bytes.`
          : problem?.kind === "control_character"
            ? "The name cannot contain control characters."
            : "Enter a name for the saved search.";
      return { kind: "name_invalid", message };
    }
    if ("SavedSearchLimitReached" in kind) {
      const max = (kind as { SavedSearchLimitReached: { max?: number } }).SavedSearchLimitReached.max;
      return {
        kind: "limit",
        message: `The saved-search list is full (${max ?? 100}). Delete one to save another.`,
      };
    }
    if ("SavedSearchUnsupportedVersion" in kind) {
      return { kind: "unsupported_version", message: core() };
    }
    // A criterion refusal is worded the way the Search page words it (core's
    // reason without its command-shaped action: "… retry find.start").
    if ("InvalidFindCriteria" in kind) return { kind: "invalid_criteria", message: findRefusalMessage(err) };
  }
  return { kind: "other", message: core() };
}

/** Split a hit's full path into leaf name and parent path. */
export function splitHitPath(path: string): { name: string; parent: string } {
  const cut = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"));
  if (cut < 0) return { name: path, parent: "" };
  return { name: path.slice(cut + 1), parent: path.slice(0, cut) };
}

/**
 * A hit's parent path shown relative to the search root — `/tmp/root/sub`
 * under root `/tmp/root` renders as `sub`, a hit directly under the root as
 * `.` (the root itself). Falls back to the absolute parent when the hit is
 * not under the root (e.g. the root field was edited after the search) or no
 * root was given. Root match tolerates a trailing separator either way.
 */
export function relativeHitParent(path: string, root: string): string {
  const { parent } = splitHitPath(path);
  if (root === "") return parent;
  const rootNorm = root.replace(/[/\\]+$/, "") || root;
  if (parent === rootNorm) return ".";
  // A root of "/" (or "\\") is its own separator prefix.
  const prefixes =
    rootNorm === "/" || rootNorm === "\\"
      ? [rootNorm]
      : [`${rootNorm}/`, `${rootNorm}\\`];
  for (const prefix of prefixes) {
    if (parent.startsWith(prefix)) return parent.slice(prefix.length);
  }
  return parent;
}

/**
 * A hit's parent relative to the root it was found under — the SUBMITTED
 * query's resolved roots (`FindQueryInfo.roots`), never the draft form, so
 * editing the Search in field cannot relabel existing results. When roots
 * nest, the longest containing root wins (the hit's nearest search root).
 * `.` is the root itself — with several roots, that root's folder name
 * instead, so hits at different roots stay distinguishable; outside every
 * root (or with none known) the absolute parent is shown rather than a
 * made-up relative path.
 */
export function relativeHitLocation(path: string, roots: readonly string[]): string {
  const { parent } = splitHitPath(path);
  let best: string | null = null;
  let bestRoot = "";
  for (const root of roots) {
    const relative = relativeHitParent(path, root);
    if (root === "" || relative === parent) continue;
    if (best == null || relative.length < best.length) {
      best = relative;
      bestRoot = root;
    }
  }
  if (best === "." && new Set(roots.filter((root) => root !== "")).size > 1) {
    return lastSegment(bestRoot) || bestRoot;
  }
  return best ?? parent;
}

/** One run of a hit name: plain text or the marked match. */
export interface NameSegment {
  text: string;
  mark: boolean;
}

/** Longest extension (graphemes, excluding the dot) kept whole at the end. */
const NAME_TAIL_MAX_GRAPHEMES = 10;

/** Costly to make, and every row needs it. */
const graphemesOf = new Intl.Segmenter(undefined, { granularity: "grapheme" });

/**
 * Where a long hit name gives way: `head` truncates with an ellipsis in CSS
 * while `tail` — the extension, from the last dot — always stays visible
 * (`a-very-long-rep….pdf`). The cut is made on grapheme boundaries only, so
 * emoji sequences, combining marks and CJK text are never split. Names with
 * no usable extension (none, a leading-dot name, a trailing dot, or an
 * "extension" longer than {@link NAME_TAIL_MAX_GRAPHEMES}) have an empty
 * tail. `match` is a UTF-16 range of the name to mark; it is carried into
 * both parts when it spans the cut.
 */
export function nameEllipsisParts(
  name: string,
  match: { start: number; end: number } | null,
): { head: NameSegment[]; tail: NameSegment[] } {
  const graphemes = [...graphemesOf.segment(name)];
  let cut = name.length;
  for (let index = graphemes.length - 1; index > 0; index -= 1) {
    if (graphemes[index]!.segment !== ".") continue;
    const extension = graphemes.length - index - 1;
    if (extension >= 1 && extension <= NAME_TAIL_MAX_GRAPHEMES) cut = graphemes[index]!.index;
    break;
  }
  const segments = (from: number, to: number): NameSegment[] => {
    const bounds = match == null ? [] : [match.start, match.end];
    const points = [from, ...bounds.filter((b) => b > from && b < to), to];
    const out: NameSegment[] = [];
    for (let index = 0; index < points.length - 1; index += 1) {
      const start = points[index]!;
      const end = points[index + 1]!;
      if (end <= start) continue;
      out.push({
        text: name.slice(start, end),
        mark: match != null && start >= match.start && end <= match.end,
      });
    }
    return out;
  };
  return { head: segments(0, cut), tail: segments(cut, name.length) };
}

/**
 * Locate the literal run a plain substring name pattern matches in a hit's
 * leaf name, for `<mark>` highlighting. Returns null when there is nothing
 * honest to highlight: glob (`*`/`?`) or regex patterns have no single
 * literal run, and a pattern that does not occur in the name must not light
 * up an arbitrary span. Multi-patterns (`a; b`) highlight the first part
 * that occurs. Case-insensitive unless Match case is on.
 */
export function splitNameMatch(
  name: string,
  form: Pick<FindFormState, "name" | "matchCase" | "regex">,
): { pre: string; match: string; post: string } | null {
  if (form.regex) return null;
  const parts = form.name
    .split(";")
    .map((part) => part.trim())
    .filter((part) => part !== "");
  if (parts.some((part) => part.includes("*") || part.includes("?"))) {
    return null;
  }
  const haystack = form.matchCase ? name : name.toLowerCase();
  for (const part of parts) {
    const needle = form.matchCase ? part : part.toLowerCase();
    const index = haystack.indexOf(needle);
    if (index >= 0) {
      return {
        pre: name.slice(0, index),
        match: name.slice(index, index + part.length),
        post: name.slice(index + part.length),
      };
    }
  }
  return null;
}

function emptySnapshot(
  form: FindFormState = defaultFindForm(),
  advancedOpen = false,
  extensionGroups: FindExtensionGroup[] = [],
  selectedCount: number | null = null,
): FindSnapshot {
  return {
    form: { ...form },
    advancedOpen,
    hits: [],
    total: 0,
    filtered: 0,
    collected: 0,
    resultFilter: "",
    resultSort: "discovery",
    resultDescending: false,
    viewGeneration: null,
    cursorPosition: null,
    session: null,
    query: null,
    outcome: null,
    scanned: 0,
    currentDir: null,
    phase: null,
    complete: false,
    cursorHit: null,
    offset: 0,
    loading: false,
    error: null,
    errorField: null,
    errorRoot: null,
    extensionGroups,
    failed: false,
    failure: null,
    open: false,
    polling: false,
    selectedCount,
    draftChanged: false,
    coverage: null,
    stale: false,
    skipped: null,
    retryable: false,
    actionError: null,
    discarded: false,
  };
}

function errorMessage(err: unknown): string {
  if (err instanceof Error) return err.message;
  if (typeof err === "object" && err !== null && "reason" in err) {
    return String((err as { reason: unknown }).reason);
  }
  return String(err);
}

/**
 * Core's typed "no find session is active" refusal (fresh panel, no walk).
 * The bridge wraps rejections into CoreError with the ApiError under `.api`,
 * so both the raw and the wrapped shapes are recognized.
 */
/**
 * The dialog field a core `InvalidFindCriteria` refusal is about — core
 * names the `find.start` argument (`max_depth`, `scope`, `roots[2].path`,
 * `size_min`, …). Null for anything else, so the error stays a general one.
 */
export function refusedFindField(err: unknown): FindField | null {
  if (err instanceof CoreError && isIndexUnavailable(err.api.kind)) return "index";
  const field = refusedFieldName(err);
  if (field == null) return null;
  const head = field.split(/[.[]/)[0];
  switch (head) {
    case "name":
    case "name_mode":
    case "name_target":
    case "name_match_case":
    case "regex":
      return "name";
    case "content":
    case "content_mode":
    case "content_match_case":
    case "content_whole_word":
    case "whole_words":
      return "content";
    case "modified":
      return field === "modified.amount"
        ? "modifiedAmount"
        : field === "modified.from"
          ? "modifiedFrom"
          : field === "modified.to"
            ? "modifiedTo"
            : "modified";
    case "modified_within_days":
      return "modified";
    case "exclude_files":
      return "excludeFiles";
    case "exclude_folders":
      return "excludeFolders";
    case "max_depth":
      return "maxDepth";
    case "max_archive_depth":
      return "maxArchiveDepth";
    case "skip_git_ignored":
      return "skipGitIgnored";
    case "scope":
      return "scope";
    case "root":
    case "roots":
      return "root";
    case "extension_groups":
      return "fileType";
    case "size_min":
      return "sizeMin";
    case "size_max":
      return "sizeMax";
    default:
      return null;
  }
}

/** Core's `InvalidFindCriteria` refusal (raw or wrapped by the bridge), if that is what `err` is. */
function criteriaRefusal(
  err: unknown,
): { field: string; problem: { kind?: unknown } | null; reason: string } | null {
  if (typeof err !== "object" || err === null) return null;
  const api = (err as { api?: { kind?: unknown; reason?: unknown } | null }).api ?? (err as { kind?: unknown; reason?: unknown });
  const kind = api.kind;
  if (typeof kind !== "object" || kind === null || !("InvalidFindCriteria" in kind)) return null;
  const criteria = (kind as { InvalidFindCriteria: { field?: unknown; problem?: unknown } }).InvalidFindCriteria;
  return {
    field: typeof criteria.field === "string" ? criteria.field : "",
    problem: typeof criteria.problem === "object" ? (criteria.problem as { kind?: unknown } | null) : null,
    reason: typeof api.reason === "string" ? api.reason : "",
  };
}

/**
 * What the dialog says about a refused search. A criterion refusal is shown
 * on its field in the user's terms: core's reason without the
 * command-shaped action ("… retry find.start"), and a pattern that is not a
 * regular expression says so, keeps the regex engine's own diagnosis (its
 * last `error:` line) and names the setting that turns regex matching off.
 * Anything else keeps its full message.
 */
export function findRefusalMessage(err: unknown): string {
  if (err instanceof CoreError && isIndexUnavailable(err.api.kind)) {
    const { reason, root } = err.api.kind.IndexUnavailable;
    return `${displayPath(root.path)} · ${indexFallbackLabel(reason)}. Choose “Search folders” or check index availability.`;
  }
  const refusal = criteriaRefusal(err);
  if (refusal == null) return errorMessage(err);
  // A listed remote folder whose path no longer reaches that location: the
  // row already says it is unavailable; say what to do, in plain words.
  if (/^roots\[\d+\]\.remote$/.test(refusal.field)) {
    return "This location is not connected. Reconnect it, or remove it from the list.";
  }
  if (refusal.problem?.kind === "invalid_regex") {
    // The engine's own diagnosis is its LAST "error: …" (core collapses the
    // multi-line report, so "regex parse error:" and the pattern come first).
    const segments = refusal.reason.split(/\berror:\s*/);
    const last = segments.length > 1 ? segments.at(-1)!.trim() : "";
    const detail = last !== "" ? last : null;
    const fix = refusal.field.startsWith("content")
      ? "Fix the pattern, or choose “Contain the text” under Content matching on the Advanced tab."
      : "Fix the pattern, or choose Text under Name matching on the Advanced tab.";
    return `Not a valid regular expression${detail != null ? ` (${detail})` : ""}. ${fix}`;
  }
  // Core's reason is its error's Display — "invalid find criterion
  // `roots[0].path`: …" — so the argument path is cut; the field shows where.
  const reason = refusal.reason.replace(/^invalid find criterion `[^`]*`:\s*/, "");
  return reason !== "" ? reason : errorMessage(err);
}

/**
 * Intentional exclusions (the Skip criteria) as the dialog states them —
 * "Excluded on purpose: 2 folders, 1 file" — or null when nothing was
 * excluded. Never a coverage gap: see {@link coverageReasons}.
 */
export function exclusionSummary(coverage: FindCoverage | null): string | null {
  if (coverage == null) return null;
  const parts: string[] = [];
  const folders = coverage.excluded_folders ?? 0;
  const files = coverage.excluded_files ?? 0;
  if (folders > 0) parts.push(`${folders} folder${folders === 1 ? "" : "s"}`);
  if (files > 0) parts.push(`${files} file${files === 1 ? "" : "s"}`);
  return parts.length === 0 ? null : `Excluded on purpose: ${parts.join(", ")}`;
}

/** The `find.start` argument core's `InvalidFindCriteria` names, if that is what `err` is. */
function refusedFieldName(err: unknown): string | null {
  if (typeof err !== "object" || err === null) return null;
  const api = (err as { api?: { kind?: unknown } | null }).api;
  const kind = api?.kind ?? (err as { kind?: unknown }).kind;
  if (typeof kind !== "object" || kind === null || !("InvalidFindCriteria" in kind)) return null;
  const field = (kind as { InvalidFindCriteria: { field?: unknown } }).InvalidFindCriteria.field;
  return typeof field === "string" ? field : null;
}

/**
 * The custom-list row a core refusal is about (`roots[2].path` /
 * `roots[2].remote` → 2) — null for anything that is not one row's problem
 * (the list as a whole, another argument, another error).
 */
export function refusedRootIndex(err: unknown): number | null {
  const match = /^roots\[(\d+)\]/.exec(refusedFieldName(err) ?? "");
  return match == null ? null : Number(match[1]);
}

/** Core refused a page pinned to a view generation it has moved past. */
function isStaleFindView(err: unknown): boolean {
  const kindOf = (value: unknown): unknown =>
    typeof value === "object" && value !== null ? (value as { kind?: unknown }).kind : undefined;
  const kind = kindOf(err) ?? kindOf((err as { api?: unknown } | null)?.api);
  return typeof kind === "object" && kind !== null && "StaleFindView" in kind;
}

function isNoFindSession(err: unknown): boolean {
  if (typeof err !== "object" || err === null) return false;
  if ((err as { kind?: unknown }).kind === "NoFindSession") return true;
  const api = (err as { api?: { kind?: unknown } | null }).api;
  return api != null && api.kind === "NoFindSession";
}

/**
 * One poll's answer — the session status and a page of its result view —
 * folded into the next snapshot. The cursor stays where the user put it;
 * core's cursor is adopted only when there is none yet, or when the session
 * changed underneath (another search replaced this one).
 */
function applyFindPage(
  status: FindStatus,
  page: FindResultsPage,
  prev: FindSnapshot,
): FindSnapshot {
  const failed = sessionFailed(status);
  const sameSession = prev.session === status.session;
  // A refused draft's field error outlives the polls of the search that is
  // still running underneath it; only a search failure replaces it.
  const keepRefusal = !failed && sameSession && prev.errorField != null;
  const error = failed
    ? (status.failure?.reason ?? null)
    : keepRefusal
      ? prev.error
      : null;
  const coreCursor = page.cursor?.hit ?? null;
  const cursorHit = sameSession ? (prev.cursorHit ?? coreCursor) : coreCursor;
  const onPage = page.hits.findIndex((hit) => hit.hit === cursorHit);
  const cursorPosition =
    page.cursor != null && page.cursor.hit === cursorHit
      ? (page.cursor.position ?? null)
      : onPage >= 0
        ? page.offset + onPage
        : null;
  // A row that did not change keeps its object, so its element is not built again.
  const shown = new Map(sameSession ? prev.hits.map((hit) => [hit.hit, hit]) : []);
  const hits = page.hits.map((hit) => {
    const old = shown.get(hit.hit);
    return old != null && JSON.stringify(old) === JSON.stringify(hit) ? old : hit;
  });
  return {
    form: prev.form,
    advancedOpen: prev.advancedOpen,
    hits,
    total: status.total,
    filtered: page.filtered,
    collected: page.collected,
    resultFilter: page.filter,
    resultSort: page.sort,
    resultDescending: page.descending,
    viewGeneration: page.view_generation,
    cursorPosition,
    session: status.session,
    // One search has one query, from its start to its end.
    query: (sameSession ? prev.query : null) ?? status.query ?? null,
    outcome: status.outcome ?? null,
    scanned: status.scanned,
    progress: status.progress,
    currentDir: status.current_dir ?? null,
    phase: status.enumeration_phase,
    complete: status.complete && page.complete,
    cursorHit,
    offset: page.offset,
    loading: false,
    error,
    errorField: keepRefusal ? prev.errorField : null,
    errorRoot: keepRefusal ? prev.errorRoot : null,
    extensionGroups: prev.extensionGroups,
    failed,
    failure: failed ? (status.failure?.reason ?? null) : null,
    open: prev.open,
    polling: false,
    selectedCount: prev.selectedCount,
    draftChanged: prev.draftChanged,
    coverage: status.coverage ?? null,
    stale: false,
    skipped: sameSession ? prev.skipped : null,
    retryable: prev.retryable,
    actionError: prev.actionError,
    discarded: prev.discarded,
  };
}

/**
 * A status read while the dialog is hidden, folded into the snapshot: the
 * counts, progress and outcome move; the rows stay as last read (nobody sees
 * them until the dialog is shown, which reads the window again). A search
 * that replaced this one drops the old rows and cursor.
 */
function applyFindStatus(status: FindStatus, prev: FindSnapshot): FindSnapshot {
  const failed = sessionFailed(status);
  const sameSession = prev.session === status.session;
  const keepRefusal = !failed && sameSession && prev.errorField != null;
  return {
    ...prev,
    ...(sameSession
      ? {}
      : {
          hits: [],
          filtered: 0,
          collected: 0,
          viewGeneration: null,
          cursorHit: null,
          cursorPosition: null,
          offset: 0,
          skipped: null,
        }),
    total: status.total,
    session: status.session,
    query: (sameSession ? prev.query : null) ?? status.query ?? null,
    outcome: status.outcome ?? null,
    scanned: status.scanned,
    progress: status.progress,
    currentDir: status.current_dir ?? null,
    phase: status.enumeration_phase,
    complete: status.complete,
    loading: false,
    error: failed ? (status.failure?.reason ?? null) : keepRefusal ? prev.error : null,
    errorField: keepRefusal ? prev.errorField : null,
    errorRoot: keepRefusal ? prev.errorRoot : null,
    failed,
    failure: failed ? (status.failure?.reason ?? null) : null,
    coverage: status.coverage ?? null,
    stale: false,
  };
}

/** Core says the walk failed — its typed outcome, or the Failed phase. */
function sessionFailed(status: FindStatus): boolean {
  return status.outcome === "failed" || status.enumeration_phase === "Failed";
}

/** One cache-only core observation of the raw Search in text. */
export interface FindRootPathPreview {
  loading: boolean;
  resolution?: ResolvedAliasPath;
  error?: string;
  aliasFailure?: AliasPathError;
  destination?: FolderDestinationResolution["destination"];
  dynamicDetail?: DynamicDetail;
}

/**
 * Stateful find panel machine over injected query/dispatch (no live Tauri).
 * Interval APIs are injectable so vitest can drive the poll loop with fakes.
 */
export function createFindController(deps: {
  query: FindQueryFn;
  dispatch: FindDispatchFn;
  /**
   * The shell's own report on the saved-searches store — why it could not
   * be attached at startup, or null. Read when the Saved page opens.
   */
  storeStatus?: () => Promise<string | null>;
  pollMs?: number;
  /** The hidden dialog's status cadence (default {@link FIND_BACKGROUND_POLL_MS}). */
  backgroundPollMs?: number;
  setInterval?: typeof setInterval;
  clearInterval?: typeof clearInterval;
}): FindController {
  const pollMs = deps.pollMs ?? FIND_POLL_MS;
  const backgroundPollMs = deps.backgroundPollMs ?? FIND_BACKGROUND_POLL_MS;
  const schedule = deps.setInterval ?? setInterval;
  const unschedule = deps.clearInterval ?? clearInterval;

  let state = emptySnapshot();
  let indexDefault: FindIndexSetting | undefined;
  let timer: ReturnType<typeof setInterval> | null = null;
  /** The hidden dialog's status watch (see {@link FindController.hide}). */
  let backgroundTimer: ReturnType<typeof setInterval> | null = null;
  /** The dialog was hidden (not just closed): a still-running search is watched. */
  let hiddenWatch = false;
  /** Background status reads that failed in a row. */
  let backgroundFailures = 0;
  let dialogMemory: FindDialogMemory = { page: "search", view: "criteria", scrollTop: 0 };
  let fetchGeneration = 0;
  /** The generation of the window being read, 0 for none. */
  let fetching = 0;
  let fetchQueued = false;
  let statusInFlight = false;
  let statusQueued = false;
  let rootGeneration = 0;
  const rootPreviews = new Map<string, FindRootPathPreview>();
  const rootReads = new Map<string, Promise<void>>();
  const rootTargets = new Map<string, DynamicTargetPreview>();
  const listeners = new Set<() => void>();
  /**
   * The draft of the last search core accepted from this dialog — what the
   * results on screen were asked for, so an edited draft can be marked as
   * not yet applied (the results keep the submitted query's label).
   */
  let submittedDraft: FindFormState | null = null;
  /** The `find.start` arguments core last accepted — what Retry repeats. */
  let lastStartArgs: Record<string, unknown> | null = null;

  function rootTexts(form = state.form): string[] {
    if (form.scope === "both_panes" || form.scope === "selected_folders") return [];
    return [...form.roots.map(root => root.path), ...(form.root !== "" ? [form.root] : [])];
  }

  function aliasPaths(): Set<string> {
    return new Set([...rootPreviews].filter(([, value]) => value.resolution || value.aliasFailure).map(([text]) => text));
  }

  function observeRoots(): void {
    const texts = new Set(rootTexts());
    for (const text of rootPreviews.keys()) {
      if (!texts.has(text)) {
        rootTargets.get(text)?.retire(); rootTargets.delete(text);
        rootPreviews.delete(text);
        rootReads.delete(text);
      }
    }
    for (const text of texts) {
      if (rootPreviews.has(text)) continue;
      const preview: FindRootPathPreview = { loading: true };
      const generation = ++rootGeneration;
      rootPreviews.set(text, preview);
      const read = (async () => {
        try {
          const result = await deps.query({ ResolveTransferDestination: { query: { input: { kind: "path", text }, generation } } });
          if (rootPreviews.get(text) !== preview) return;
          if (!(typeof result === "object" && "TransferDestination" in result) || result.TransferDestination.generation !== generation) {
            rootPreviews.set(text, { loading: false });
          } else {
            const { alias, destination } = result.TransferDestination;
            rootPreviews.set(text, { loading: false, ...(alias?.text === text ? { resolution: alias, destination } : {}) });
          }
        } catch (err) {
          if (rootPreviews.get(text) !== preview) return;
          const failure = aliasError(err);
          rootPreviews.set(text, { loading: false, ...(failure?.text === text ? { aliasFailure: failure, error: aliasErrorText(failure) } : {}) });
        }
        notify();
      })();
      rootReads.set(text, read);
      void read.finally(() => { if (rootReads.get(text) === read) rootReads.delete(text); });
    }
  }

  async function showRootTarget(text: string): Promise<void> {
    const prior = rootPreviews.get(text), failure = prior?.aliasFailure;
    const id = failure?.kind === "dynamic_target" ? failure.favorite_id : prior?.resolution?.favorite_id;
    if (!prior || !id || !rootTexts().includes(text)) return;
    rootTargets.get(text)?.retire();
    const owner = new DynamicTargetPreview(deps.query, intent => deps.dispatch({ Execute: { id: "folders.cancel", args: { intent } } }));
    rootTargets.set(text, owner);
    const current = () => rootTargets.get(text) === owner && rootTexts().includes(text);
    try {
      const capture = await deps.query({ FolderContext: {} });
      if (!current()) return;
      if (!("FolderContext" in capture)) throw new Error("Expected the invoking folder context");
      const result = await owner.start({ source: { kind: "favorite", id }, context: capture.FolderContext, allow_filesystem: true }, detail => {
        if (current()) { rootPreviews.set(text, { ...prior, dynamicDetail: detail }); notify(); }
      });
      if (!current() || !resolvedDestination(result)) return;
      const generation = ++rootGeneration;
      const composed = await deps.query({ ResolveTransferDestination: { query: { generation, context: capture.FolderContext,
        input: { kind: "path", text, dynamic_resolution: { intent: result!.intent, generation: result!.generation } } } } });
      if (!current()) return;
      if (!("TransferDestination" in composed) || composed.TransferDestination.generation !== generation || !composed.TransferDestination.alias) throw new Error("Expected a resolved alias destination");
      rootPreviews.set(text, { loading: false, resolution: composed.TransferDestination.alias, destination: composed.TransferDestination.destination }); notify();
    } catch (error) {
      if (current()) { rootPreviews.set(text, { ...prior, loading: false, error: String(error) }); notify(); }
    }
  }
  function cancelRootTarget(text: string): void {
    rootTargets.get(text)?.retire(); rootTargets.delete(text);
    const prior = rootPreviews.get(text);
    if (prior) rootPreviews.set(text, { ...prior, resolution: undefined, dynamicDetail: { resolving: false, error: { kind: { DynamicTarget: { error: { kind: "cancelled" } } }, reason: "Cancellation requested", action: "Retry", target: null } } });
    notify();
  }

  /** What Retry sends: the accepted `find.start` args, else the recorded query. */
  function retryArgs(snap: FindSnapshot): Record<string, unknown> | null {
    return lastStartArgs ?? (snap.query != null ? argsFromQuery(snap.query) : null);
  }

  /** Whether `form` asks for something other than the submitted draft. */
  function differsFromSubmitted(form: FindFormState): boolean {
    if (submittedDraft == null) return false;
    const now = buildFindStartArgs(form);
    const then = buildFindStartArgs(submittedDraft);
    // Compare what would be sent: two drafts that marshal the same are the
    // same search. A draft that cannot be sent differs unless untouched.
    if ("args" in now && "args" in then) return JSON.stringify(now.args) !== JSON.stringify(then.args);
    return JSON.stringify(form) !== JSON.stringify(submittedDraft);
  }

  /** Write the next snapshot without notifying yet (lets an IPC call leave first). */
  function assignState(next: FindSnapshot): void {
    state = {
      ...next,
      draftChanged: differsFromSubmitted(next.form),
      retryable: retryArgs(next) != null,
    };
    observeRoots();
  }

  /** Every state replacement goes through here so subscribers see it. */
  function commit(next: FindSnapshot): void {
    assignState(next);
    notify();
  }

  function notify(): void {
    for (const listener of listeners) listener();
  }

  const closedPreview: FindPreviewState = {
    open: false,
    session: null,
    hit: null,
    loading: false,
    result: null,
    error: null,
  };
  let previewState: FindPreviewState = closedPreview;
  /** Identity of the latest preview request; older answers are dropped. */
  let previewRequest = 0;

  async function showPreview(hit: number): Promise<void> {
    const session = requireSession();
    const request = ++previewRequest;
    const same =
      previewState.result != null && previewState.result.session === session && previewState.result.hit === hit;
    previewState = {
      open: true,
      session,
      hit,
      loading: true,
      result: same ? previewState.result : null,
      error: null,
    };
    notify();
    try {
      const answer = await deps.query({ FindPreview: { session, hit } });
      if (request !== previewRequest) return;
      if (!("FindPreview" in answer)) {
        throw new Error(`expected FindPreview, got ${Object.keys(answer)[0]}`);
      }
      // Core names what it answered for; anything else is not this hit's.
      if (answer.FindPreview.session !== session || answer.FindPreview.hit !== hit) return;
      previewState = { ...previewState, loading: false, result: answer.FindPreview, error: null };
    } catch (err) {
      if (request !== previewRequest) return;
      previewState = { ...previewState, loading: false, result: null, error: errorMessage(err) };
    }
    notify();
  }

  function hidePreview(): void {
    previewRequest += 1;
    if (previewState.open || previewState.loading) {
      previewState = closedPreview;
      notify();
    }
  }

  function stopPolling(): void {
    if (timer != null) {
      unschedule(timer);
      timer = null;
    }
    if (state.polling) {
      commit({ ...state, polling: false });
    }
  }

  function beginPolling(delay = pollMs): void {
    // Tear down only the timer here — routing through stopPolling() would
    // commit a transient polling:false. Subscribers now repaint on every
    // commit, and that one-frame dip unmounted the overlay's progress bar,
    // restarting its animation from the left edge on every poll landing
    // (the bar crept a fifth of the way and snapped back, 4x a second).
    if (timer != null) {
      unschedule(timer);
      timer = null;
    }
    if (!state.open || state.complete) {
      if (state.polling) {
        commit({ ...state, polling: false });
      }
      return;
    }
    if (!state.polling) {
      commit({ ...state, polling: true });
    }
    timer = schedule(() => {
      // Re-arm when the window lands. Overlapping polls can invalidate a
      // slower reply before the first matching page is ever displayed.
      if (timer != null) unschedule(timer);
      timer = null;
      void fetchWindow(state.offset, { fromPoll: true });
    }, delay);
  }

  function stopBackground(): void {
    if (backgroundTimer != null) {
      unschedule(backgroundTimer);
      backgroundTimer = null;
    }
  }

  /** Watch a hidden, still-running search with status reads alone. */
  function watchInBackground(): void {
    stopBackground();
    backgroundFailures = 0;
    if (state.open || state.session == null || state.complete) return;
    backgroundTimer = schedule(() => {
      void readStatus();
    }, backgroundPollMs);
  }

  /**
   * One rows-free `Query::FindStatus` read for the hidden dialog. A settled
   * walk ends the watch; a search that is gone (NoFindSession) clears the
   * results; any other failure keeps them, labelled not refreshed.
   */
  async function readStatus(): Promise<void> {
    if (statusInFlight) {
      statusQueued = true;
      return;
    }
    statusInFlight = true;
    const gen = ++fetchGeneration;
    try {
      const result = await deps.query({ FindStatus: {} });
      if (gen !== fetchGeneration) return;
      if (!("FindStatus" in result)) {
        throw new Error(`expected a FindStatus result, got ${Object.keys(result)[0]}`);
      }
      backgroundFailures = 0;
      commit(applyFindStatus(result.FindStatus, state));
      if (state.open || state.complete) stopBackground();
    } catch (err) {
      if (gen !== fetchGeneration) return;
      if (isNoFindSession(err)) {
        stopBackground();
        commit({
          ...emptySnapshot(state.form, state.advancedOpen, state.extensionGroups, state.selectedCount),
          open: state.open,
        });
        return;
      }
      // Transient until proven otherwise: the counts stay, labelled not
      // refreshed, and the next tick reads again — up to a bounded run.
      backgroundFailures += 1;
      if (backgroundFailures >= FIND_BACKGROUND_MAX_FAILURES) stopBackground();
      commit({ ...state, loading: false, error: errorMessage(err), errorField: null, errorRoot: null, stale: true });
    } finally {
      statusInFlight = false;
      if (statusQueued) {
        statusQueued = false;
        if (!state.open && hiddenWatch && !state.complete) {
          void readStatus();
        }
      }
    }
  }

  function hide(): void {
    setOpen(false);
    hiddenWatch = true;
    watchInBackground();
  }

  async function fetchWindow(
    offset: number,
    opts: { fromPoll?: boolean; pinned?: boolean; reread?: boolean; afterStart?: boolean } = {},
  ): Promise<void> {
    const gen = ++fetchGeneration;
    fetching = gen;
    fetchQueued = false;
    let pendingStartNotify = opts.afterStart === true;
    const flushStartNotify = () => {
      if (!pendingStartNotify) return;
      pendingStartNotify = false;
      notify();
    };
    if (!opts.fromPoll && !opts.afterStart) {
      commit({
        ...state,
        loading: true,
        // A field refusal stays on its field; any other error is retried.
        error: state.errorField != null ? state.error : null,
        failed: false,
        failure: null,
        offset,
      });
    } else if (opts.fromPoll && state.offset !== offset) {
      commit({ ...state, offset });
    }

    try {
      const knownSession = state.session;
      let statusResult: QueryResult;
      let pageResult: QueryResult | null = null;
      // Discovery-order page 0 is append-only: once 50 hits are already shown
      // without a filter, intermediate progress ticks only need FindStatus.
      const statusOnlyPoll =
        opts.fromPoll === true
        && knownSession != null
        && opts.pinned !== true
        && offset === 0
        && state.hits.length >= FIND_WINDOW_LEN
        && state.resultSort === "discovery"
        && !state.resultDescending
        && state.resultFilter === "";
      if (statusOnlyPoll) {
        statusResult = await deps.query({ FindStatus: {} });
        if (gen !== fetchGeneration) return;
        if (!("FindStatus" in statusResult)) {
          throw new Error(`expected a FindStatus result, got ${Object.keys(statusResult)[0]}`);
        }
        const status = statusResult.FindStatus;
        if (status.session !== knownSession || status.complete || status.total < FIND_WINDOW_LEN) {
          pageResult = await deps.query({
            FindResults: { session: status.session, offset, len: FIND_WINDOW_LEN },
          });
        }
      } else if (knownSession != null && opts.pinned !== true) {
        // Common poll/event path: read status and the current page in one
        // parallel IPC round-trip. If another session replaced `knownSession`
        // in between, fall back to reading the new session from `status`.
        const [sr, pr] = await Promise.all([
          deps.query({ FindStatus: {} }),
          deps
            .query({ FindResults: { session: knownSession, offset, len: FIND_WINDOW_LEN } })
            .catch((err) => ({ __err: err })),
        ]);
        if (gen !== fetchGeneration) return;
        statusResult = sr;
        if (!("FindStatus" in statusResult)) {
          throw new Error(`expected a FindStatus result, got ${Object.keys(statusResult)[0]}`);
        }
        const status = statusResult.FindStatus;
        if ("__err" in pr || !("FindResults" in pr) || status.session !== knownSession) {
          pageResult = await deps.query({
            FindResults: { session: status.session, offset, len: FIND_WINDOW_LEN },
          });
        } else {
          pageResult = pr;
        }
      } else {
        const statusRequest = deps.query({ FindStatus: {} });
        // Send FindStatus to core BEFORE notifying subscribers of the cleared
        // start state so JS/DOM updates overlap with IPC instead of delaying it.
        flushStartNotify();
        statusResult = await statusRequest;
        if (gen !== fetchGeneration) return;
        if (!("FindStatus" in statusResult)) {
          throw new Error(`expected a FindStatus result, got ${Object.keys(statusResult)[0]}`);
        }
        const status = statusResult.FindStatus;
        // Name the session the status came from: a search that replaced it in
        // between is refused (StaleFindSession) instead of mixed in. A page
        // turn also names the view it continues; once core's view has moved
        // on (a refine, newly absorbed hits) the current view is read at the
        // same place instead of one page of each.
        const view =
          opts.pinned === true && state.session === status.session ? state.viewGeneration : null;
        try {
          pageResult = await deps.query({
            FindResults: {
              session: status.session,
              offset,
              len: FIND_WINDOW_LEN,
              ...(view != null ? { view } : {}),
            },
          });
        } catch (err) {
          if (view == null || !isStaleFindView(err)) throw err;
          if (gen !== fetchGeneration) return;
          pageResult = await deps.query({
            FindResults: { session: status.session, offset, len: FIND_WINDOW_LEN },
          });
        }
      }
      if (gen !== fetchGeneration) return;
      if (!("FindStatus" in statusResult)) {
        throw new Error(`expected a FindStatus result, got ${Object.keys(statusResult)[0]}`);
      }
      const status = statusResult.FindStatus;
      // More has been found meanwhile: draw that instead of drawing twice.
      if (fetchQueued && !status.complete && !opts.reread) {
        return await fetchWindow(offset, { ...opts, afterStart: false, reread: true });
      }
      // A fast index can finish just after the initial window. Check once
      // sooner for that first hit, without increasing steady-state polling.
      const firstEmpty = !opts.fromPoll && state.session == null && status.total === 0;
      let next: FindSnapshot;
      if (pageResult == null) {
        const updated = applyFindStatus(status, state);
        next = {
          ...updated,
          filtered: status.total,
          collected: status.total,
        };
      } else {
        if (!("FindResults" in pageResult)) {
          throw new Error(`expected a FindResults result, got ${Object.keys(pageResult)[0]}`);
        }
        next = applyFindPage(status, pageResult.FindResults, state);
      }
      // Decide continuation BEFORE committing: applyFindPage's snapshot
      // carries polling:false, and landing it as-is then correcting in a
      // second commit made every poll flash a not-searching frame.
      const willPoll = !next.complete && next.open;
      commit({ ...next, polling: willPoll });
      if (!willPoll) {
        stopPolling();
        // Hidden while this window was in flight (the first one of a new
        // search has no session before it lands): watch it from here.
        if (!state.open && hiddenWatch) watchInBackground();
      } else if (timer == null) {
        beginPolling(firstEmpty && deps.pollMs == null ? 80 : pollMs);
      }
    } catch (err) {
      flushStartNotify();
      if (gen !== fetchGeneration) return;
      stopPolling();
      // A fresh panel has no session yet — the chord opens the form without
      // dispatching find.start, so the resume probe's NoFindSession refusal
      // is the expected blank slate, not an error to show.
      if (isNoFindSession(err)) {
        commit({
          ...emptySnapshot(state.form, state.advancedOpen, state.extensionGroups, state.selectedCount),
          open: state.open,
        });
        return;
      }
      // Results already on screen stay, labelled as not refreshed — never
      // dropped for an empty "error" slate, never passed off as fresh.
      if (state.session != null) {
        commit({
          ...state,
          loading: false,
          error: errorMessage(err),
          errorField: null,
          errorRoot: null,
          polling: false,
          stale: true,
        });
        return;
      }
      commit({
        ...emptySnapshot(state.form, state.advancedOpen, state.extensionGroups, state.selectedCount),
        open: state.open,
        offset,
        loading: false,
        error: errorMessage(err),
        failed: false,
        polling: false,
      });
    } finally {
      if (gen === fetchGeneration) {
        fetching = 0;
        if (fetchQueued) {
          fetchQueued = false;
          if (state.open && !state.complete) {
            void fetchWindow(state.offset, { fromPoll: true });
          }
        }
      }
    }
  }

  function onFindUpdated(session: number): void {
    // Nothing of a search is on screen yet, or it is still being started: the
    // first read follows anyway.
    if (state.session == null && fetching !== fetchGeneration) return;
    if (state.complete && state.session === session) return;
    if (state.session != null && state.session !== session) return;
    if (state.open) {
      if (fetching === fetchGeneration) {
        fetchQueued = true;
      } else {
        if (timer != null) {
          unschedule(timer);
          timer = null;
        }
        void fetchWindow(state.offset, { fromPoll: true });
      }
    } else if (hiddenWatch && state.session != null && !state.complete) {
      void readStatus();
    }
  }

  async function start(indexOverride?: FindIndexMode): Promise<void> {
    const form = state.form;
    await Promise.all(rootTexts(form).map(text => rootReads.get(text)));
    if (state.form !== form) return;
    const failedRoots = rootTexts(form).filter(text => {
      const preview = rootPreviews.get(text);
      return preview?.aliasFailure && !preview.resolution;
    });
    if (failedRoots.length > 0) {
      for (const text of failedRoots) rootPreviews.delete(text);
      observeRoots();
      await Promise.all(failedRoots.map(text => rootReads.get(text)));
      if (state.form !== form) return;
      const repaired = failedRoots.find(text => rootPreviews.get(text)?.resolution);
      if (repaired != null) {
        const index = form.roots.findIndex(root => root.path === repaired);
        commit({ ...state, error: "Review the resolved folder, then Search again.", errorField: "root", errorRoot: index < 0 ? null : index });
        return;
      }
    }
    const draft = { ...state.form };
    const paths = aliasPaths();
    const invalid = validateFindForm(draft, { selectedCount: state.selectedCount, aliasPaths: paths });
    const built = buildFindStartArgs({ ...draft, index: indexOverride ?? draft.index ?? indexDefault }, paths);
    if (invalid != null || "error" in built) {
      // Malformed criteria: refuse before anything is dispatched. The
      // previous search's results stay exactly as they were.
      commit({
        ...state,
        loading: false,
        error: invalid?.message ?? ("error" in built ? built.error : null),
        errorField: invalid?.field ?? null,
        errorRoot: invalid?.rootIndex ?? null,
      });
      resumeObserving();
      return;
    }
    const submittedTexts = draft.roots.length > 0 ? draft.roots.map(root => root.path) : [draft.root];
    const expectations = submittedTexts.flatMap((text, root_index) => {
      const resolution = rootPreviews.get(text)?.resolution;
      return resolution ? [{ root_index, expectation: aliasExpectation(resolution) }] : [];
    });
    if (expectations.length > 0) built.args.alias_expectations = expectations;
    if (await dispatchStart(built.args, draft)) {
      await fetchWindow(0, { afterStart: true });
    }
  }

  /**
   * Send `find.start` with `args`. Accepted: the old session's results are
   * dropped (a new one replaced it) and true is returned — the caller reads
   * the first window. Refused: the results on screen stay, the refusal is
   * reported (on its field when core names one) and false is returned.
   */
  async function dispatchStart(args: Record<string, unknown>, draft?: FindFormState): Promise<boolean> {
    const submittedForm = state.form;
    assignState({
      ...state,
      open: true,
      loading: true,
      error: null,
      errorField: null,
      errorRoot: null,
      // `failed` / `failure` stay: until core accepts, the session on screen
      // is still the one that failed.
    });
    const dispatched = deps.dispatch({
      Execute: { id: "find.start", args },
    });
    notify();
    try {
      await dispatched;
    } catch (err) {
      // Core rejects bad criteria here (an invalid regex, a selected-folders
      // scope with nothing selected, … — InvalidFindCriteria naming the
      // argument). Nothing replaced the running session, so the results on
      // screen stay; the refusal is shown on its field when it names one.
      const failure = aliasError(err);
      if (failure && rootTexts().includes(failure.text)) {
        const current = failure.kind === "stale_resolution" ? failure.current : null;
        const prior = failure.kind === "not_connected" ? rootPreviews.get(failure.text) : null;
        rootPreviews.set(failure.text, {
          loading: false,
          ...(prior?.resolution ? { resolution: prior.resolution, destination: prior.destination } : {}),
          ...(current?.kind === "resolved" ? { resolution: current.resolution } : {}),
          aliasFailure: failure,
          error: [aliasErrorText(failure), current?.kind === "error" ? aliasErrorText(current.error) : null].filter(Boolean).join(" "),
        });
      }
      commit({
        ...state,
        loading: false,
        ...(submittedForm === state.form ? {
          error: failure ? rootPreviews.get(failure.text)?.error ?? aliasErrorText(failure) : findRefusalMessage(err),
          errorField: failure ? "root" as const : refusedFindField(err),
          errorRoot: failure ? (state.form.roots.findIndex(root => root.path === failure.text) < 0 ? null : state.form.roots.findIndex(root => root.path === failure.text)) : refusedRootIndex(err),
        } : {}),
      });
      resumeObserving();
      return false;
    }
    if (timer != null) {
      unschedule(timer);
      timer = null;
    }
    stopBackground();
    fetchGeneration += 1;
    for (const text of rootTexts()) {
      const preview = rootPreviews.get(text);
      if (preview?.aliasFailure || (preview?.resolution && preview.destination?.availability.kind !== "available")) rootPreviews.delete(text);
    }
    lastStartArgs = args;
    if (draft !== undefined) submittedDraft = draft;
    // The draft is submitted now: what a load said about it is spent.
    savedState = { ...savedState, notice: null };
    // Accepted: a new session replaced the old one — drop its results, its
    // refinement and the old hit's text context. Notification is deferred
    // until `fetchWindow(0, { afterStart: true })` sends `FindStatus` so
    // the IPC call leaves immediately without waiting on a synchronous repaint.
    previewRequest += 1;
    previewState = closedPreview;
    assignState({
      ...state,
      loading: true,
      polling: false,
      actionError: null,
      discarded: false,
      complete: false,
      phase: null,
      hits: [],
      total: 0,
      filtered: 0,
      collected: 0,
      resultFilter: "",
      resultSort: "discovery",
      resultDescending: false,
      viewGeneration: null,
      cursorPosition: null,
      session: null,
      query: null,
      outcome: null,
      failed: false,
      failure: null,
      scanned: 0,
      progress: undefined,
      currentDir: null,
      cursorHit: null,
      offset: 0,
      coverage: null,
      stale: false,
      skipped: null,
    });
    return true;
  }

  /**
   * After a refused start: the search that was running is still core's, so
   * keep observing it. Polling stops only once a replacement is accepted.
   * A settled or absent session needs nothing.
   */
  function resumeObserving(): void {
    if (state.session == null || state.complete) return;
    if (state.open) {
      if (timer == null) beginPolling();
    } else watchInBackground();
  }

  /**
   * Send one dialog action. Refused: core's reason goes to `actionError`
   * (the dialog shows it), the walk is observed again, false. Accepted: true.
   */
  async function act(
    action: FindActionError["action"],
    send: () => Promise<unknown>,
    hit: number | null = null,
  ): Promise<boolean> {
    const session = state.session;
    commit({ ...state, actionError: null, discarded: false });
    try {
      await send();
    } catch (err) {
      commit({ ...state, actionError: { action, message: errorMessage(err), hit, session } });
      resumeObserving();
      return false;
    }
    return true;
  }

  async function retry(): Promise<void> {
    const args = retryArgs(state);
    if (args == null) {
      throw new Error("the submitted search cannot be repeated exactly — search again from the form");
    }
    if (await dispatchStart(args)) await fetchWindow(0, { afterStart: true });
  }

  async function searchFolders(): Promise<void> {
    const args = retryArgs(state);
    if (args == null) return;
    // Pane scopes and aliases must keep the actual folders the submitted search used.
    const resolved = args.scope === "both_panes" || args.scope === "selected_folders" || args.alias_expectations != null;
    const criteria = resolved && state.query != null ? argsFromQuery(state.query) : args;
    if (criteria != null && await dispatchStart({ ...criteria, index: "off" })) {
      await fetchWindow(0, { afterStart: true });
    }
  }

  async function refresh(): Promise<void> {
    await fetchWindow(state.offset);
  }

  async function loadSkipped(offset: number): Promise<void> {
    const session = requireSession();
    const result = await deps.query({ FindSkipped: { session, offset, len: FIND_SKIPPED_PAGE_LEN } });
    if (!("FindSkipped" in result)) {
      throw new Error(`expected FindSkipped, got ${Object.keys(result)[0]}`);
    }
    const page = result.FindSkipped;
    const previous = state.skipped;
    // "Show more" appends; the first page (or another session) replaces.
    const entries =
      offset > 0 && previous != null && previous.session === page.session
        ? [...previous.entries.slice(0, offset), ...page.entries]
        : page.entries;
    commit({ ...state, skipped: { ...page, offset: 0, entries } });
  }

  async function loadExtensionGroups(): Promise<void> {
    const result = await deps.query("FindExtensionGroups");
    if (!("FindExtensionGroups" in result)) {
      throw new Error(`expected FindExtensionGroups, got ${Object.keys(result)[0]}`);
    }
    commit({ ...state, extensionGroups: result.FindExtensionGroups.groups });
  }

  async function loadSelection(tab: number): Promise<void> {
    const result = await deps.query({ SelectionSummary: { tab } });
    if (!("SelectionSummary" in result)) {
      throw new Error(`expected SelectionSummary, got ${Object.keys(result)[0]}`);
    }
    commit({ ...state, selectedCount: result.SelectionSummary.selected_count });
  }

  async function stop(): Promise<boolean> {
    // Polling continues: the walk halts but results stay queryable, and the
    // next poll picks up the final scanned/hit counts and complete flag.
    // NoArgs commands must omit `args` — `{}` is a map and fails the
    // command-registry's unit-struct validation (same as find.cancel/feed).
    const accepted = await act("stop", () =>
      deps.dispatch({
        Execute: { id: "find.stop" },
      }),
    );
    if (!accepted) return false;
    // Observe the halt now rather than a poll later, so Stop reads Stopped
    // at once (a walk that is still settling keeps polling). A hidden dialog
    // reads the status alone — its rows are read when it is shown.
    if (state.open) {
      await fetchWindow(state.offset, { fromPoll: true });
    } else {
      await readStatus();
      watchInBackground();
    }
    return true;
  }

  async function resume(): Promise<void> {
    hiddenWatch = false;
    stopBackground();
    const aliases = aliasPaths();
    for (const text of aliases) rootPreviews.delete(text);
    commit({ ...state, open: true, ...(aliases.size > 0 && state.errorField === "root" ? { error: null, errorField: null, errorRoot: null } : {}) });
    await fetchWindow(state.offset);
  }

  async function page(offset: number): Promise<void> {
    await fetchWindow(offset, { pinned: true });
  }

  async function refine(spec: FindRefineSpec): Promise<void> {
    const session = requireSession();
    await deps.dispatch({
      Execute: {
        id: "find.refine",
        args: {
          session,
          filter: spec.filter ?? state.resultFilter,
          sort: spec.sort ?? state.resultSort,
          descending: spec.descending ?? state.resultDescending,
        },
      },
    });
    await fetchWindow(0);
    // The cursor keeps its hit (core holds it by id): show the page that
    // holds it now, when the filter still keeps it.
    const at = state.cursorPosition;
    if (state.session === session && at != null && (at < state.offset || at >= state.offset + FIND_WINDOW_LEN)) {
      await fetchWindow(Math.floor(at / FIND_WINDOW_LEN) * FIND_WINDOW_LEN, { pinned: true });
    }
  }

  async function cancel(): Promise<void> {
    stopPolling();
    await deps.dispatch({
      Execute: { id: "find.cancel" },
    });
  }

  async function discard(): Promise<boolean> {
    if (!(await act("discard", cancel))) return false;
    // Timer cancellation cannot stop a status/page response already in flight.
    ++fetchGeneration;
    // A response landing while cancel was pending may have restarted polling.
    stopPolling();
    // Core dropped the search: its results, refinement, text context and
    // what Retry would repeat go with it. The draft stays for a new search.
    stopBackground();
    hidePreview();
    submittedDraft = null;
    lastStartArgs = null;
    commit({
      ...emptySnapshot(state.form, state.advancedOpen, state.extensionGroups, state.selectedCount),
      open: state.open,
      discarded: true,
    });
    return true;
  }

  function requireSession(): number {
    if (state.session == null) throw new Error("no find session to address");
    return state.session;
  }

  async function setCursor(hit: number): Promise<void> {
    const session = requireSession();
    commit({ ...state, cursorHit: hit });
    await deps.dispatch({
      Execute: { id: "find.set_cursor", args: { session, hit } },
    });
  }

  async function jump(hit: number): Promise<boolean> {
    const session = requireSession();
    stopPolling();
    return act(
      "jump",
      () =>
        deps.dispatch({
          Execute: { id: "find.jump", args: { session, hit } },
        }),
      hit,
    );
  }

  async function feedToListbox(): Promise<boolean> {
    stopPolling();
    return act("feed", () =>
      deps.dispatch({
        Execute: { id: "find.feed_to_listbox" },
      }),
    );
  }

  // ------------------------------------------- saved and recent criteria ---

  let savedState: SavedPageState = {
    listed: false,
    entries: [],
    listError: null,
    feedback: null,
    overwriteName: null,
    pending: false,
    notice: null,
    recording: null,
    recent: [],
    recentError: null,
    recordError: null,
    storeError: null,
  };

  function setSaved(partial: Partial<SavedPageState>): void {
    savedState = { ...savedState, ...partial };
    for (const listener of listeners) listener();
  }

  const success = (text: string): SavedFeedback => ({ tone: "success", text });
  const failure = (text: string): SavedFeedback => ({ tone: "error", text });

  /** Read the saved list, then each entry's criteria for its summary. */
  async function readSaved(): Promise<Pick<SavedPageState, "entries" | "listError">> {
    let infos: SavedSearchInfo[];
    try {
      const result = await deps.query("SavedSearches");
      if (!("SavedSearches" in result)) {
        throw new Error(`expected SavedSearches, got ${Object.keys(result)[0]}`);
      }
      infos = result.SavedSearches;
    } catch (err) {
      return { entries: [], listError: savedSearchProblem(err).message };
    }
    const entries = await Promise.all(
      infos.map(async (info): Promise<SavedEntryView> => {
        // One answer lists every criteria; only a core that predates that
        // field (no `criteria`) needs each entry loaded to be summarized.
        if (info.criteria != null) {
          return {
            name: info.name,
            scope: info.scope,
            summary: criteriaSummary(info.criteria),
            unreadable: null,
          };
        }
        try {
          const result = await deps.query({ SavedSearch: { name: info.name } });
          if (!("SavedSearch" in result)) throw new Error("expected SavedSearch");
          return {
            name: info.name,
            scope: info.scope,
            summary: criteriaSummary(result.SavedSearch.criteria),
            unreadable: null,
          };
        } catch (err) {
          return {
            name: info.name,
            scope: info.scope,
            summary: "",
            unreadable: savedSearchProblem(err).message,
          };
        }
      }),
    );
    return { entries, listError: null };
  }

  /** Read the recent history and whether it is being recorded. */
  async function readRecent(): Promise<
    Pick<SavedPageState, "recording" | "recent" | "recentError" | "recordError">
  > {
    try {
      const result = await deps.query("RecentSearches");
      if (!("RecentSearches" in result)) {
        throw new Error(`expected RecentSearches, got ${Object.keys(result)[0]}`);
      }
      const list = result.RecentSearches;
      return {
        recording: list.recording,
        recent: list.entries.map((entry, index) => ({ index, summary: criteriaSummary(entry) })),
        recentError: null,
        recordError: list.record_error ?? null,
      };
    } catch (err) {
      return {
        recording: savedState.recording,
        recent: [],
        recentError: savedSearchProblem(err).message,
        recordError: null,
      };
    }
  }

  async function refreshSaved(): Promise<void> {
    const [saved, recent, storeError] = await Promise.all([
      readSaved(),
      readRecent(),
      deps.storeStatus != null ? deps.storeStatus().catch(() => null) : Promise.resolve(null),
    ]);
    setSaved({ ...saved, ...recent, storeError, listed: true });
  }

  /** Put stored criteria into the draft — the draft only. */
  function adoptCriteria(
    criteria: FindCriteriaDraft,
    rootStates: readonly SavedSearchRootState[],
    label: string,
  ): boolean {
    const loaded = formFromCriteria(criteria, rootStates, state.form);
    if ("error" in loaded) {
      setSaved({ feedback: failure(loaded.error), overwriteName: null });
      return false;
    }
    const unavailable = loaded.form.roots.filter((root) => root.unavailable);
    const gap =
      unavailable.length === 0
        ? ""
        : unavailable.length === 1
          ? ` The saved location ${unavailable[0]!.path} is unavailable — reconnect it before searching.`
          : ` ${unavailable.length} saved locations are unavailable (${unavailable
              .map((root) => root.path)
              .join(", ")}) — reconnect them before searching.`;
    // A field refusal belonged to the draft being replaced; a search's own
    // failure stays.
    commit({
      ...state,
      form: loaded.form,
      error: state.errorField != null ? null : state.error,
      errorField: null,
      errorRoot: null,
    });
    setSaved({
      feedback: null,
      overwriteName: null,
      notice: `Loaded ${label} as a draft — nothing has run. Review the criteria, then Search.${gap}`,
    });
    return true;
  }

  async function loadSaved(name: string): Promise<boolean> {
    try {
      const result = await deps.query({ SavedSearch: { name } });
      if (!("SavedSearch" in result)) throw new Error("expected SavedSearch");
      const draft = result.SavedSearch;
      return adoptCriteria(draft.criteria, draft.roots, `“${draft.name}”`);
    } catch (err) {
      const problem = savedSearchProblem(err);
      setSaved({ feedback: failure(`Not loaded: ${problem.message}`), overwriteName: null });
      // The list on screen is older than the store: read it again.
      if (problem.kind === "unknown_saved") void refreshSaved();
      return false;
    }
  }

  async function loadRecent(index: number): Promise<boolean> {
    try {
      const result = await deps.query({ RecentSearch: { index } });
      if (!("RecentSearch" in result)) throw new Error("expected RecentSearch");
      const draft = result.RecentSearch;
      return adoptCriteria(draft.criteria, draft.roots, "a recent search");
    } catch (err) {
      setSaved({ feedback: failure(`Not loaded: ${savedSearchProblem(err).message}`), overwriteName: null });
      return false;
    }
  }

  /**
   * Run one saved-search / history command, say "working" while core has not
   * answered, and report the outcome only from core's answer. `done` words a
   * confirmed write, `refused` a refusal (given the typed problem).
   */
  async function savedWrite(
    working: string,
    send: () => Promise<unknown>,
    done: string,
    refused: (problem: SavedSearchProblem) => Partial<SavedPageState>,
    reload: "saved" | "recent" | "both",
  ): Promise<boolean> {
    setSaved({ pending: true, feedback: { tone: "progress", text: working }, overwriteName: null });
    try {
      await send();
    } catch (err) {
      setSaved({ pending: false, ...refused(savedSearchProblem(err)) });
      return false;
    }
    const [saved, recent] = await Promise.all([
      reload === "recent" ? null : readSaved(),
      reload === "saved" ? null : readRecent(),
    ]);
    setSaved({ ...(saved ?? {}), ...(recent ?? {}), pending: false, feedback: success(done) });
    return true;
  }

  function savedName(name: string): string {
    const trimmed = name.trim();
    if (!trimmed) setSaved({ feedback: failure("Enter a name for the saved search."), overwriteName: null });
    return trimmed;
  }

  async function duplicateSaved(from: string, name: string): Promise<boolean> {
    const trimmed = savedName(name);
    if (!trimmed) return false;
    return savedWrite(
      `Copying “${from}”…`,
      async () => {
        const result = await deps.query({ SavedSearch: { name: from } });
        if (!("SavedSearch" in result)) throw new Error("expected SavedSearch");
        const draft = result.SavedSearch;
        const built = savedCriteriaArgs(formOfCriteria(draft.criteria, draft.roots, ""));
        if ("error" in built) throw new Error(built.error);
        await deps.dispatch({
          Execute: { id: "find.saved.save", args: { name: trimmed, criteria: built.args } },
        });
      },
      `Saved a copy as “${trimmed}”.`,
      problem => ({ feedback: failure(`Not copied: ${problem.message}`) }),
      "saved",
    );
  }

  async function saveCurrent(name: string, overwrite = false): Promise<boolean> {
    const trimmed = savedName(name);
    if (!trimmed) return false;
    const form = state.form;
    await Promise.all(rootTexts(form).map(text => rootReads.get(text)));
    if (state.form !== form) {
      setSaved({ feedback: failure("Not saved: the criteria changed. Review them and save again."), overwriteName: null });
      return false;
    }
    if (rootTexts().some(text => aliasPaths().has(text))) {
      setSaved({ feedback: failure("Not saved: replace alias roots with their resolved folder paths before saving. Your search and results are kept."), overwriteName: null });
      return false;
    }
    const invalidRoot = rootTexts().map(text => validateRootPath(text)).find(problem => problem != null);
    if (invalidRoot != null) {
      setSaved({ feedback: failure(`Not saved: ${invalidRoot}`), overwriteName: null });
      return false;
    }
    const built = savedCriteriaArgs(state.form);
    if ("error" in built) {
      setSaved({ feedback: failure(`Not saved: ${built.error}`), overwriteName: null });
      return false;
    }
    return savedWrite(
      `Saving “${trimmed}”…`,
      () =>
        deps.dispatch({
          Execute: {
            id: "find.saved.save",
            args: { name: trimmed, criteria: built.args, ...(overwrite ? { overwrite: true } : {}) },
          },
        }),
      overwrite
        ? `Replaced “${trimmed}” with the current criteria. Your results are unchanged.`
        : `Saved “${trimmed}”. Your results are unchanged.`,
      (problem) =>
        problem.kind === "name_taken"
          ? {
              feedback: failure(`A saved search named “${trimmed}” already exists.`),
              overwriteName: trimmed,
            }
          : { feedback: failure(`Not saved: ${problem.message}`) },
      "saved",
    );
  }

  function renameSaved(name: string, newName: string): Promise<boolean> {
    const next = newName.trim();
    if (next === "") {
      setSaved({ feedback: failure("Enter a name for the saved search."), overwriteName: null });
      return Promise.resolve(false);
    }
    return savedWrite(
      `Renaming “${name}”…`,
      () => deps.dispatch({ Execute: { id: "find.saved.rename", args: { name, new_name: next } } }),
      `Renamed “${name}” to “${next}”.`,
      (problem) => ({
        feedback: failure(
          problem.kind === "name_taken"
            ? `A saved search named “${next}” already exists.`
            : `Not renamed: ${problem.message}`,
        ),
      }),
      "saved",
    );
  }

  function deleteSaved(name: string): Promise<boolean> {
    return savedWrite(
      `Deleting “${name}”…`,
      () => deps.dispatch({ Execute: { id: "find.saved.delete", args: { name } } }),
      `Deleted “${name}”. Your current search and results are unchanged.`,
      (problem) => ({ feedback: failure(`Not deleted: ${problem.message}`) }),
      "saved",
    );
  }

  function clearRecent(): Promise<boolean> {
    return savedWrite(
      "Clearing recent searches…",
      () => deps.dispatch({ Execute: { id: "find.recent.clear" } }),
      "Recent searches cleared.",
      (problem) => ({ feedback: failure(`Not cleared: ${problem.message}`) }),
      "recent",
    );
  }

  function setRecording(enabled: boolean): Promise<boolean> {
    return savedWrite(
      enabled ? "Turning on recent searches…" : "Turning off recent searches…",
      () => deps.dispatch({ UpdateSettings: { record_recent_searches: enabled } }),
      enabled
        ? "Recent searches are on. Searches you run from now on are remembered here."
        : "Recent searches are off, and the history was cleared.",
      (problem) => ({
        feedback: failure(
          `Could not turn recent searches ${enabled ? "on" : "off"}: ${problem.message}`,
        ),
      }),
      "recent",
    );
  }

  function resetCriteria(root?: string): void {
    commit({
      ...state,
      form: defaultFindForm(root ?? state.form.root),
      error: state.errorField != null ? null : state.error,
      errorField: null,
      errorRoot: null,
    });
    setSaved({
      notice: null,
      overwriteName: null,
      feedback: success("Criteria reset to the defaults. Your results are unchanged."),
    });
  }

  /** A refusal that belonged to the folder list is spent once the list changes. */
  function withoutRootRefusal(): Pick<FindSnapshot, "error" | "errorField" | "errorRoot"> {
    return state.errorField === "root"
      ? { error: null, errorField: null, errorRoot: null }
      : { error: state.error, errorField: state.errorField, errorRoot: state.errorRoot };
  }

  function addRoot(entry: FindPaneFolder | null): boolean {
    const edit = withRootAdded(state.form, entry, aliasPaths());
    if ("error" in edit) {
      commit({ ...state, error: edit.error, errorField: "root", errorRoot: null });
      return false;
    }
    commit({ ...state, form: { ...state.form, ...edit }, ...withoutRootRefusal() });
    return true;
  }

  function removeRoot(index: number): void {
    commit({
      ...state,
      form: { ...state.form, ...withRootRemoved(state.form, index) },
      ...withoutRootRefusal(),
    });
  }

  function setOpen(open: boolean): void {
    if (!open) for (const [text, owner] of rootTargets) { owner.retire(); rootPreviews.delete(text); rootTargets.delete(text); }
    if (open) {
      hiddenWatch = false;
      stopBackground();
    }
    commit({ ...state, open });
    if (!open) {
      stopPolling();
    }
  }

  return {
    rootPathPreview: (text) => rootPreviews.get(text) ?? null,
    openHit: async (id, hit) => deps.dispatch({
      Execute: { id, args: { find_session: requireSession(), find_hit: hit.hit } },
    }),
    showRootTarget,
    cancelRootTarget,
    saved: () => ({ ...savedState, entries: [...savedState.entries], recent: [...savedState.recent] }),
    refreshSaved,
    duplicateSaved,
    saveCurrent,
    loadSaved,
    loadRecent,
    renameSaved,
    deleteSaved,
    clearRecent,
    setRecording,
    resetCriteria,
    snapshot: () => ({
      ...state,
      hits: [...state.hits],
    }),
    dialogMemory: () => ({ ...dialogMemory }),
    rememberDialog: (memory) => {
      dialogMemory = { ...dialogMemory, ...memory };
    },
    hide,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    setForm: (partial) => {
      const clearIndexError = partial.index != null && state.errorField === "index";
      commit({
        ...state,
        form: { ...state.form, ...partial },
        ...(clearIndexError ? { error: null, errorField: null } : {}),
      });
    },
    loadExtensionGroups,
    loadSelection,
    refresh,
    retry,
    loadSkipped,
    prefillRoot: (root) => {
      commit({ ...state, form: { ...state.form, root } });
    },
    loadIndexDefault: async () => {
      const result = await deps.query("Settings");
      if ("Settings" in result) {
        indexDefault = result.Settings.find?.use_system_index ?? "auto";
        notify();
      }
    },
    indexDefault: () => indexDefault ?? "auto",
    indexStatus: (roots) => readFindIndexStatus(deps.query, roots),
    searchFolders,
    addRoot,
    removeRoot,
    setAdvancedOpen: (open) => {
      commit({ ...state, advancedOpen: open });
    },
    setOpen,
    start,
    stop,
    resume,
    page,
    refine,
    preview: () => ({ ...previewState }),
    showPreview,
    hidePreview,
    stopPolling,
    onFindUpdated,
    cancel,
    discard,
    setCursor,
    jump,
    feedToListbox,
  };
}

// ------------------------------------------------------ F3 text context ---

/** Why a hit has no text context, in the dialog's words. */
export const PREVIEW_UNSUPPORTED_LABEL: Record<FindPreviewUnsupported, string> = {
  folder: "This is a folder, so there is no text to preview.",
  binary: "This file looks binary, so it has no text preview.",
  image: "This is an image, so it has no text preview.",
  document: "Documents such as PDF or office files have no plain-text preview.",
};

/**
 * A preview line's text cut into plain and matched runs. Core's spans are
 * UTF-8 byte offsets into the line; they are mapped onto the string's own
 * (UTF-16) indices here, and a span that does not land on a character
 * boundary is left unmarked rather than mis-marked.
 */
export function previewSegments(
  text: string,
  matches: readonly { start: number; end: number }[],
): NameSegment[] {
  if (matches.length === 0) return text === "" ? [] : [{ text, mark: false }];
  // Byte offset of every character boundary → its string index.
  const indexOfByte = new Map<number, number>();
  let byte = 0;
  let index = 0;
  for (const char of text) {
    indexOfByte.set(byte, index);
    byte += new TextEncoder().encode(char).length;
    index += char.length;
  }
  indexOfByte.set(byte, index);
  const segments: NameSegment[] = [];
  let at = 0;
  for (const span of [...matches].sort((a, b) => a.start - b.start)) {
    const start = indexOfByte.get(span.start);
    const end = indexOfByte.get(span.end);
    if (start == null || end == null || start < at || end <= start) continue;
    if (start > at) segments.push({ text: text.slice(at, start), mark: false });
    segments.push({ text: text.slice(start, end), mark: true });
    at = end;
  }
  if (at < text.length) segments.push({ text: text.slice(at), mark: false });
  return segments;
}

/** "Line N, column C" of a text preview's first match, or null without one. */
export function previewLocation(content: FindPreviewContent): string | null {
  if (content.kind !== "text" || content.match_line == null) return null;
  const line = content.lines.find((entry) => entry.line === content.match_line);
  const span = line?.matches?.[0];
  if (line == null || span == null) return `Line ${content.match_line + 1}`;
  const before = previewSegments(line.text, [span])[0];
  const column = before != null && !before.mark ? before.text.length + 1 : 1;
  return `Line ${content.match_line + 1}, column ${column}`;
}

/** Which lines a text preview shows and how much of the file was read. */
export function previewBounds(content: FindPreviewContent): string {
  if (content.kind !== "text") return "";
  const parts: string[] = [];
  if (content.content_searched && content.match_line == null) {
    parts.push("No match in the text read");
  }
  const first = content.lines[0];
  const last = content.lines.at(-1);
  parts.push(
    first == null || last == null
      ? "No text"
      : first.line === last.line
        ? `Line ${first.line + 1}`
        : `Lines ${first.line + 1}–${last.line + 1}`,
  );
  parts.push(
    content.scan_complete
      ? "whole file read"
      : `only the first ${formatBytes(content.scanned_bytes)} read`,
  );
  return parts.join(" · ");
}

/** "N of M matches" while a filter narrows the collected hits, else "M matches". */
export function resultCounts(snap: Pick<FindSnapshot, "filtered" | "collected" | "resultFilter">): string {
  const noun = (n: number) => (n === 1 ? "match" : "matches");
  return snap.resultFilter !== ""
    ? `${snap.filtered} of ${snap.collected} ${noun(snap.collected)}`
    : `${snap.collected} ${noun(snap.collected)}`;
}

/** The sort choices of the result toolbar: key and direction in one value. */
export const RESULT_SORT_CHOICES: { value: string; label: string; sort: FindResultSort; descending: boolean }[] = [
  { value: "discovery:asc", label: "Discovery order", sort: "discovery", descending: false },
  { value: "discovery:desc", label: "Last found first", sort: "discovery", descending: true },
  { value: "name:asc", label: "Name A–Z", sort: "name", descending: false },
  { value: "name:desc", label: "Name Z–A", sort: "name", descending: true },
  { value: "size:asc", label: "Smallest first", sort: "size", descending: false },
  { value: "size:desc", label: "Largest first", sort: "size", descending: true },
  { value: "modified:asc", label: "Oldest first", sort: "modified", descending: false },
  { value: "modified:desc", label: "Newest first", sort: "modified", descending: true },
];

/**
 * Give focus back to whatever opened the dialog (the toolbar's Find files
 * button, a pane's rows, …) — when it is still in the document and actually
 * takes focus; otherwise `fallback` (the active pane's rows). Focus must
 * never be left on a node the dialog took with it.
 */
export function returnFindFocus(
  target: HTMLElement | null | undefined,
  fallback: () => void,
): void {
  if (target != null && target.isConnected) {
    target.focus();
    if (target.ownerDocument.activeElement === target) return;
  }
  fallback();
}

/** Hide the dialog and return focus to the pane. A running search goes on. */
export function dismissFind(deps: { clearOpen: () => void; focusPane: () => void }): void {
  deps.clearOpen();
  deps.focusPane();
}
