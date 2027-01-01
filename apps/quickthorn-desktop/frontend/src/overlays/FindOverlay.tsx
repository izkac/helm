/**
 * Alt+F7 Find files dialog — modal over an active (or about-to-start) find
 * session (workspace-find-redesign, FIND.md "Proposed composition").
 *
 * Layout: a header naming the task with an accessible Close button; main
 * **Search / Advanced / Saved searches** tabs (one tab stop, arrows /
 * Home / End); a page area; and one shared footer carrying the status line
 * and Search/Stop on every page. The Search page puts the everyday criteria
 * in a short left column beside a results region that scrolls on its own, so
 * no criterion can take height from the results. The seven everyday fields —
 * File name, Containing text, Search scope, Maximum depth (directly after
 * scope; empty = unlimited, 0 = the folder's own entries), Search in, Search method and
 * File type (core's extension groups) — fit that column at the standard
 * desktop size; everything else is on Advanced, whose tab label counts its
 * active options (never the everyday ones) and the Search page summarizes
 * them under its fields. Advanced holds the typed criteria core accepts:
 * name mode / target / case, content mode / case / whole words, entry kind,
 * hidden entries, size bounds, a modified age or local calendar range, and
 * basename exclusions with the opt-in common-project preset. A refused
 * criterion — by the dialog (malformed or reversed bounds) or by core
 * (`InvalidFindCriteria`) — is reported on its own field with a linked
 * error, on the page that owns it, which is brought forward and focused;
 * the results on screen are kept. Advanced and Saved scroll independently
 * beside the same results. When the dialog is narrow (its
 * own container width, see `base.css`), Search gets explicit Criteria /
 * Results navigation; a started search shows Results, with an Edit criteria
 * route back.
 *
 * Search in is one folder, or — for a custom location — a list: add the
 * typed folder or either pane's (up to 16, `.`/`..` and relative paths
 * refused on the field, a core refusal of `roots[i]` shown on row i), remove
 * one, with repeats and nested folders flagged (core searches them once) and
 * a remote folder read as its location with the real path to copy. Pane
 * scopes stay scopes and are resolved by core when the search is submitted.
 * File type ticks any number of core's extension groups. Show in pane
 * (`find.feed_to_listbox`) says in its tooltip and accessible description
 * that it feeds every collected match, not just the rows listed here.
 *
 * Pages stay mounted and are only hidden, so drafts and the highlighted hit
 * survive a page change; the result list's scroll offset is remembered and
 * restored explicitly because the browser drops it while hidden. Changing
 * pages never starts a search.
 *
 * Results are one bounded core page (`Query::FindResults`, hits by stable
 * id) rendered as aligned Name / Location / Size / Modified columns: the
 * file name leads (a long one truncates in the middle, keeping its
 * extension), the location is relative to the root the hit was found under
 * in the SUBMITTED query, and the full path is the row's tooltip and the
 * Copy path action. The cursor (click, arrows) is its own treatment,
 * independent of the match highlight, and is kept in core by hit id
 * (`find.set_cursor`); Enter or double-click jumps to that hit
 * (`find.jump {session, hit}` + close + focus). Feed-to-listbox closes after
 * dispatch. Search becomes Stop while a search runs.
 *
 * Leaving never cancels (FIND.md "Four different ways to leave or stop"):
 * the footer's Close, the header X, Escape and a repeated Alt+F7 all HIDE
 * the dialog — no `find.cancel` — and the controller (one per workspace
 * session, owned by the shell) keeps the draft, results, cursor and the
 * edited-draft marker, and remembers the page, the narrow view and the
 * result scroll, so reopening shows the same dialog. A nested surface takes
 * Escape first: the text context, the File type list, a saved search's
 * rename or delete confirmation, the Discard confirmation. On close the
 * element that opened the dialog is handed back to the parent (`onClose`'s
 * `returnFocus`) unless jump/feed moved the panes.
 *
 * Discard search is the one way to end the search from here: a secondary
 * footer action that first says its workspace scope (the search and every
 * pane's Find results go) and only then dispatches `find.cancel`; the
 * dialog says "discarded" once core accepted it and keeps the draft. Jump,
 * Show in pane and Open containing folder close the dialog only after core
 * accepted them. A refused Jump / Show in pane / Stop search / Discard is
 * said in the dialog with Try again — never only logged — and the search,
 * its rows and the dialog stay as they were.
 *
 * States (`findViewState`, from core's outcome and coverage — never the
 * legacy `complete` flag alone) are distinct on screen: Ready invites a
 * search (no empty list), Searching shows progress and Stop search, Stopped
 * keeps its partial rows, Complete needs full coverage, a finished search
 * with gaps counts them by reason with paged skipped details, No matches
 * names the searched location with Edit criteria, Failed names its cause
 * with Retry (the submitted search again), and rows a refresh failed to
 * update stay, dimmed and labelled not refreshed, with their own Retry.
 *
 * The results header names the SUBMITTED query (`FindStatus.query`: its
 * criteria and locations — a remote root as its readable location, the
 * actual path in the tooltip and Copy location), marks a draft that no
 * longer matches it, and never repeats the status: that is the footer's.
 *
 * Above the rows a result toolbar narrows and sorts the COLLECTED hits in
 * core (`find.refine`, debounced; Enter applies at once) — never a filter of
 * the 50 rows on screen — and shows the filtered count beside the collected
 * one, a Clear result filter, and the page range with Previous / Next (also
 * PageUp / PageDown, and the arrows past a page's edge). A page names the
 * view generation it continues; when core's view has moved on the current
 * view is read at the same place instead. A filter that hides every hit
 * says so with Clear result filter; the search and its total stay.
 *
 * F3 (or Preview) opens the highlighted hit's text context below the rows
 * (`Query::FindPreview`, read only while open, addressed by session + hit):
 * its full path, the lines around the first content match with the match
 * marked and located, and how much of the file was read. A late answer for
 * a hit the cursor has left is dropped. A file that changed since the
 * search is flagged as such; a folder, binary, image, document or unreadable
 * file gets an explanation and Open containing folder. The cursor and the
 * list's scroll are untouched; Escape closes the preview first and returns
 * focus to what opened it, and only the next Escape is the dialog's.
 *
 * Presentation rules: every colour/spacing comes from tokens (guarded by
 * `src/styles/no-color-literals.test.ts`), and exactly one visible button
 * carries `shell-overlay__btn--primary`: Jump while hits are on screen,
 * otherwise (no hits, or on Advanced / Saved) the footer's Search / Stop
 * search — the action the dialog is currently about.
 */
import { displayPath, displayPathText, logicalPath } from "../nativePath";
import { isTextEntryKey } from "../keys/textInput";
import { DynamicTargetDetail } from "./DynamicTargetDetail";
import {
  createEffect,
  createMemo,
  createSignal,
  For,
  Match,
  on,
  onCleanup,
  onMount,
  Show,
  Switch,
  type Accessor,
} from "solid-js";

import { configDiagnostics, pickFolder, query } from "../api";
import { dispatch } from "../coreCommandGateway";
import type {
  FindAgeUnit,
  FindContentMode,
  FindHidden,
  FindNameMode,
  FindNameTarget,
  FindPreviewContent,
  FindPreviewLine,
  FindIndexMode,
  FindRoot,
  FindQueryInfo,
  FindResultHit,
  FindScope,
} from "../generated/api";
import { PHOSPHOR_VIEWBOX, phosphorPaths } from "../icons/phosphor";
import { formatBytes, formatModified } from "../panel/format";
import { copyDisplayedPath } from "../queue/transferDetails";
import { findSourceLabels, hasIndexResults, indexAvailabilityLabel } from "./findIndex";
import { closeShellDialog } from "./dialog";
import {
  advancedOptionCount,
  advancedSummary,
  coverageReasons,
  createFindController,
  exclusionSummary,
  FIND_MAX_ROOTS,
  FIND_REFINE_DEBOUNCE_MS,
  FIND_WINDOW_LEN,
  fileTypeSummary,
  findFieldPage,
  findFooterLabel,
  findWorkLabel,
  findRefusalMessage,
  findViewState,
  gitIgnoreCoverageNotes,
  locationsSummary,
  matchPosition,
  nameEllipsisParts,
  PREVIEW_UNSUPPORTED_LABEL,
  previewBounds,
  previewLocation,
  previewSegments,
  relativeHitLocation,
  rootParts,
  RESULT_SORT_CHOICES,
  resultCounts,
  rootLabel,
  rootLabelParts,
  rootNotes,
  showInPaneDescription,
  SKIP_REASON_LABEL,
  splitNameMatch,
  submittedLocations,
  submittedSummary,
  validateRootPath,
  withCommonProjectExclusions,
  type FindController,
  type FindField,
  type FindPreviewState,
  type FindRefineSpec,
  type FindFormState,
  type FindPaneFolder,
  type FindModifiedChoice,
  type NameSegment,
  type FindSnapshot,
  type SavedPageState,
} from "./find";
import { Glyph } from "./Glyph";

export interface FindOverlayProps {
  /**
   * Dialog hidden — every route (Close, the header X, Escape, re-Alt+F7,
   * jump, feed); the search is never cancelled here, so the parent keeps
   * watching it (`FindController.hide`) and a reopen shows it again.
   * `refreshPanes` is true for jump / feed — the commands moved pane-visible
   * state (navigation, fed find-results mode), so the parent must refetch
   * the workspace instead of relying on a stale projection.
   * `returnFocus` is the element that had focus when the dialog opened —
   * where focus goes back to — or null after jump / feed (focus belongs to
   * the pane those moved).
   */
  onClose: (refreshPanes: boolean, returnFocus: HTMLElement | null) => void;
  onViewerOpened?: () => void;
  /** Live path for the Current folder scope. */
  activePanePath?: string;
  /**
   * Each pane's folder — the sources of "Add this pane" / "Add other pane"
   * in the custom folder list, and what Both pane folders names. `null` is a
   * pane that shows no folder (a catalogue, an unavailable place); omitted,
   * the active pane is `activePanePath` and the other pane is unknown.
   */
  panes?: { active?: FindPaneFolder | null; other?: FindPaneFolder | null };
  /**
   * The active pane's tab id — its selection count decides whether the
   * Selected folders scope is available (`Query::SelectionSummary`).
   */
  activeTab?: number;
  /** Injected controller (tests / parent). When omitted, builds via factory. */
  controller?: FindController;
  /**
   * When true, mount resumes a live session instead of waiting for form
   * submit alone — set after `find.start` executed (Alt+F7 chord path).
   */
  resumeOnMount?: boolean;
  /**
   * Core accepted Discard search: the workspace search and every pane's fed
   * results are gone, so the parent refreshes the panes.
   */
  onDiscarded?: () => void;
  /**
   * Core accepted a Jump / Show in pane after the dialog was already hidden
   * (Escape while it was in flight): the panes moved, so the parent
   * refreshes them. While the dialog shows, `onClose(true, …)` says it.
   */
  onPanesChanged?: () => void;
}

/** The dialog's main pages, in tab order. */
type FindPage = "search" | "advanced" | "saved";
/** Which Search column the narrow layout shows. */
type SearchView = "criteria" | "results";

/** Main tab order (arrow / Home / End navigation). */
const PAGES: readonly FindPage[] = ["search", "advanced", "saved"];

/** Local path art keeps results independent of shell lookups and disk reads. */
const fileGlyphs: Record<string, [string, string]> = {
  rs: ["orange", "M9 14l-3 3 3 3m6-6 3 3-3 3m-2-7-2 8"],
  ts: ["blue", "M6 15h5m-2.5 0v6m9-6h-3a1.5 1.5 0 0 0 0 3H16a1.5 1.5 0 0 1 0 3h-3"],
  json: ["purple", "M10 13q-2 0-2 2t-2 2q2 0 2 2t2 2m4-8q2 0 2 2t2 2q-2 0-2 2t-2 2"],
  log: ["green", "M7 14h10M7 17h7M7 20h9"],
  md: ["blue", "M6 20v-6l3 4 3-4v6m4-6v6m-2-2 2 2 2-2"],
  toml: ["yellow", "M6 15h12M6 20h12M10 13v4m4 1v4"],
};

function HitIcon(props: { hit: FindResultHit }) {
  const kind = (): "dir" | "file" | "symlink" =>
    props.hit.is_symlink ? "symlink" : props.hit.is_dir ? "dir" : "file";
  if (kind() === "file") {
    const dot = props.hit.name.lastIndexOf(".");
    const ext = dot > 0 ? props.hit.name.slice(dot + 1).toLowerCase() : "";
    const [color, detail] = Object.hasOwn(fileGlyphs, ext)
      ? fileGlyphs[ext]! : ["muted", "M7 14h10M7 18h7"];
    return (
      <svg class="find-overlay__hit-icon find-overlay__hit-icon--file"
        style={{ color: "var(--file-color-" + color + ")" }}
        viewBox="0 0 24 28" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round" fill="none" aria-hidden="true">
        <path d="M4 2h10l7 7v15a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V4a2 2 0 0 1 1-2Z" />
        <path d={"M14 2v7h7 " + detail} />
      </svg>
    );
  }
  return (
    <svg
      class={`find-overlay__hit-icon find-overlay__hit-icon--${kind()}`}
      viewBox={PHOSPHOR_VIEWBOX}
      fill="currentColor"
      aria-hidden="true"
    >
      <path d={phosphorPaths[kind()]} />
    </svg>
  );
}

/**
 * The literal run of the hit's name the SUBMITTED name pattern matched, as a
 * UTF-16 range — or null when there is nothing honest to mark: no submitted
 * query yet, a relative-path name target (the match may lie in a folder), or
 * a glob/regex pattern without one literal run (see `splitNameMatch`).
 */
function submittedMatch(
  name: string,
  submitted: FindQueryInfo | null,
): { start: number; end: number } | null {
  if (submitted == null || submitted.name_target === "relative_path") return null;
  const parts = splitNameMatch(name, {
    name: submitted.name.text,
    matchCase: submitted.name_match_case ?? submitted.match_case,
    regex: submitted.regex || submitted.name_mode === "regex",
  });
  if (parts == null) return null;
  return { start: parts.pre.length, end: parts.pre.length + parts.match.length };
}

function Segments(props: { parts: NameSegment[] }) {
  return (
    <For each={props.parts}>
      {(part) =>
        part.mark ? <mark class="find-overlay__hit-match">{part.text}</mark> : part.text
      }
    </For>
  );
}

/** The hit's file name: the head truncates, the extension stays; the match
 *  (plain patterns only) is marked across both. */
function HitName(props: { hit: FindResultHit; submitted: FindQueryInfo | null }) {
  const parts = createMemo(() =>
    nameEllipsisParts(props.hit.name, submittedMatch(props.hit.name, props.submitted)),
  );
  return (
    <span class="find-overlay__hit-name">
      <span class="find-overlay__hit-name-head">
        <Segments parts={parts().head} />
      </span>
      <Show when={parts().tail.length > 0}>
        <span class="find-overlay__hit-name-tail">
          <Segments parts={parts().tail} />
        </span>
      </Show>
      <Show when={!props.hit.match_excerpt && matchPosition(props.hit.match_line, props.hit.match_column)}>
        {(position) => <span class="find-overlay__hit-name-tail">{` · Line ${position()}`}</span>}
      </Show>
    </span>
  );
}

/** One line of the F3 text context: its number, then its text with the
 *  search's matches marked. */
function PreviewLine(props: { line: FindPreviewLine; matchLine: number | null }) {
  return (
    <li
      class="find-overlay__preview-line"
      classList={{ "find-overlay__preview-line--match": props.line.line === props.matchLine }}
      data-line={props.line.line}
    >
      <span class="find-overlay__preview-num" aria-hidden="true">
        {props.line.line + 1}
      </span>
      <span class="find-overlay__preview-text">
        {props.line.clipped_start ? "…" : ""}
        <Segments parts={previewSegments(props.line.text, props.line.matches ?? [])} />
        {props.line.clipped_end ? "…" : ""}
      </span>
    </li>
  );
}

/** A text preview's content, or null for an unsupported / unreadable one. */
function textOf(content: FindPreviewContent) {
  return content.kind === "text" ? content : null;
}

const SCOPE_CHOICES: { value: FindScope; label: string }[] = [
  { value: "current_pane", label: "Current folder" },
  { value: "both_panes", label: "Both pane folders" },
  { value: "selected_folders", label: "Selected folders" },
  { value: "custom", label: "Custom location" },
];

/** How a refused dialog action is said (core's reason follows). */
const ACTION_FAILURE: Record<NonNullable<FindSnapshot["actionError"]>["action"], string> = {
  jump: "Could not go to the match",
  feed: "Could not show the matches in the pane",
  stop: "Could not stop the search",
  discard: "The search was not discarded",
};

/** The control each validated field focuses when its error is revealed. */
const FIELD_CONTROL: Record<FindField, string> = {
  index: "find-search-method",
  name: "find-name-input",
  content: "find-content-input",
  maxDepth: "find-max-depth",
  maxArchiveDepth: "find-max-archive-depth",
  skipGitIgnored: "find-skip-git-ignored",
  root: "find-root-input",
  scope: "find-scope",
  fileType: "find-file-type",
  sizeMin: "find-size-min",
  sizeMax: "find-size-max",
  modified: "find-modified",
  modifiedAmount: "find-modified-amount",
  modifiedFrom: "find-modified-from",
  modifiedTo: "find-modified-to",
  excludeFiles: "find-exclude-files",
  excludeFolders: "find-exclude-folders",
};

const MODIFIED_CHOICES: { value: FindModifiedChoice; label: string }[] = [
  { value: "", label: "Any time" },
  { value: "1", label: "Last 24 hours" },
  { value: "7", label: "Last 7 days" },
  { value: "30", label: "Last 30 days" },
  { value: "365", label: "Last 365 days" },
  { value: "within", label: "Within the last…" },
  { value: "older_than", label: "Older than…" },
  { value: "range", label: "Between dates…" },
];

const AGE_UNITS: { value: FindAgeUnit; label: string }[] = [
  { value: "hours", label: "hours" },
  { value: "days", label: "days" },
  { value: "weeks", label: "weeks" },
  { value: "months", label: "months" },
  { value: "years", label: "years" },
];

/**
 * The Find controller over the live core. The shell builds ONE per workspace
 * session and hands it to every mount of the dialog, so hiding keeps the
 * search, draft and place, and the statusbar can watch a hidden search.
 */
export function createWorkspaceFindController(): FindController {
  return createFindController({
    query,
    dispatch,
    storeStatus: async () => (await configDiagnostics()).savedSearchesError ?? null,
  });
}

export function FindOverlay(props: FindOverlayProps) {
  const controller = props.controller ?? createWorkspaceFindController();

  const [tick, setTick] = createSignal(0);
  const [busy, setBusy] = createSignal(false);
  /** Where the dialog was when it was hidden: it reopens there. */
  const remembered = controller.dialogMemory();
  const [page, setPage] = createSignal<FindPage>(remembered.page);
  const [view, setView] = createSignal<SearchView>(remembered.view);
  const [pickerError, setPickerError] = createSignal<string | null>(null);
  const [pickingFolder, setPickingFolder] = createSignal(false);
  const [typesError, setTypesError] = createSignal<string | null>(null);
  const [skippedOpen, setSkippedOpen] = createSignal(false);
  const [hitOpenError, setHitOpenError] = createSignal<string | null>(null);
  const [indexPreferenceLoaded, setIndexPreferenceLoaded] = createSignal(false);
  const [historyOpen, setHistoryOpen] = createSignal(false);

  function toggleHistory() {
    if (historyOpen()) {
      setHistoryOpen(false);
      return;
    }
    setHistoryOpen(true);
    void controller.refreshSaved().then(() => {
      if (historyOpen()) dialogRef?.querySelector<HTMLButtonElement>("#find-history button")?.focus();
    });
  }

  function historyKeys(event: KeyboardEvent) {
    if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
    event.preventDefault();
    event.stopPropagation();
    const items = Array.from(dialogRef?.querySelectorAll<HTMLButtonElement>("#find-history button:enabled") ?? []);
    const current = items.findIndex(item => item === document.activeElement);
    const next = current + (event.key === "ArrowDown" ? 1 : -1);
    items.at(next === items.length ? 0 : next)?.focus();
  }

  /** The File type checklist is expanded. */
  const [typesOpen, setTypesOpen] = createSignal(false);
  /** The Saved page's name field, and which row is being renamed / deleted. */
  let saveInput: HTMLInputElement | undefined;
  const [copyFrom, setCopyFrom] = createSignal<string>();
  const [savedName, setSavedName] = createSignal("");
  const [renaming, setRenaming] = createSignal<string | null>(null);
  const [renameDraft, setRenameDraft] = createSignal("");
  const [deleting, setDeleting] = createSignal<string | null>(null);
  /** The Discard search confirmation (its scope said) is showing. */
  const [discardOpen, setDiscardOpen] = createSignal(false);
  let dialogRef: HTMLDialogElement | undefined;
  let composing = false;
  let rootInput: HTMLInputElement | undefined;
  let nameInputRef: HTMLInputElement | undefined;
  let typesToggleRef: HTMLButtonElement | undefined;
  let discardRef: HTMLButtonElement | undefined;
  let listRef: HTMLUListElement | undefined;
  const tabRefs: Partial<Record<FindPage, HTMLButtonElement>> = {};
  /** True when the close follows jump/feed — panes must refetch (see props). */
  let closeRefreshPanes = false;
  /** Focus owner when the dialog opened — handed back on close. */
  let invoker: HTMLElement | null = null;
  /** The result list's offset while it is hidden (the browser drops it). */
  let resultsScrollTop = remembered.scrollTop;

  const snap: Accessor<FindSnapshot> = createMemo(() => {
    tick();
    return controller.snapshot();
  });

  /** The Saved page's controller state (list, recent history, feedback, notice). */
  const saved: Accessor<SavedPageState> = createMemo(() => {
    tick();
    return controller.saved();
  });

  /** The F3 text context's state (controller-held, request-scoped). */
  const preview: Accessor<FindPreviewState> = createMemo(() => {
    tick();
    return controller.preview();
  });
  /** What opened the text context — focus goes back there when it closes. */
  let previewTrigger: HTMLElement | null = null;
  /** The result filter as typed; core's applied filter is `snap().resultFilter`. */
  const [refineText, setRefineText] = createSignal(controller.snapshot().resultFilter);
  let refineTimer: ReturnType<typeof setTimeout> | null = null;
  let refineInputRef: HTMLInputElement | undefined;

  onMount(() => {
    // Repaint on every controller state change — the background poll loop
    // included. Without this the footer froze at the first window and the
    // Start/Stop label went stale the moment the walk outlived one paint.
    onCleanup(controller.subscribe(() => setTick((n) => n + 1)));
    const active = document.activeElement;
    invoker = active instanceof HTMLElement && active !== document.body ? active : null;
    dialogRef?.showModal();
    // Reopened: the result list is back where it was when the dialog hid.
    if (listRef && resultsShown(page(), view())) listRef.scrollTop = resultsScrollTop;
    // Whatever the modal focused by itself (its first control, the header's
    // Close) is not a user's choice — the name field still gets focus.
    const modalFocus = document.activeElement;
    // Spec: focus lands in the name field when the panel opens. The mount
    // resume sets busy, which DISABLES the inputs — a focus() queued during
    // that window silently no-ops and the dialog opens focusing nothing. So
    // focus is retried after the resume settles, but only when nothing in
    // the dialog took focus meanwhile.
    const focusNameIfIdle = () => {
      const current = document.activeElement;
      if (
        current == null
        || current === document.body
        || current === dialogRef
        || current === invoker
        || current === modalFocus
      ) {
        nameInputRef?.focus();
      }
    };
    // Do not probe even briefly when Settings is about to supply an explicit Off.
    void controller.loadIndexDefault().then(() => setIndexPreferenceLoaded(true)).catch(() => undefined);
    const outsideHistory = (event: PointerEvent) => {
      if (historyOpen() && !(event.target as Element).closest?.(".find-overlay__name-field")) setHistoryOpen(false);
    };
    document.addEventListener("pointerdown", outsideHistory, true);
    onCleanup(() => document.removeEventListener("pointerdown", outsideHistory, true));
    // File type choices come from core's versioned extension-group table.
    void controller.loadExtensionGroups().catch((err) => {
      setTypesError(err instanceof Error ? err.message : String(err));
    });
    // Whether Selected folders can apply: an unknown count leaves it offered
    // (core still refuses an empty selection on the Search scope field).
    if (props.activeTab != null) {
      void controller
        .loadSelection(props.activeTab)
        .catch((err) => console.error("selection summary failed", err));
    }
    if (props.resumeOnMount) {
      // NOT run(): the mount probe is not a user action, and run()'s busy
      // flag disables the whole form for the dialog's first beat — real
      // fills/focus landing in that window were silently refused. The
      // subscription repaints when the probe settles.
      void controller
        .resume()
        .catch((err) => console.error("find resume probe failed", err))
        .then(() => queueMicrotask(focusNameIfIdle));
    }
    queueMicrotask(focusNameIfIdle);
  });

  onCleanup(() => {
    if (refineTimer != null) clearTimeout(refineTimer);
    controller.hidePreview();
    controller.stopPolling();
    controller.setOpen(false);
  });

  async function run(op: () => Promise<void>) {
    setBusy(true);
    try {
      await op();
    } finally {
      setTick((n) => n + 1);
      setBusy(false);
    }
  }

  /** Whether the result list is on screen for the given page/view. */
  function resultsShown(p: FindPage, v: SearchView): boolean {
    return !narrowLayout() || (p === "search" && v === "results");
  }

  /**
   * Whether the dialog is in its narrow stacked layout, kept up to date by the
   * size of the dialog so nothing asks for a style while results are being drawn.
   */
  const [narrow, setNarrow] = createSignal(false);
  onMount(() => {
    setNarrow(narrowLayout());
    if (typeof ResizeObserver === "undefined" || !dialogRef) return;
    const observer = new ResizeObserver(() => setNarrow(narrowLayout()));
    observer.observe(dialogRef);
    onCleanup(() => observer.disconnect());
  });

  function narrowLayout(): boolean {
    const nav = dialogRef?.querySelector<HTMLElement>(".find-overlay__views");
    return nav != null && getComputedStyle(nav).display !== "none";
  }

  /** Change page/view, carrying the result list's offset across the hide. */
  function showSearchState(nextPage: FindPage, nextView: SearchView) {
    const wasShown = resultsShown(page(), view());
    const willBeShown = resultsShown(nextPage, nextView);
    if (wasShown && !willBeShown && listRef) resultsScrollTop = listRef.scrollTop;
    setPage(nextPage);
    setView(nextView);
    if (!wasShown && willBeShown && listRef) {
      listRef.scrollTop = resultsScrollTop;
    }
  }

  function selectPage(next: FindPage, focusTab = false) {
    setHistoryOpen(false);
    if (next !== "saved" && copyFrom()) {
      setCopyFrom(undefined);
      setSavedName("");
    }
    if (next !== page()) showSearchState(next, view());
    // The list is core's, not a copy from when the dialog opened.
    if (next === "saved") {
      void controller.refreshSaved().catch((err) => console.error("saved searches refresh failed", err));
    }
    if (focusTab) tabRefs[next]?.focus();
  }

  function onTabsKeyDown(event: KeyboardEvent) {
    const order = PAGES;
    const at = order.indexOf(page());
    let next: number | null = null;
    if (event.key === "ArrowRight") next = (at + 1) % order.length;
    else if (event.key === "ArrowLeft") next = (at - 1 + order.length) % order.length;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = order.length - 1;
    if (next == null) return;
    event.preventDefault();
    event.stopPropagation();
    selectPage(order[next]!, true);
  }

  function onViewsKeyDown(event: KeyboardEvent) {
    if (event.key !== "ArrowRight" && event.key !== "ArrowLeft" && event.key !== "Home" && event.key !== "End") {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    const next: SearchView =
      event.key === "Home" ? "criteria" : event.key === "End" ? "results" : view() === "criteria" ? "results" : "criteria";
    showSearchState("search", next);
    dialogRef?.querySelector<HTMLElement>(`#find-view-${next}`)?.focus();
  }

  /**
   * Load stored criteria into the draft and, when it worked, go to Search
   * with the name field focused. Never starts a search; on a refusal the
   * Saved page stays in front with the reason.
   */
  async function loadInto(op: () => Promise<boolean>, name = "") {
    const loaded = await op();
    setTick((n) => n + 1);
    if (!loaded) return;
    setCopyFrom(undefined);
    setSavedName(name);
    showSearchState("search", "criteria");
    queueMicrotask(() => nameInputRef?.focus());
  }

  /** The Overwrite button is offered for the name that was just refused as taken. */
  const overwriteOffered = () => {
    const taken = saved().overwriteName;
    return !copyFrom() && taken != null && taken === savedName().trim();
  };

  function beginSave(from?: string) {
    if (page() !== "saved") selectPage("saved");
    if (from || copyFrom()) setSavedName(from ? `${from} copy` : "");
    setCopyFrom(from);
    queueMicrotask(() => { saveInput?.focus(); saveInput?.select(); });
  }

  async function saveNamed(overwrite: boolean) {
    const name = overwrite ? (saved().overwriteName ?? "") : savedName();
    const source = copyFrom();
    const ok = source ? await controller.duplicateSaved(source, name) : await controller.saveCurrent(name, overwrite);
    if (ok) {
      setSavedName("");
      setCopyFrom(undefined);
    }
  }

  async function renameNamed(from: string) {
    if (await controller.renameSaved(from, renameDraft())) setRenaming(null);
  }

  async function deleteNamed(name: string) {
    await controller.deleteSaved(name);
    setDeleting(null);
  }

  function resetCriteria() {
    controller.resetCriteria(props.activePanePath == null ? undefined : displayPath(props.activePanePath));
    setTick((n) => n + 1);
  }

  function editCriteria() {
    showSearchState("search", "criteria");
    nameInputRef?.focus();
  }

  /**
   * Record the page, the narrow view and the result scroll in the
   * controller before the dialog hides — while the list still has its
   * offset (a closed dialog's list has none in the browser).
   */
  function rememberPlace() {
    if (resultsShown(page(), view()) && listRef) resultsScrollTop = listRef.scrollTop;
    controller.rememberDialog({ page: page(), view: view(), scrollTop: resultsScrollTop });
  }

  /** Hide the dialog (never a cancel — see the component doc). */
  function requestClose(refreshPanes = false) {
    closeRefreshPanes = refreshPanes;
    rememberPlace();
    closeShellDialog(dialogRef);
  }

  function onDialogClose() {
    const refreshPanes = closeRefreshPanes;
    closeRefreshPanes = false;
    props.onClose(refreshPanes, refreshPanes ? null : invoker);
  }

  /**
   * Search from any page. Accepted: Search → Results. Refused on one field:
   * bring its page (and on narrow layouts the Criteria column) forward and
   * focus it; the results on screen stay.
   */
  async function startSearch() {
    await run(() => controller.start());
    const after = controller.snapshot();
    if (after.errorField != null) {
      const owner = findFieldPage(after.errorField);
      showSearchState(owner, owner === "search" ? "criteria" : view());
      // A refusal of one listed folder is that row's: focus its Remove.
      const row =
        after.errorField === "root" && after.errorRoot != null
          ? dialogRef?.querySelectorAll<HTMLElement>('[data-testid="find-loaded-roots"] > li')[after.errorRoot]
          : undefined;
      (
        row?.querySelector<HTMLElement>('[data-testid="find-root-remove"]') ??
        dialogRef?.querySelector<HTMLElement>(`[data-testid="${FIELD_CONTROL[after.errorField]}"]`)
      )?.focus();
      return;
    }
    if (after.error == null) {
      if (narrow()) showSearchState("search", "results");
      else if (page() !== "search") showSearchState("search", view());
    }
    keepFocusInside();
  }

  /**
   * Starting a search disables the form while it is accepted, which drops a
   * focused field to the page body (UX-01). Focus stays in the dialog: on
   * the result list when it is shown, else back on the name field.
   */
  function keepFocusInside() {
    queueMicrotask(() => {
      const active = document.activeElement;
      if (active != null && active !== document.body && active !== dialogRef && dialogRef?.contains(active)) return;
      if (listRef != null && !listRef.hidden && listRef.isConnected) listRef.focus();
      else nameInputRef?.focus();
    });
  }

  /** The refusal message when it is about `field`, else null. */
  function fieldError(field: FindField): string | null {
    return snap().errorField === field ? snap().error : null;
  }

  /** `aria-invalid` / `aria-describedby` linking a control to its field's error. */
  function invalidProps(field: FindField, errorId: string) {
    const invalid = fieldError(field) != null;
    return { "aria-invalid": invalid, "aria-describedby": invalid ? errorId : undefined };
  }

  /** Change draft criteria and repaint. */
  function edit(partial: Partial<FindFormState>) {
    controller.setForm(partial);
    setTick((n) => n + 1);
  }

  /** Pin both case boxes to what they show before one of them changes, so
   *  name and content case stay independent (see `contentMatchCase`). */
  function setCase(which: "name" | "content", checked: boolean) {
    const contentCase = form().contentMatchCase ?? form().matchCase;
    edit(
      which === "name"
        ? { matchCase: checked, contentMatchCase: contentCase }
        : { contentMatchCase: checked },
    );
  }

  /** Name mode radios keep the legacy regex flag in step (it wins on the wire). */
  function chooseNameMode(mode: FindNameMode) {
    edit({ nameMode: mode, regex: mode === "regex" });
  }

  /** The name mode the draft asks for (the legacy regex flag wins). */
  const nameMode = (): FindNameMode => (form().regex ? "regex" : form().nameMode);

  /** Selected folders cannot apply: the active pane has nothing selected. */
  const noSelection = () => snap().selectedCount === 0;

  /**
   * Jump is the action the dialog is about while hits are on screen; on
   * every other page (or with no hits) Search / Stop search is. Exactly one
   * visible button carries the primary treatment.
   */
  const jumpIsPrimary = createMemo(
    () => hasHits() && (!narrow() || (page() === "search" && view() === "results")),
  );

  // The controller outlives the dialog. Only Current folder follows the
  // active pane on reopen or when loading a pane-relative saved search.
  createEffect(() => {
    const draft = snap().form;
    if (draft.scope !== "current_pane" || props.activePanePath == null) return;
    const root = displayPath(props.activePanePath);
    if (root !== draft.root) controller.prefillRoot(root);
  });

  async function browseFolder() {
    setPickerError(null);
    setPickingFolder(true);
    try {
      const path = await pickFolder("Choose folder to search");
      if (path == null || !dialogRef?.open) return;
      if (loadedRoots()) addFolder({ path });
      else edit({ scope: "custom", root: displayPath(path), roots: [] });
      rootInput?.focus();
    } catch {
      setPickerError("Could not open the folder picker. Type a path in Search in.");
    } finally {
      setPickingFolder(false);
    }
  }

  /** Scope change: the current folder is the active pane's, refilled. */
  function chooseScope(scope: FindScope) {
    setPickerError(null);
    if (scope === "current_pane" && props.activePanePath != null) {
      controller.setForm({ scope, root: displayPath(props.activePanePath), roots: [] });
    } else {
      controller.setForm({ scope, roots: [] });
    }
    setTick((n) => n + 1);
  }

  /**
   * A custom folder list is in the draft (added one by one, or loaded): it
   * is the search's location, and Search in holds only the next folder to add.
   */
  const loadedRoots = () => form().scope === "custom" && form().roots.length > 0;

  /** The list is full: nothing more can be added until a folder is removed. */
  const atRootLimit = () => form().roots.length >= FIND_MAX_ROOTS;

  /** Each pane's folder, when it shows one. */
  const activeFolder = (): FindPaneFolder | null =>
    props.panes != null
      ? (props.panes.active ?? null)
      : props.activePanePath != null
        ? { path: props.activePanePath }
        : null;
  const otherFolder = (): FindPaneFolder | null => props.panes?.other ?? null;

  // Keep the final directory readable without moving a user's caret.
  function showRootEnd() {
    if (rootInput && document.activeElement !== rootInput) rootInput.scrollLeft = rootInput.scrollWidth;
  }
  const rootText = createMemo(() => snap().form.root);
  const criteriaVisible = createMemo(() => page() === "search" && (!narrow() || view() === "criteria"));
  createEffect(on([rootText, criteriaVisible], ([, visible]) => {
    if (visible) queueMicrotask(showRootEnd);
  }));

  const driveRoot = () => {
    const folder = activeFolder();
    if (!folder || folder.remote) return undefined;
    return displayPath(folder.path).match(/^[A-Za-z]:[\\/]/)?.[0];
  };

  const searchMethod = () => {
    tick();
    return snap().form.index ?? controller.indexDefault();
  };
  const indexRoots = createMemo(() => {
    const draft = snap().form;
    if (draft.index == null && !indexPreferenceLoaded()) return null;
    if (searchMethod() === "off" || (searchMethod() === "auto" &&
        (draft.content !== "" || draft.maxDepth.trim() === "0" || draft.skipGitIgnored ||
          draft.searchArchives || draft.regex || draft.nameMode === "regex" || draft.nameTarget !== "name"))) return null;
    let roots: Pick<FindRoot, "path" | "remote">[];
    if (draft.scope === "selected_folders") roots = [];
    else if (draft.scope === "both_panes") {
      roots = [activeFolder(), otherFolder()].filter((root): root is FindPaneFolder => root != null);
    } else {
      roots = draft.scope === "custom" && draft.roots.length > 0 ? draft.roots : [{ path: draft.root }];
    }
    return JSON.stringify(roots.flatMap(({ path, remote }) => {
      const preview = controller.rootPathPreview(path);
      const logical = preview?.destination?.display ?? logicalPath(path.trim());
      return validateRootPath(logical) == null ? [{ path: logical, ...(remote != null ? { remote } : {}) }] : [];
    }));
  });
  const [indexStatus, setIndexStatus] = createSignal<Awaited<ReturnType<FindController["indexStatus"]>> | null>(null);
  const [indexStatusFailed, setIndexStatusFailed] = createSignal(false);
  createEffect(on(indexRoots, (roots, previous) => {
    let current = true;
    setIndexStatus(previous => previous == null ? null : { ...previous, roots: [] });
    setIndexStatusFailed(false);
    if (roots == null) {
      setIndexStatus(null);
      return;
    }
    const read = () => {
      void controller.indexStatus(JSON.parse(roots)).then(
        status => { if (current) setIndexStatus(status); },
        () => { if (current) setIndexStatusFailed(true); },
      );
    };
    const timer = setTimeout(read, previous == null ? 0 : 180);
    onCleanup(() => { current = false; clearTimeout(timer); });
  }));
  const sources = createMemo(() => findSourceLabels(snap().coverage, snap().query));

  /** Add a folder to the list; refusals appear on the Search in field. */
  function addFolder(entry: FindPaneFolder | null) {
    controller.addRoot(entry);
    setTick((n) => n + 1);
  }

  function removeFolder(index: number) {
    controller.removeRoot(index);
    setTick((n) => n + 1);
  }

  /** Notes for repeated / nested folders, one per listed row. */
  const notes = () => rootNotes(form().roots);

  /** The row a core or dialog refusal is about, if it is one row's. */
  const rowRefusal = (index: number): string | null =>
    (snap().errorField === "root" && snap().errorRoot === index ? snap().error : null) ?? rootPreviewError(form().roots[index]?.path ?? "");

  /** The Search in field's own refusal — not a row's. */
  const rootFieldError = (): string | null =>
    pickerError() ?? (snap().errorField === "root" && snap().errorRoot == null ? snap().error : null) ?? rootPreviewError(form().root);

  function rootPreviewError(text: string): string | null {
    snap();
    const preview = controller.rootPathPreview(text);
    const availability = preview?.destination?.availability;
    return preview?.error ?? (availability?.kind === "not_connected" ? `${availability.label} is not connected. Open the connection first.` : null);
  }

  function rootPreviewLabel(text: string): string | null {
    snap();
    const resolution = controller.rootPathPreview(text)?.resolution;
    return resolution ? `${resolution.label} · ${resolution.text} → ${resolution.display}${resolution.connection_label ? ` · ${resolution.connection_label}` : ""}` : null;
  }
  function rootDynamic(text: string) {
    snap();
    const failure = controller.rootPathPreview(text)?.aliasFailure;
    return failure?.kind === "dynamic_target" && failure.error.kind === "needs_resolution" ? { template: failure.error.template, class: "file_system" as const } : null;
  }

  /** File types: core's groups, then any chosen id core no longer offers. */
  const typeChoices = () => {
    const groups = snap().extensionGroups;
    const known = new Set(groups.map((group) => group.id));
    return [
      ...groups.map((group) => ({ id: group.id, label: group.label, offered: true })),
      ...form()
        .fileTypes.filter((id) => !known.has(id))
        // Until the table has loaded nothing can be called unknown.
        .map((id) => ({ id, label: id, offered: groups.length === 0 })),
    ];
  };

  function chooseFileType(id: string, checked: boolean) {
    const current = form().fileTypes;
    edit({ fileTypes: checked ? [...current.filter((entry) => entry !== id), id] : current.filter((entry) => entry !== id) });
  }

  /** Escape closes an open File type list before the dialog sees it. */
  function onTypesKeyDown(event: KeyboardEvent) {
    if (event.key !== "Escape" || !typesOpen()) return;
    event.preventDefault();
    event.stopPropagation();
    setTypesOpen(false);
    typesToggleRef?.focus();
  }

  /** Enter beside a list adds the typed folder instead of searching. */
  function onRootKeyDown(event: KeyboardEvent) {
    if (isTextEntryKey(event, composing)) return;
    if (event.key !== "Enter" || !loadedRoots() || form().root.trim() === "") return;
    event.preventDefault();
    event.stopPropagation();
    addFolder(null);
  }

  /** Search in shows the folder only for scopes that search one typed folder. */
  function paneResolvedScope(): boolean {
    return form().scope === "both_panes" || form().scope === "selected_folders";
  }

  function onFormSubmit(event: Event) {
    event.preventDefault();
    if (composing || busy()) return;
    void startSearch();
  }

  /** Folders the submitted search resolved to — the location basis. */
  function submittedRoots(): string[] {
    const submitted = snap().query;
    if (submitted == null) return [];
    const roots = submitted.roots?.map((root) => root.path.text) ?? [];
    return roots.length > 0 ? roots : [submitted.root.text];
  }

  /** The highlighted hit: the cursor when it is on this page, else the first. */
  function highlighted(): FindResultHit | null {
    const hits = snap().hits;
    const cursor = snap().cursorHit;
    return hits.find((hit) => hit.hit === cursor) ?? hits[0] ?? null;
  }

  /** The DOM id of a hit's option — the listbox's active descendant. */
  const optionId = (hit: number) => `find-option-${hit}`;

  /** Put the cursor on a hit — locally at once, and in core by hit id. */
  function moveCursor(hit: number) {
    void controller
      .setCursor(hit)
      .catch((err) => console.error("find.set_cursor failed", err));
    setTick((n) => n + 1);
  }

  function stepCursor(delta: 1 | -1) {
    const hits = snap().hits;
    const current = highlighted();
    if (current == null) return;
    const at = hits.indexOf(current);
    // Past a page's edge the arrows turn the page, landing on its near row.
    if (at + delta >= hits.length && hasNextPage()) {
      void turnPage(1, "first");
      return;
    }
    if (at + delta < 0 && hasPreviousPage()) {
      void turnPage(-1, "last");
      return;
    }
    const next = hits[Math.min(hits.length - 1, Math.max(0, at + delta))];
    if (next != null && next.hit !== snap().cursorHit) moveCursor(next.hit);
  }

  const hasPreviousPage = () => snap().offset > 0;
  const hasNextPage = () => snap().offset + snap().hits.length < snap().filtered;

  /**
   * Show the previous / next page of the refined view (core's, by view
   * generation). `land` puts the cursor on the new page's first or last row
   * (the arrows); the buttons leave the cursor on its hit.
   */
  async function turnPage(direction: 1 | -1, land: "first" | "last" | null = null) {
    const s = snap();
    if (s.loading || busy() || s.failed) return;
    if (direction > 0 ? !hasNextPage() : !hasPreviousPage()) return;
    const offset = Math.max(0, s.offset + direction * FIND_WINDOW_LEN);
    try {
      await run(() => controller.page(offset));
    } catch (err) {
      console.error("find result page failed", err);
      return;
    }
    const hits = snap().hits;
    const target = land === "first" ? hits[0] : land === "last" ? hits.at(-1) : null;
    if (target != null) moveCursor(target.hit);
    if (listRef) listRef.scrollTop = land === "last" ? listRef.scrollHeight : 0;
  }

  // ------------------------------------------------ result refinement ---

  /** Core's refined view differs from the plain collected set. */
  const filterActive = () => snap().resultFilter !== "";

  /** The toolbar belongs to a search with collected hits on the Search page. */
  const toolbarShown = () => snap().session != null && !snap().failed && snap().collected > 0;

  /** A filter hides every collected hit: say so instead of an empty list. */
  const refineEmpty = () => toolbarShown() && filterActive() && snap().filtered === 0;

  /** Why core refused the last filter / sort, next to the field; null once one is accepted or the text changes. */
  const [refineError, setRefineError] = createSignal<string | null>(null);

  async function refineResults(spec: FindRefineSpec) {
    try {
      await run(() => controller.refine(spec));
      setRefineError(null);
    } catch (err) {
      console.error("find.refine failed", err);
      // What is on screen is core's last answer; say the text was not applied.
      setRefineError(findRefusalMessage(err));
    }
  }

  function cancelPendingRefine() {
    if (refineTimer != null) {
      clearTimeout(refineTimer);
      refineTimer = null;
    }
  }

  /** Typing narrows after a pause; Enter (below) applies at once. */
  function onRefineInput(event: InputEvent & { currentTarget: HTMLInputElement }) {
    const text = event.currentTarget.value;
    setRefineText(text);
    setRefineError(null);
    cancelPendingRefine();
    refineTimer = setTimeout(() => {
      refineTimer = null;
      void refineResults({ filter: text });
    }, FIND_REFINE_DEBOUNCE_MS);
  }

  function onRefineKeyDown(event: KeyboardEvent) {
    if (event.key !== "Enter") return;
    event.preventDefault();
    event.stopPropagation();
    cancelPendingRefine();
    void refineResults({ filter: refineText() });
  }

  function clearResultFilter() {
    cancelPendingRefine();
    setRefineText("");
    setRefineError(null);
    void refineResults({ filter: "" });
    refineInputRef?.focus();
  }

  function chooseSort(value: string) {
    const choice = RESULT_SORT_CHOICES.find((entry) => entry.value === value);
    if (choice == null) return;
    void refineResults({ sort: choice.sort, descending: choice.descending });
  }

  function sortHeading(key: "name" | "size" | "modified", label: string) {
    const active = () => snap().resultSort === key;
    return (
      <button type="button" classList={{ "find-overlay__order": active() }}
        data-testid={"find-sort-" + key}
        aria-label={"Sort by " + label + (active() ? snap().resultDescending ? ", descending" : ", ascending" : "")}
        onClick={() => chooseSort(key + (active() && !snap().resultDescending ? ":desc" : ":asc"))}>
        {label}{active() ? snap().resultDescending ? " ↓" : " ↑" : ""}
      </button>
    );
  }

  /** The sort choice core applied. */
  const sortValue = () => `${snap().resultSort}:${snap().resultDescending ? "desc" : "asc"}`;

  // Core's applied filter is what the field shows unless the user is typing
  // (a new search resets it; a reopened dialog shows the live one).
  // Only when core's filter CHANGED: a refused filter leaves it as it was and
  // the typed text stays (marked as not applied).
  let lastApplied = snap().resultFilter;
  createEffect(
    on(
      () => snap().resultFilter,
      (applied) => {
        if (applied === lastApplied) return;
        lastApplied = applied;
        if (refineTimer == null) setRefineText(applied);
      },
    ),
  );

  // ------------------------------------------------------ text context ---

  const previewOpen = () => preview().open;

  /** The hit the text context is for, as the rows on screen show it. */
  const previewHit = (): FindResultHit | null => {
    const id = preview().hit;
    return id == null ? null : (snap().hits.find((hit) => hit.hit === id) ?? null);
  };

  function openPreview(trigger: HTMLElement | null) {
    const hit = highlighted();
    if (hit == null || snap().failed) return;
    previewTrigger = trigger;
    void controller.showPreview(hit.hit).catch((err) => console.error("find preview failed", err));
    setTick((n) => n + 1);
  }

  /** Close the text context and give focus back to what opened it. */
  function closePreview() {
    controller.hidePreview();
    setTick((n) => n + 1);
    const trigger = previewTrigger;
    previewTrigger = null;
    const target = trigger != null && trigger.isConnected ? trigger : listRef;
    target?.focus();
  }

  function togglePreview(trigger: HTMLElement | null) {
    if (previewOpen()) closePreview();
    else openPreview(trigger);
  }

  // The context follows the highlighted hit (arrows, clicks, a new page).
  createEffect(
    on(
      () => highlighted()?.hit,
      (hit) => {
        if (!previewOpen() || hit == null || hit === preview().hit) return;
        void controller.showPreview(hit).catch((err) => console.error("find preview failed", err));
      },
    ),
  );

  function openContainingFolder() {
    const id = preview().hit;
    if (id != null) void jumpToHit(previewHit()?.hit ?? id);
  }

  /** A walk the backend still owns: started, not complete, not failed. */
  function searching(): boolean {
    const s = snap();
    return !s.complete && !s.failed && (s.polling || s.loading);
  }

  const knownWork = () => {
    const work = snap().progress?.content;
    return work?.discovery_complete && work.discovered > 0 ? work : undefined;
  };
  const workWidth = () => {
    const work = knownWork();
    return work ? 100 * work.processed / work.discovered + "%" : undefined;
  };

  /** Where the find stands (ready, searching, stopped, complete, …). */
  const viewState = () => findViewState(snap());

  /** The hit list is on screen unless a state panel speaks for it. */
  const listShown = () => !["ready", "empty", "failed", "error"].includes(viewState()) && !refineEmpty();

  /** Gaps in what the search covered, one label per reason — none for a
   *  failed search, whose failure is its own state. */
  const gapReasons = () => {
    const coverage = snap().coverage;
    return coverage == null || viewState() === "failed" ? [] : coverageReasons(coverage, snap().query);
  };
  const gitIgnoreNotes = () => {
    const coverage = snap().coverage;
    return coverage == null || snap().failed ? "" : gitIgnoreCoverageNotes(coverage, snap().query).join(" · ");
  };

  /** Retry repeats the submitted search: possible once one was recorded. */
  const canRetry = () => snap().retryable;

  async function retrySearch() {
    try {
      await run(() => controller.retry());
    } catch (err) {
      console.error("find retry failed", err);
    }
  }

  async function searchFolders() {
    const previous = snap().session;
    await run(() => controller.searchFolders());
    const after = controller.snapshot();
    if (after.session !== previous && after.session != null) {
      showSearchState("search", "results");
      props.onPanesChanged?.();
    }
    keepFocusInside();
  }

  async function loadSkipped(offset: number) {
    try {
      await run(() => controller.loadSkipped(offset));
    } catch (err) {
      console.error("find skipped details failed", err);
    }
  }

  async function toggleSkipped() {
    const open = !skippedOpen();
    setSkippedOpen(open);
    if (open) await loadSkipped(0);
  }

  /** Hits on screen — drives the one-primary-button rule and Jump/Feed. */
  function hasHits(): boolean {
    return !snap().failed && snap().hits.length > 0;
  }

  /**
   * Run one dialog action with the form busy; core's refusal lands in the
   * snapshot's `actionError` (shown with Try again). Resolves whether core
   * accepted it.
   */
  async function perform(op: () => Promise<boolean>): Promise<boolean> {
    setBusy(true);
    try {
      return await op();
    } finally {
      setTick((n) => n + 1);
      setBusy(false);
    }
  }

  /**
   * Core accepted a Jump / Show in pane, which moved a pane. Still showing:
   * close (the parent refetches). Hidden while the command was in flight
   * (Escape, Close): the dialog is already gone, so only ask the parent to
   * refresh the panes.
   */
  function panesMoved() {
    if (dialogRef?.open) requestClose(true);
    else props.onPanesChanged?.();
  }

  /**
   * Try again repeats the refused action the controller recorded — derived
   * from its state, so it works in whichever mount shows the alert (a
   * refusal outlives hide and reopen). A Jump is retried for the same hit,
   * and only while the same search is on screen.
   */
  const actionRetryable = (): boolean => {
    const problem = snap().actionError;
    if (problem == null) return false;
    return problem.action !== "jump" || (problem.hit != null && problem.session === snap().session);
  };

  function retryAction() {
    const problem = snap().actionError;
    if (problem == null || !actionRetryable()) return;
    if (problem.action === "jump") void jumpToHit(problem.hit!);
    else if (problem.action === "feed") void feedHits();
    else if (problem.action === "stop") void stopSearch();
    else void confirmDiscard();
  }

  async function jumpTo(hit: FindResultHit | null) {
    if (hit == null) return;
    await jumpToHit(hit.hit);
  }

  async function jumpToHit(hit: number) {
    if (snap().failed) return;
    if (await perform(() => controller.jump(hit))) panesMoved();
  }

  const canOpenHit = () => {
    const hit = highlighted();
    return hit != null && !hit.is_dir && !snap().failed && !snap().stale && !busy();
  };

  async function openHighlighted(id: "view.open" | "file.edit") {
    const hit = highlighted();
    if (hit == null || !canOpenHit()) return;
    setHitOpenError(null);
    await perform(async () => {
      try {
        await controller.openHit(id, hit);
        if (id === "view.open" && props.onViewerOpened != null) {
          requestClose();
          props.onViewerOpened();
        }
        return true;
      } catch (error) {
        setHitOpenError(findRefusalMessage(error));
        return false;
      }
    });
  }

  function copyHighlightedPath() {
    const hit = highlighted();
    if (hit == null) return;
    void copyDisplayedPath(hit.path).catch((err) => console.error("copy path failed", err));
  }

  async function feedHits() {
    if (await perform(() => controller.feedToListbox())) panesMoved();
  }

  async function stopSearch() {
    await perform(() => controller.stop());
  }

  function openDiscard() {
    setDiscardOpen(true);
    // Keep is the safe default under the keyboard.
    queueMicrotask(() => dialogRef?.querySelector<HTMLElement>('[data-testid="find-discard-keep"]')?.focus());
  }

  function closeDiscard() {
    setDiscardOpen(false);
    discardRef?.focus();
  }

  async function confirmDiscard() {
    setDiscardOpen(false);
    if (await perform(() => controller.discard())) {
      props.onDiscarded?.();
      showSearchState("search", "criteria");
      nameInputRef?.focus();
    }
  }

  function onScrollerScroll(event: Event) {
    const el = event.currentTarget as HTMLElement;
    if (el.scrollHeight - el.scrollTop - el.clientHeight > 48) return;
    const s = snap();
    if (s.loading || busy() || s.failed) return;
    if (s.offset + s.hits.length >= s.filtered) return;
    void run(() => controller.page(s.offset + FIND_WINDOW_LEN));
  }

  /** "51–100 of 121" — where the page on screen sits in the refined view. */
  const pageRange = () => {
    const s = snap();
    // Clamped: while a page turn is in flight the offset has moved ahead of
    // the rows still on screen.
    const last = Math.min(s.offset + s.hits.length, s.filtered);
    return `${Math.min(s.offset + 1, last)}–${last} of ${s.filtered}`;
  };

  function onKeyDown(event: KeyboardEvent) {
    if (isTextEntryKey(event, composing)) { event.stopPropagation(); return; }
    // Re-Alt+F7 while open: chords are suppressed; hide (never cancel) so
    // a later reopen shows the same search.
    if (event.key === "F7" && event.altKey) {
      event.preventDefault();
      event.stopPropagation();
      requestClose();
      return;
    }
    if (event.key === "Escape") {
      if (historyOpen()) {
        event.preventDefault();
        event.stopPropagation();
        setHistoryOpen(false);
        nameInputRef?.focus();
        return;
      }
      // Nested Escape: an open text context closes first (focus back to
      // what opened it); the dialog keeps its search, results and cursor.
      if (previewOpen() && resultsShown(page(), view())) {
        event.preventDefault();
        event.stopPropagation();
        closePreview();
        return;
      }
      // The Discard confirmation is answered with Keep.
      if (discardOpen()) {
        event.preventDefault();
        event.stopPropagation();
        closeDiscard();
        return;
      }
      // A saved search's delete confirmation is the next nested surface.
      if (deleting() != null && page() === "saved") {
        event.preventDefault();
        event.stopPropagation();
        setDeleting(null);
        return;
      }
      // Nothing nested owns it: the native dialog runs cancel→close, which
      // hides (never cancels) the search. Record where the dialog is while
      // the result list still has its offset.
      rememberPlace();
      return;
    }
    const target = event.target as HTMLElement | null;
    if (event.key === "F4" && !event.altKey && !event.ctrlKey && !event.shiftKey && !event.metaKey
        && resultsShown(page(), view()) && target?.closest("#find-results-region")) {
      event.preventDefault();
      event.stopPropagation();
      void openHighlighted("file.edit");
      return;
    }
    if (event.key === "F3") {
      // F3 previews the highlighted hit from anywhere in the results.
      if (!resultsShown(page(), view()) || !target?.closest("#find-results-region")) return;
      event.preventDefault();
      event.stopPropagation();
      togglePreview(document.activeElement instanceof HTMLElement ? document.activeElement : null);
      return;
    }
    if ((event.key === "PageDown" || event.key === "PageUp") && target?.closest("[data-testid='find-results']")) {
      event.preventDefault();
      void turnPage(event.key === "PageDown" ? 1 : -1);
      return;
    }
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      // Arrows on Advanced and Saved belong to their controls. Tabs
      // own their arrows, and inside a select or a number field arrows
      // change the value, not the hit.
      if (!resultsShown(page(), view())) return;
      if (page() !== "search" && !target?.closest("#find-results-region")) return;
      if (target?.closest("select, [role='tablist'], input[type='number']")) {
        return;
      }
      event.preventDefault();
      stepCursor(event.key === "ArrowDown" ? 1 : -1);
      return;
    }
    if (event.key === "Enter") {
      // Enter in a criteria form submits it (onFormSubmit); Enter on the
      // result list jumps to the highlighted hit. Anywhere else (a button,
      // a tab) Enter keeps its native meaning.
      if (!target?.closest("[data-testid='find-results']")) return;
      event.preventDefault();
      event.stopPropagation();
      void jumpTo(highlighted());
    }
  }

  const form = createMemo(() => snap().form);

  /** The walk's current directory while searching — rendered as its own
   *  truncatable span so a long path can never break the one-line footer. */
  const footerDir = () => {
    const s = snap();
    if (s.complete || s.failed || s.currentDir == null || s.currentDir === "") {
      return null;
    }
    return s.currentDir;
  };

  return (
    <dialog
      ref={dialogRef}
      class="shell-overlay find-overlay"
      data-testid="find-overlay"
      aria-label="Find files"
      onClose={onDialogClose}
      onKeyDown={onKeyDown}
      onCompositionStart={() => { composing = true; }}
      onCompositionEnd={() => { composing = false; }}
    >
      <header class="shell-overlay__header find-overlay__header">
        <h2 class="shell-overlay__title">Find files</h2>
        <button type="button" class="shell-overlay__btn find-overlay__save" data-testid="find-save-shortcut"
          disabled={saved().pending} onClick={() => beginSave()}>Save search</button>
        <button
          type="button"
          class="find-overlay__close"
          data-testid="find-close"
          aria-label="Close Find dialog"
          title="Close — the search and its results are kept"
          onClick={() => requestClose()}
        >
          <Glyph name="close" class="find-overlay__close-icon" />
        </button>
      </header>

      <div
        class="find-overlay__tabs"
        role="tablist"
        aria-label="Find pages"
        onKeyDown={onTabsKeyDown}
      >
        <button
          type="button"
          role="tab"
          ref={(el) => {
            tabRefs.search = el;
          }}
          id="find-tab-search"
          class="find-overlay__tab"
          data-testid="find-tab-search"
          aria-selected={page() === "search"}
          aria-controls="find-page-search"
          tabIndex={page() === "search" ? 0 : -1}
          onClick={() => selectPage("search")}
        >
          Search
        </button>
        <button
          type="button"
          role="tab"
          ref={(el) => {
            tabRefs.advanced = el;
          }}
          id="find-tab-advanced"
          class="find-overlay__tab"
          data-testid="find-advanced-toggle"
          aria-selected={page() === "advanced"}
          aria-controls="find-page-advanced"
          tabIndex={page() === "advanced" ? 0 : -1}
          onClick={() => selectPage("advanced")}
        >
          Advanced
          <Show when={advancedOptionCount(form()) > 0}>
            <span class="find-overlay__tab-count">{` · ${advancedOptionCount(form())}`}</span>
          </Show>
        </button>
        <button
          type="button"
          role="tab"
          ref={(el) => {
            tabRefs.saved = el;
          }}
          id="find-tab-saved"
          class="find-overlay__tab"
          data-testid="find-tab-saved"
          aria-selected={page() === "saved"}
          aria-controls="find-page-saved"
          tabIndex={page() === "saved" ? 0 : -1}
          onClick={() => selectPage("saved")}
        >
          Saved searches
        </button>
      </div>

      <div class="find-overlay__pages">
        <section
          id="find-page-search"
          class="find-overlay__page find-overlay__search"
          role="tabpanel"
          aria-labelledby="find-tab-search"
          data-view={view()}
          hidden={page() !== "search"}
        >
          <div
            class="find-overlay__views"
            role="tablist"
            aria-label="Search sections"
            onKeyDown={onViewsKeyDown}
          >
            <button
              type="button"
              role="tab"
              id="find-view-criteria"
              class="find-overlay__view"
              aria-selected={view() === "criteria"}
              aria-controls="find-criteria"
              tabIndex={view() === "criteria" ? 0 : -1}
              onClick={() => showSearchState("search", "criteria")}
            >
              Criteria
            </button>
            <button
              type="button"
              role="tab"
              id="find-view-results"
              class="find-overlay__view"
              aria-selected={view() === "results"}
              aria-controls="find-results-region"
              tabIndex={view() === "results" ? 0 : -1}
              onClick={() => showSearchState("search", "results")}
            >
              {`Results (${snap().total})`}
            </button>
          </div>

          <div class="find-overlay__columns">
            <form
              id="find-criteria"
              class="find-overlay__criteria"
              data-testid="find-form"
              aria-label="Search criteria"
              onSubmit={onFormSubmit}
            >
              <div class="find-overlay__field">
                {/* What a load left in the draft; part of the first field so
                    the column stays fields + the Advanced summary. */}
                <Show when={saved().notice}>
                  {(notice) => (
                    <p class="find-overlay__notice" data-testid="find-draft-notice" role="status">
                      {notice()}
                    </p>
                  )}
                </Show>
                <label class="find-overlay__label" for="find-name-input">
                  File name
                </label>
                <div class="find-overlay__input-wrap find-overlay__name-field" onFocusOut={(event) => {
                  if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget as Node | null)) setHistoryOpen(false);
                }}>
                  <svg class="find-overlay__prefix" aria-hidden="true" viewBox={PHOSPHOR_VIEWBOX} fill="currentColor">
                    <path d={phosphorPaths.magnifyingGlass} />
                  </svg>
                  <input
                    id="find-name-input"
                    ref={nameInputRef}
                    class="shell-overlay__filter find-overlay__control"
                    type="text"
                    autocomplete="off"
                    spellcheck={false}
                    placeholder="*.rs; README*"
                    value={form().name}
                    data-testid="find-name-input"
                    {...invalidProps("name", "find-name-error")}
                    onInput={(e) => edit({ name: e.currentTarget.value })}
                  />
                  <button type="button" class="find-overlay__inline" data-testid="find-recent-toggle"
                    aria-label="Recent searches" title="Recent searches" aria-expanded={historyOpen()}
                    aria-controls="find-history" onClick={toggleHistory}>
                    <svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round">
                      <path d="M3 4v6h6M3 10a9 9 0 1 1 1 7M12 7v5l4 2" />
                    </svg>
                  </button>
                  <Show when={historyOpen()}>
                    <div class="find-overlay__history" id="find-history" onKeyDown={historyKeys} role="group" aria-label="Recent searches">
                      <strong>Recent searches</strong>
                      <Show when={saved().recentError || !saved().recent.length}>
                        <span>{saved().recentError ?? (saved().recording === false ? "Recent searches are off." : saved().listed ? "No recent searches yet." : "Loading…")}</span>
                      </Show>
                      <For each={saved().recent}>{entry =>
                        <button type="button" data-testid="find-history-load" disabled={saved().pending}
                          onClick={() => { setHistoryOpen(false); void loadInto(() => controller.loadRecent(entry.index)); }}>
                          {entry.summary}
                        </button>}
                      </For>
                      <button type="button" onClick={() => { selectPage("saved"); queueMicrotask(() =>
                        dialogRef?.querySelector<HTMLButtonElement>('[data-testid="find-recent-section"] button:not(:disabled)')?.focus()); }}>
                        Manage recent searches
                      </button>
                    </div>
                  </Show>
                </div>
                <Show when={fieldError("name")}>
                  {(message) => (
                    <p class="find-overlay__field-error" id="find-name-error" data-testid="find-name-error" role="alert">
                      {message()}
                    </p>
                  )}
                </Show>
              </div>

              <div class="find-overlay__field">
                <label class="find-overlay__label" for="find-content-input">
                  Containing text
                </label>
                <div class="find-overlay__input-wrap">
                  <svg class="find-overlay__prefix" aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7">
                    <path d="M3 7V4h18v3M12 4v16M8 20h8" />
                  </svg>
                  <input
                    id="find-content-input"
                    class="shell-overlay__filter find-overlay__control"
                    type="text"
                    autocomplete="off"
                    spellcheck={false}
                    placeholder="text inside files…"
                    value={form().content}
                    data-testid="find-content-input"
                    {...invalidProps("content", "find-content-error")}
                    onInput={(e) => edit({ content: e.currentTarget.value })}
                  />
                  <div class="find-overlay__inline">
                    <button type="button" title="Match text case" aria-label="Match text case"
                      aria-pressed={form().contentMatchCase ?? form().matchCase}
                      onClick={() => setCase("content", !(form().contentMatchCase ?? form().matchCase))}>Aa</button>
                    <button type="button" title="Regular expression" aria-label="Regular expression"
                      disabled={form().contentMode === "not_contains"}
                      aria-pressed={form().contentMode === "regex"}
                      onClick={() => edit({ contentMode: form().contentMode === "regex" ? "contains" : "regex" })}>.*</button>
                  </div>
                </div>
                <Show when={fieldError("content")}>
                  {(message) => (
                    <p class="find-overlay__field-error" id="find-content-error" data-testid="find-content-error" role="alert">
                      {message()}
                    </p>
                  )}
                </Show>
              </div>

              <div class="find-overlay__field">
                <label class="find-overlay__label" for="find-scope">
                  Search scope
                </label>
                <select
                  id="find-scope"
                  class="find-overlay__select"
                  data-testid="find-scope"
                  value={form().scope}
                  aria-invalid={fieldError("scope") != null}
                  aria-describedby={fieldError("scope") != null ? "find-scope-error" : undefined}
                  onChange={(e) => chooseScope(e.currentTarget.value as FindScope)}
                >
                  <For each={SCOPE_CHOICES}>
                    {(choice) => {
                      // Selected folders needs a selection; say why it is off.
                      const unavailable = () => choice.value === "selected_folders" && noSelection();
                      return (
                        <option value={choice.value} disabled={unavailable()}>
                          {unavailable() ? `${choice.label} (none selected)` : choice.label}
                        </option>
                      );
                    }}
                  </For>
                </select>
                <Show when={fieldError("scope")}>
                  {(message) => (
                    <p class="find-overlay__field-error" id="find-scope-error" data-testid="find-scope-error" role="alert">
                      {message()}
                    </p>
                  )}
                </Show>
              </div>

              <div class="find-overlay__field">
                <label class="find-overlay__label" for="find-max-depth">
                  Maximum depth
                </label>
                <input
                  id="find-max-depth"
                  class="shell-overlay__filter find-overlay__control"
                  type="number"
                  min="0"
                  placeholder="Unlimited"
                  title="0 searches only the folder's own entries; empty means unlimited"
                  value={form().maxDepth}
                  data-testid="find-max-depth"
                  aria-invalid={fieldError("maxDepth") != null}
                  aria-describedby={fieldError("maxDepth") != null ? "find-max-depth-error" : "find-depth-hint"}
                  onInput={(e) => {
                    controller.setForm({ maxDepth: e.currentTarget.value });
                    setTick((n) => n + 1);
                  }}
                />
                <Show when={!fieldError("maxDepth")}>
                  <span class="find-overlay__hint" title="Leave blank for all levels. Enter 0 for this folder only." id="find-depth-hint" data-testid="find-depth-hint">
                    {form().maxDepth.trim() === "" ? "All levels" : Number(form().maxDepth) === 0
                      ? "This folder only" : `${form().maxDepth} level${Number(form().maxDepth) === 1 ? "" : "s"} down`}
                  </span>
                </Show>
                <Show when={fieldError("maxDepth")}>
                  {(message) => (
                    <p class="find-overlay__field-error" id="find-max-depth-error" data-testid="find-max-depth-error" role="alert">
                      {message()}
                    </p>
                  )}
                </Show>
              </div>

              <div class="find-overlay__field">
                <label class="find-overlay__label" for="find-root-input">
                  Search in
                </label>
                <div class="find-overlay__root-row">
                  <svg class="find-overlay__prefix" aria-hidden="true" viewBox={PHOSPHOR_VIEWBOX} fill="currentColor"><path d={phosphorPaths.dir} /></svg>
                  <input
                    id="find-root-input"
                    autocomplete="off"
                    ref={rootInput}
                    onBlur={() => queueMicrotask(showRootEnd)}
                    title={paneResolvedScope() ? undefined : form().root}
                    class="shell-overlay__filter find-overlay__control"
                    type="text"
                    value={paneResolvedScope() ? "" : form().root}
                    placeholder={
                      form().scope === "both_panes"
                        ? "Both pane folders — resolved when you search"
                        : form().scope === "selected_folders"
                          ? "Selected folders — resolved when you search"
                          : loadedRoots()
                            ? "Folder to add to the list"
                            : "Folder to search"
                    }
                    data-testid="find-root-input"
                    aria-invalid={rootFieldError() != null}
                    aria-describedby={[rootFieldError() != null ? "find-root-error" : "", rootPreviewLabel(form().root) ? "find-root-alias-preview" : ""].filter(Boolean).join(" ") || undefined}
                    onKeyDown={onRootKeyDown}
                    onInput={(e) => {
                      setPickerError(null);
                      if (loadedRoots()) {
                        // Beside a list, typing is the next folder to add.
                        controller.setForm({ root: e.currentTarget.value });
                      } else {
                        // Typing a folder is choosing a custom location.
                        controller.setForm({ root: e.currentTarget.value, scope: "custom", roots: [] });
                      }
                      setTick((n) => n + 1);
                    }}
                  />
                  <button
                    type="button"
                    class="find-overlay__quiet-btn"
                    data-testid="find-root-browse"
                    disabled={pickingFolder() || atRootLimit()}
                    title={loadedRoots() ? "Add a folder to the search" : "Choose folder to search"}
                    onClick={() => void browseFolder()}
                  >
                    Browse…
                  </button>
                  <button
                    type="button"
                    class="find-overlay__quiet-btn"
                    data-testid="find-root-current"
                    disabled={props.activePanePath == null}
                    title="Search the active pane's folder"
                    onClick={() => chooseScope("current_pane")}
                  >
                    Current pane
                  </button>
                  <Show when={driveRoot()}>{root =>
                    <button type="button" class="find-overlay__quiet-btn" data-testid="find-drive"
                      onClick={() => edit({ scope: "custom", root: root(), roots: [] })}>
                      Current drive ({root()})
                    </button>
                  }</Show>
                </div>
                {/* A custom search is a list: add the typed folder, or either
                    pane's; core resolves pane scopes when the search is sent. */}
                <Show when={form().scope === "custom"}>
                  <div class="find-overlay__root-actions" role="group" aria-label="Add a folder to the search">
                    <button
                      type="button"
                      class="find-overlay__quiet-btn"
                      data-testid="find-root-add"
                      disabled={atRootLimit()}
                      title="Add the folder typed above to the list"
                      onClick={() => addFolder(null)}
                    >
                      Add folder
                    </button>
                    <button
                      type="button"
                      class="find-overlay__quiet-btn"
                      data-testid="find-root-add-active"
                      disabled={atRootLimit() || activeFolder() == null}
                      title={
                        activeFolder() == null
                          ? "The active pane shows no folder to add"
                          : `Add the active pane's folder: ${displayPath(activeFolder()!.path)}`
                      }
                      onClick={() => addFolder(activeFolder())}
                    >
                      Add this pane
                    </button>
                    <button
                      type="button"
                      class="find-overlay__quiet-btn"
                      data-testid="find-root-add-other"
                      disabled={atRootLimit() || otherFolder() == null}
                      title={
                        otherFolder() == null
                          ? "The other pane shows no folder to add"
                          : `Add the other pane's folder: ${displayPath(otherFolder()!.path)}`
                      }
                      onClick={() => addFolder(otherFolder())}
                    >
                      Add other pane
                    </button>
                  </div>
                </Show>
                <Show when={paneResolvedScope()}>
                  <p class="find-overlay__hint" data-testid="find-scope-folders">
                    {form().scope === "both_panes"
                      ? `Searches ${
                          [activeFolder(), otherFolder()]
                            .filter((folder): folder is FindPaneFolder => folder != null)
                            .map(rootLabel)
                            .join(" and ") || "both pane folders"
                        } — resolved when you search.`
                      : "Searches the folders selected in the active pane — resolved when you search."}
                  </p>
                </Show>
                <Show when={rootPreviewLabel(form().root)}>
                  {(label) => <p class="find-overlay__hint" id="find-root-alias-preview" data-testid="find-root-alias-preview" role="status">{label()}</p>}
                </Show>
                <Show when={rootDynamic(form().root)}>{dynamic => <DynamicTargetDetail dynamic={dynamic()} detail={controller.rootPathPreview(form().root)?.dynamicDetail}
                  onShow={() => void controller.showRootTarget(form().root)} onCancel={() => controller.cancelRootTarget(form().root)} />}</Show>
                <Show when={loadedRoots()}>
                  <p class="find-overlay__roots-count" data-testid="find-roots-count">
                    {`${form().roots.length} folder${form().roots.length === 1 ? "" : "s"}`}
                  </p>
                  <ul class="find-overlay__loaded-roots" data-testid="find-loaded-roots" aria-label="Folders to search">
                    <For each={form().roots}>
                      {(root, index) => (
                        <li
                          class="find-overlay__loaded-root"
                          data-testid="find-root-row"
                          data-path={root.path}
                          data-state={root.unavailable ? "unavailable" : "available"}
                          title={displayPath(root.path)}
                        >
                          {/* The folder leads and stays whole; where it is
                              (parent path, or a remote's protocol and
                              endpoint) truncates with an ellipsis. */}
                          <span class="find-overlay__loaded-path" title={rootLabel(root)}>
                            <bdi class="find-overlay__loaded-name">{rootLabelParts(root).name}</bdi>{" "}
                            <span class="find-overlay__loaded-parent">{rootLabelParts(root).parent}</span>
                          </span>
                          <Show when={root.unavailable}>
                            <span class="find-overlay__loaded-tag find-overlay__loaded-tag--unavailable">
                              unavailable — reconnect it first
                            </span>
                          </Show>
                          <Show when={notes()[index()]}>
                            {(note) => (
                              <span class="find-overlay__loaded-tag" data-testid="find-root-note" title={note()}>
                                {note()}
                              </span>
                            )}
                          </Show>
                          <button
                            type="button"
                            class="find-overlay__quiet-btn find-overlay__root-btn"
                            data-testid="find-root-copy"
                            aria-label={`Copy path of ${displayPath(root.path)}`}
                            title={`Copy ${displayPath(root.path)}`}
                            onClick={() =>
                              void copyDisplayedPath(displayPath(root.path)).catch((err) => console.error("copy path failed", err))
                            }
                          >
                            Copy
                          </button>
                          <button
                            type="button"
                            class="find-overlay__quiet-btn find-overlay__root-btn"
                            data-testid="find-root-remove"
                            aria-label={`Remove ${displayPath(root.path)}`}
                            onClick={() => removeFolder(index())}
                          >
                            Remove
                          </button>
                          <Show when={rootPreviewLabel(root.path)}>
                            {(label) => <p class="find-overlay__hint" data-testid="find-root-row-alias-preview">{label()}</p>}
                          </Show>
                          <Show when={rootDynamic(root.path)}>{dynamic => <DynamicTargetDetail dynamic={dynamic()} detail={controller.rootPathPreview(root.path)?.dynamicDetail}
                            onShow={() => void controller.showRootTarget(root.path)} onCancel={() => controller.cancelRootTarget(root.path)} />}</Show>
                          <Show when={rowRefusal(index())}>
                            {(message) => (
                              <p class="find-overlay__field-error find-overlay__root-error" data-testid="find-root-row-error" role="alert">
                                {message()}
                              </p>
                            )}
                          </Show>
                        </li>
                      )}
                    </For>
                  </ul>
                  <Show when={atRootLimit()}>
                    <p class="find-overlay__hint" data-testid="find-roots-limit" role="status">
                      {`A search can cover at most ${FIND_MAX_ROOTS} folders — remove one to add another.`}
                    </p>
                  </Show>
                </Show>
                <Show when={rootFieldError()}>
                  {(message) => (
                    <p class="find-overlay__field-error" id="find-root-error" data-testid="find-root-error" role="alert">
                      {message()}
                    </p>
                  )}
                </Show>
              </div>

              <div class="find-overlay__field">
                <label class="find-overlay__label" for="find-search-method">Search method</label>
                <div class="find-overlay__input-wrap">
                  <svg class="find-overlay__prefix" aria-hidden="true" viewBox="0 0 24 24" stroke="currentColor" stroke-width="1.7" fill="none">
                    <path d="M14 2 4 14h7l-1 8 10-13h-7z" />
                  </svg>
                  <select
                    id="find-search-method"
                    class="find-overlay__select"
                    data-testid="find-search-method"
                    aria-invalid={fieldError("index") != null}
                    aria-describedby={fieldError("index") ? "find-index-availability find-index-error" : "find-index-availability"}
                    onChange={event => edit({ index: event.currentTarget.value as FindIndexMode })}
                  >
                    <option value="off" selected={searchMethod() === "off"}>Search folders</option>
                    <option value="auto" selected={searchMethod() === "auto"}>Auto</option>
                    <option value="require" selected={searchMethod() === "require"}>Index only</option>
                  </select>
                </div>
                <div class="find-overlay__hint find-overlay__index-availability" id="find-index-availability" data-testid="find-index-availability" role="status" hidden={searchMethod() === "off"}>
                  <Show when={indexRoots() != null} fallback={searchMethod() === "auto" ? "Auto · Folder scan" : ""}>
                  <Show when={indexStatus()} fallback={indexStatusFailed() ? "Index availability could not be checked." : "Checking index availability…"}>
                    {status => <>
                      <span>{searchMethod() === "auto" && status().probe.availability.kind === "unavailable"
                        ? "Auto · Folder scan (index unavailable)" : indexAvailabilityLabel(status().probe)}</span>
                      <For each={searchMethod() === "require" ? status().roots ?? [] : []}>{({ root, coverage }) =>
                        <div>{rootLabel(root)} · {coverage.kind === "covered" ? "Covered" : coverage.kind === "not_covered" ? "Not covered" : "Coverage unknown"}</div>
                      }</For>
                      <Show when={form().scope === "selected_folders"}>
                        <div>Coverage for selected folders is checked when you search.</div>
                      </Show>
                    </>}
                  </Show>
                  </Show>
                </div>
                <Show when={fieldError("index")}>
                  {message => <p class="find-overlay__field-error" id="find-index-error" data-testid="find-index-error" role="alert">{message()}</p>}
                </Show>
              </div>

              <div class="find-overlay__field" onKeyDown={onTypesKeyDown}>
                <label class="find-overlay__label" for="find-file-type">
                  File type
                </label>
                <button
                  type="button"
                  id="find-file-type"
                  class="find-overlay__select find-overlay__type-toggle"
                  data-testid="find-file-type"
                  ref={typesToggleRef}
                  aria-expanded={typesOpen()}
                  aria-controls="find-file-type-options"
                  title={typesError() != null ? `File types could not be loaded: ${typesError()}` : "Choose one or more file types"}
                  aria-invalid={fieldError("fileType") != null}
                  aria-describedby={fieldError("fileType") != null ? "find-file-type-error" : undefined}
                  onClick={() => setTypesOpen(!typesOpen())}
                >
                  {fileTypeSummary(form().fileTypes, snap().extensionGroups)}
                </button>
                <Show when={typesOpen()}>
                  <div
                    id="find-file-type-options"
                    class="find-overlay__type-list"
                    role="group"
                    aria-label="File types"
                    data-testid="find-file-type-options"
                  >
                    <For each={typeChoices()}>
                      {(choice) => (
                        <label class="find-overlay__check">
                          <input
                            type="checkbox"
                            value={choice.id}
                            data-testid={`find-file-type-option-${choice.id}`}
                            checked={form().fileTypes.includes(choice.id)}
                            onChange={(e) => chooseFileType(choice.id, e.currentTarget.checked)}
                          />
                          {choice.offered ? choice.label : `${choice.label} (not offered by this version)`}
                        </label>
                      )}
                    </For>
                    <button
                      type="button"
                      class="find-overlay__quiet-btn"
                      data-testid="find-file-type-clear"
                      disabled={form().fileTypes.length === 0}
                      onClick={() => edit({ fileTypes: [] })}
                    >
                      Any type
                    </button>
                  </div>
                </Show>
                <Show when={fieldError("fileType")}>
                  {(message) => (
                    <p class="find-overlay__field-error" id="find-file-type-error" data-testid="find-file-type-error" role="alert">
                      {message()}
                    </p>
                  )}
                </Show>
              </div>

              {/* Active Advanced options, so criteria on another page are
                  never invisible from Search; opens Advanced. */}
              <button
                type="button"
                class="find-overlay__advanced-summary"
                data-testid="find-advanced-summary"
                hidden={advancedSummary(form()).length === 0}
                title={`Advanced: ${advancedSummary(form()).join(" · ")}`}
                onClick={() => selectPage("advanced", true)}
              >
                {`Advanced: ${advancedSummary(form()).join(" · ")}`}
              </button>

              {/* Enter in any field starts the search: implicit submission
                  needs a submit button in the form; the visible Search/Stop
                  lives in the shared footer. */}
              <button type="submit" class="find-overlay__submit" tabIndex={-1} />
            </form>
          </div>
        </section>

            <section
              id="find-results-region"
              class="find-overlay__results"
              aria-label="Search results"
            >
              {/* What the results on screen were searched for — the
                  SUBMITTED query core recorded, never the draft; the status
                  and counts are the footer's alone. */}
              <div class="find-overlay__summary">
                <Show
                  when={snap().query}
                  fallback={<strong class="find-overlay__summary-text">Results</strong>}
                >
                  {(submitted) => {
                    const locations = () => submittedLocations(submitted());
                    const where = () => locationsSummary(submitted());
                    return (
                      <>
                        <p
                          class="find-overlay__summary-text find-overlay__submitted"
                          data-testid="find-submitted-summary"
                        >
                          {submittedSummary(submitted()).join(" · ")}
                          {" in "}
                          <span
                            class="find-overlay__location"
                            classList={{
                              "find-overlay__location--remote": locations().length === 1 && locations()[0]!.remote,
                            }}
                            data-testid="find-submitted-location"
                            title={where().title}
                          >
                            {where().text}
                          </span>
                        </p>
                        <button
                          type="button"
                          class="find-overlay__quiet-btn"
                          data-testid="find-copy-location"
                          title={`Copy ${locations().map((location) => location.path).join(", ")}`}
                          onClick={() =>
                            void copyDisplayedPath(
                              locations().map((location) => location.path).join("\n"),
                            ).catch((err) => console.error("copy location failed", err))
                          }
                        >
                          Copy location
                        </button>
                      </>
                    );
                  }}
                </Show>
                <Show when={snap().draftChanged}>
                  <span
                    class="find-overlay__draft-changed"
                    data-testid="find-draft-changed"
                    role="status"
                  >
                    Criteria changed — search to apply
                  </span>
                </Show>
                <button
                  type="button"
                  class="find-overlay__quiet-btn find-overlay__edit-criteria"
                  data-testid="find-edit-criteria"
                  onClick={editCriteria}
                >
                  Edit criteria
                </button>
              </div>

              <Show when={searching()}>
                <Show when={snap().progress?.content}>
                  <div class="find-overlay__work" data-testid="find-progress-detail">
                    {findWorkLabel(snap().progress)}
                  </div>
                </Show>
                <div
                  class="progress-strip__track find-overlay__progress"
                  data-testid="find-progress"
                  role="progressbar"
                  aria-label="Search in progress"
                  aria-valuenow={knownWork()?.processed}
                  aria-valuemax={knownWork()?.discovered}
                  aria-valuetext={snap().progress?.content ? findWorkLabel(snap().progress) : undefined}
                >
                  <div
                    class="progress-strip__bar"
                    classList={{ "progress-strip__bar--indeterminate": !knownWork() }}
                    style={{ width: workWidth() }}
                  />
                </div>
              </Show>

              {/* The search failed, or nothing could be read: the cause and a
                  Retry of the SUBMITTED search — never an empty success. */}
              <Show when={viewState() === "failed" || viewState() === "error"}>
                <div
                  class="shell-overlay__error find-overlay__error"
                  data-testid="find-error"
                  role="alert"
                >
                  <span class="find-overlay__notice-text">
                    {viewState() === "failed"
                      ? `Search failed: ${snap().failure ?? "no cause reported"}`
                      : `Request failed: ${snap().error ?? ""}`}
                    {/* A later Search core refused (naming no field) did not
                        replace the failed one: say so beside it. */}
                    <Show when={viewState() === "failed" && snap().errorField == null ? snap().error : null}>
                      {(refused) => (
                        <Show when={refused() !== snap().failure}>
                          {` The new search was not started: ${refused()}`}
                        </Show>
                      )}
                    </Show>
                  </span>
                  <Show when={canRetry()}>
                    <button
                      type="button"
                      class="find-overlay__quiet-btn"
                      data-testid="find-retry"
                      disabled={busy()}
                      onClick={() => void retrySearch()}
                    >
                      Retry
                    </button>
                  </Show>
                </div>
              </Show>

              {/* A refresh failed: the rows below are the last good answer. */}
              <Show when={snap().stale}>
                <div class="find-overlay__notice" data-testid="find-stale" role="status">
                  <span class="find-overlay__notice-text">
                    {`Couldn't refresh these results (${snap().error ?? "unknown error"}); they may be out of date.`}
                  </span>
                  <button
                    type="button"
                    class="find-overlay__quiet-btn"
                    data-testid="find-refresh"
                    disabled={busy()}
                    onClick={() => void run(() => controller.refresh())}
                  >
                    Retry
                  </button>
                </div>
              </Show>

              {/* Gaps in what was searched, by reason, with the details. */}
              <Show when={gitIgnoreNotes()}>
                {(notes) => <div class="find-overlay__notice" role="note">{notes()}</div>}
              </Show>
              <Show when={gapReasons().length > 0}>
                <div class="find-overlay__notice" data-testid="find-coverage" role="note">
                  <span class="find-overlay__notice-text" title={gapReasons().join(" · ")}>
                    {`Not everything was searched: ${gapReasons().join(" · ")}`}
                  </span>
                  <button
                    type="button"
                    class="find-overlay__quiet-btn"
                    data-testid="find-skipped-toggle"
                    aria-pressed={skippedOpen()}
                    aria-controls="find-skipped-list"
                    onClick={() => void toggleSkipped()}
                  >
                    Skipped items
                  </button>
                </div>
                <Show when={skippedOpen() ? snap().skipped : null}>
                  {(skipped) => (
                    <div class="find-overlay__skipped" id="find-skipped-list">
                      <ul class="find-overlay__skipped-list" data-testid="find-skipped" aria-label="Skipped items">
                        <For each={skipped().entries}>
                          {(entry) => (
                            <li title={displayPathText(entry.failure?.reason ?? entry.path.text)}>
                              {`${displayPath(entry.path.text)} — ${SKIP_REASON_LABEL[entry.reason]}`}
                            </li>
                          )}
                        </For>
                      </ul>
                      <Show when={skipped().entries.length < skipped().retained}>
                        <button
                          type="button"
                          class="find-overlay__quiet-btn"
                          data-testid="find-skipped-more"
                          onClick={() => void loadSkipped(skipped().entries.length)}
                        >
                          Show more
                        </button>
                      </Show>
                      <Show when={skipped().more_not_retained}>
                        <p class="find-overlay__hint">
                          {`${skipped().total} were skipped in all; only the first ${skipped().retained} are listed.`}
                        </p>
                      </Show>
                    </div>
                  )}
                </Show>
              </Show>

              {/* Narrow / sort the COLLECTED hits in core; counts and paging. */}
              <div
                class="find-overlay__toolbar"
                role="toolbar"
                aria-label="Refine collected matches"
                hidden={!toolbarShown()}
              >
                <input
                  ref={refineInputRef}
                  class="shell-overlay__filter find-overlay__refine-input"
                  type="text"
                  data-testid="find-refine-input"
                  aria-label="Filter collected matches by name or path"
                  title="Narrows the matches this search already collected, by name or path. It does not search again."
                  placeholder="Filter results"
                  autocomplete="off"
                  value={refineText()}
                  aria-invalid={refineError() != null}
                  aria-describedby={refineError() != null ? "find-refine-error" : undefined}
                  onInput={onRefineInput}
                  onKeyDown={onRefineKeyDown}
                />
                <Show when={refineText() !== "" || filterActive()}>
                  <button
                    type="button"
                    class="find-overlay__quiet-btn"
                    data-testid="find-refine-clear"
                    onClick={clearResultFilter}
                  >
                    Clear result filter
                  </button>
                </Show>
                <select
                  class="shell-overlay__filter find-overlay__sort"
                  data-testid="find-refine-sort"
                  aria-label="Sort collected matches"
                  value={sortValue()}
                  onChange={(event) => chooseSort(event.currentTarget.value)}
                >
                  <For each={RESULT_SORT_CHOICES}>
                    {(choice) => (
                      <option value={choice.value} selected={choice.value === sortValue()}>
                        {choice.label}
                      </option>
                    )}
                  </For>
                </select>
                <span class="find-overlay__counts" data-testid="find-result-counts" role="status">
                  {resultCounts(snap())}
                </span>
                <span class="find-overlay__pager" hidden={snap().filtered === 0}>
                  <button
                    type="button"
                    class="find-overlay__quiet-btn find-overlay__page-btn"
                    data-testid="find-page-prev"
                    aria-label="Previous page of matches"
                    title="Previous page (PageUp)"
                    disabled={busy() || !hasPreviousPage()}
                    onClick={() => void turnPage(-1)}
                  >
                    ‹
                  </button>
                  <span class="find-overlay__page-range" data-testid="find-page-range">
                    {pageRange()}
                  </span>
                  <button
                    type="button"
                    class="find-overlay__quiet-btn find-overlay__page-btn"
                    data-testid="find-page-next"
                    aria-label="Next page of matches"
                    title="Next page (PageDown)"
                    disabled={busy() || !hasNextPage()}
                    onClick={() => void turnPage(1)}
                  >
                    ›
                  </button>
                </span>
              </div>

              {/* Core refused the filter / sort: the field keeps the typed text,
                  marked, and the rows are core's last answer. */}
              <Show when={toolbarShown() ? refineError() : null}>
                {(message) => (
                  <p
                    class="find-overlay__field-error find-overlay__refine-error"
                    id="find-refine-error"
                    data-testid="find-refine-error"
                    role="alert"
                  >
                    {`Not applied: ${message()}`}
                  </p>
                )}
              </Show>

              {/* A filter that hides every collected hit: the search and its
                  total stay; clearing the filter brings them back. */}
              <Show when={refineEmpty()}>
                <div class="find-overlay__state" data-testid="find-refine-empty" role="status">
                  <p class="find-overlay__state-text">
                    {`None of the ${snap().collected} collected matches fit “${snap().resultFilter}”.`}
                  </p>
                  <button
                    type="button"
                    class="find-overlay__quiet-btn"
                    data-testid="find-refine-empty-clear"
                    onClick={clearResultFilter}
                  >
                    Clear result filter
                  </button>
                </div>
              </Show>

              <Show when={viewState() === "ready"}>
                <div class="find-overlay__state find-overlay__ready" data-testid="find-state-ready">
                  {snap().errorField != null
                    ? "The search was not started. Fix the criterion marked in red, then press Search."
                    : <>
                        <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
                          <path d={phosphorPaths.magnifyingGlass} />
                        </svg>
                        <strong>Find a file or search inside it</strong>
                        <span>Enter a file name or text and press Enter.</span>
                      </>}
                </div>
              </Show>
              <Show when={viewState() === "empty"}>
                <div class="find-overlay__state" data-testid="find-state-empty">
                  <p class="find-overlay__state-text">
                    {`No matches in ${snap().query != null ? locationsSummary(snap().query!).text : "the searched folders"}.`}
                  </p>
                  <button
                    type="button"
                    class="find-overlay__quiet-btn"
                    data-testid="find-empty-edit"
                    onClick={editCriteria}
                  >
                    Edit criteria
                  </button>
                </div>
              </Show>

              <div class="find-overlay__head" hidden={!listShown()}>
                <span />
                {sortHeading("name", "Name / folder")}
                <span class="find-overlay__head-cell--right">{sortHeading("size", "Size")}</span>
                <span class="find-overlay__head-cell--right find-overlay__head-modified">
                  {sortHeading("modified", "Modified")}
                </span>
              </div>
              <ul
                ref={listRef}
                class="shell-overlay__list find-overlay__list"
                classList={{ "find-overlay__list--preview": previewOpen() }}
                role="listbox"
                aria-label={snap().stale ? "Matches (not refreshed)" : "Matches"}
                data-testid="find-results"
                data-stale={snap().stale ? "true" : undefined}
                aria-activedescendant={highlighted() != null ? optionId(highlighted()!.hit) : undefined}
                hidden={!listShown()}
                tabIndex={0}
                onScroll={onScrollerScroll}
              >
                <For each={snap().failed ? [] : snap().hits}>
                  {(hit) => {
                    const location = () => {
                      const roots = submittedRoots();
                      const parent = relativeHitLocation(hit.path, roots);
                      return displayPath(parent === "." && roots[0] ? rootParts(roots[0]).name : parent);
                    };
                    const isCursor = () => highlighted()?.hit === hit.hit;
                    return (
                      <li
                        class="shell-overlay__row find-overlay__hit"
                        classList={{
                          "find-overlay__hit--cursor": isCursor(),
                          "find-overlay__hit--stale": snap().stale,
                        }}
                        role="option"
                        id={optionId(hit.hit)}
                        aria-selected={isCursor()}
                        data-testid={`find-hit-${hit.hit}`}
                        title={displayPath(hit.path)}
                        onClick={() => moveCursor(hit.hit)}
                        onDblClick={() => void jumpTo(hit)}
                      >
                        <HitIcon hit={hit} />
                        <span class="find-overlay__hit-main">
                          <HitName hit={hit} submitted={snap().query} />
                          <span class="find-overlay__hit-location">{location()}</span>
                        </span>
                        <span class="find-overlay__hit-size">
                          {hit.is_dir ? "—" : formatBytes(hit.size)}
                        </span>
                        <span class="find-overlay__hit-modified">
                          {formatModified(hit.mtime)}
                        </span>
                        <Show when={hit.match_excerpt}>
                          {excerpt => <span class="find-overlay__excerpt">
                            <span>Line {matchPosition(hit.match_line, hit.match_column)}</span>
                            {excerpt().before}<mark class="find-overlay__hit-match">{excerpt().matched}</mark>{excerpt().after}
                          </span>}
                        </Show>
                      </li>
                    );
                  }}
                </For>
              </ul>

              {/* F3 text context: one hit's bounded, lazily read lines. */}
              <Show when={previewOpen() && listShown()}>
                <section
                  id="find-preview"
                  class="find-overlay__preview"
                  data-testid="find-preview"
                  aria-label="Text context of the highlighted match"
                  aria-busy={preview().loading}
                >
                  <div class="find-overlay__preview-head">
                    <span
                      class="find-overlay__preview-path"
                      data-testid="find-preview-path"
                      title={displayPath(preview().result?.path ?? previewHit()?.path ?? "")}
                    >
                      {/* Ellipsis at the start: the file name stays in view. */}
                      <bdi>{displayPath(preview().result?.path ?? previewHit()?.path ?? "")}</bdi>
                    </span>
                    <Show when={preview().result != null ? previewLocation(preview().result!.content) : null}>
                      {(location) => (
                        <span class="find-overlay__preview-location" data-testid="find-preview-location">
                          {location()}
                        </span>
                      )}
                    </Show>
                    <button
                      type="button"
                      class="find-overlay__quiet-btn"
                      data-testid="find-preview-close"
                      onClick={closePreview}
                    >
                      Hide preview
                    </button>
                  </div>
                  <Show when={preview().loading}>
                    <p class="find-overlay__hint" data-testid="find-preview-loading" role="status">
                      Reading…
                    </p>
                  </Show>
                  <Show when={preview().error}>
                    <p class="find-overlay__field-error" data-testid="find-preview-error" role="alert">
                      {`Couldn't show this match: ${preview().error}`}
                    </p>
                  </Show>
                  <Show when={preview().loading ? null : preview().result}>
                    {(result) => (
                      <>
                        <Show when={result().changed}>
                          <p class="find-overlay__preview-changed" data-testid="find-preview-changed" role="note">
                            This file changed since the search. It is shown as it is now and may no longer match.
                          </p>
                        </Show>
                        <Switch>
                          <Match when={textOf(result().content)}>
                            {(content) => (
                              <>
                                <ol class="find-overlay__preview-lines" data-testid="find-preview-lines">
                                  <For each={content().lines}>
                                    {(line) => <PreviewLine line={line} matchLine={content().match_line ?? null} />}
                                  </For>
                                </ol>
                                <p class="find-overlay__hint" data-testid="find-preview-bounds">
                                  {previewBounds(content())}
                                </p>
                              </>
                            )}
                          </Match>
                          <Match when={result().content.kind !== "text"}>
                            <div
                              class="find-overlay__preview-none"
                              data-testid={result().content.kind === "unreadable" ? "find-preview-unreadable" : "find-preview-unsupported"}
                            >
                              <p class="find-overlay__state-text">
                                {(() => {
                                  const content = result().content;
                                  if (content.kind === "unsupported") return PREVIEW_UNSUPPORTED_LABEL[content.reason];
                                  if (content.kind === "unreadable") {
                                    return `This file couldn't be read: ${content.failure.reason}`;
                                  }
                                  return "";
                                })()}
                              </p>
                              <button
                                type="button"
                                class="find-overlay__quiet-btn"
                                data-testid="find-preview-open-folder"
                                disabled={busy()}
                                onClick={openContainingFolder}
                              >
                                Open containing folder
                              </button>
                            </div>
                          </Match>
                        </Switch>
                      </>
                    )}
                  </Show>
                </section>
              </Show>

              <Show when={hitOpenError()}>
                {(error) => <p role="alert" class="find-overlay__field-error">{error()}</p>}
              </Show>
              <div class="find-overlay__result-actions">
                {/* Everything but Jump: a group that scrolls sideways on its
                    own when the row is narrower than its content (enlarged
                    text), so no action spills where it cannot be reached. */}
                <div class="find-overlay__result-more">
                  <button type="button" class="shell-overlay__btn" data-testid="find-view-hit"
                    disabled={!canOpenHit()} onClick={() => void openHighlighted("view.open")}>View</button>
                  <button type="button" class="shell-overlay__btn" data-testid="find-edit-hit"
                    aria-keyshortcuts="F4" disabled={!canOpenHit()}
                    onClick={() => void openHighlighted("file.edit")}>Edit</button>
                  <button
                    type="button"
                    class="shell-overlay__btn"
                    data-testid="find-preview-toggle"
                    aria-expanded={previewOpen()}
                    aria-controls="find-preview"
                    aria-keyshortcuts="F3"
                    title="Show the highlighted match's text (F3)"
                    disabled={!hasHits()}
                    onClick={(event) => togglePreview(event.currentTarget)}
                  >
                    Preview
                  </button>
                  <button
                    type="button"
                    class="shell-overlay__btn"
                    data-testid="find-copy-path"
                    disabled={!hasHits()}
                    title={displayPath(highlighted()?.path ?? "")}
                    onClick={copyHighlightedPath}
                  >
                    Copy path
                  </button>
                  <button
                    type="button"
                    class="shell-overlay__btn"
                    data-testid="find-feed"
                    disabled={busy() || snap().failed || snap().total === 0}
                    title={showInPaneDescription(snap().total)}
                    aria-describedby="find-feed-description"
                    onClick={() => void feedHits()}
                  >
                    Show in pane
                  </button>
                  <span id="find-feed-description" hidden>
                    {showInPaneDescription(snap().total)}
                  </span>
                </div>
                <button
                  type="button"
                  class="shell-overlay__btn find-overlay__jump"
                  classList={{
                    "shell-overlay__btn--primary": jumpIsPrimary(),
                  }}
                  data-testid="find-jump"
                  disabled={busy() || !hasHits()}
                  onClick={() => void jumpTo(highlighted())}
                >
                  Jump
                </button>
              </div>
            </section>

        <section
          id="find-page-advanced"
          class="find-overlay__page find-overlay__settings"
          role="tabpanel"
          aria-labelledby="find-tab-advanced"
          hidden={page() !== "advanced"}
        >
          <form
            class="find-overlay__settings-grid"
            data-testid="find-advanced-form"
            aria-label="Advanced criteria"
            onSubmit={onFormSubmit}
          >
            <fieldset class="find-overlay__group">
              <legend class="find-overlay__group-title">Name matching</legend>
              <div class="find-overlay__field">
                <span class="find-overlay__label" id="find-name-mode-label">
                  Pattern
                </span>
                <div class="find-overlay__radios" role="radiogroup" aria-labelledby="find-name-mode-label">
                  <label class="find-overlay__check" title="Part of the name; * and ? make it a wildcard">
                    <input
                      type="radio"
                      name="find-name-mode"
                      value="text"
                      data-testid="find-name-mode-text"
                      checked={nameMode() === "text"}
                      onChange={() => chooseNameMode("text")}
                    />
                    Text
                  </label>
                  <label class="find-overlay__check" title="The whole name: * any run, ? one character">
                    <input
                      type="radio"
                      name="find-name-mode"
                      value="wildcard"
                      data-testid="find-name-mode-wildcard"
                      checked={nameMode() === "wildcard"}
                      onChange={() => chooseNameMode("wildcard")}
                    />
                    Wildcards
                  </label>
                  <label class="find-overlay__check" title="The whole name, literally">
                    <input
                      type="radio"
                      name="find-name-mode"
                      value="exact"
                      data-testid="find-name-mode-exact"
                      checked={nameMode() === "exact"}
                      onChange={() => chooseNameMode("exact")}
                    />
                    Exact name
                  </label>
                  <label class="find-overlay__check" title="A regular expression, anywhere in the name">
                    <input
                      type="radio"
                      name="find-name-mode"
                      value="regex"
                      data-testid="find-regex"
                      checked={nameMode() === "regex"}
                      onChange={() => chooseNameMode("regex")}
                    />
                    Regex
                  </label>
                </div>
              </div>
              <div class="find-overlay__field">
                <label class="find-overlay__label" for="find-name-target">
                  Match against
                </label>
                <select
                  id="find-name-target"
                  class="find-overlay__select"
                  data-testid="find-name-target"
                  value={form().nameTarget}
                  onChange={(e) => edit({ nameTarget: e.currentTarget.value as FindNameTarget })}
                >
                  <option value="name">File name</option>
                  <option value="relative_path">Path below the search folder</option>
                </select>
              </div>
              <label class="find-overlay__check">
                <input
                  type="checkbox"
                  data-testid="find-match-case"
                  checked={form().matchCase}
                  onChange={(e) => setCase("name", e.currentTarget.checked)}
                />
                Match case
              </label>
            </fieldset>

            <fieldset class="find-overlay__group">
              <legend class="find-overlay__group-title">Content matching</legend>
              <div class="find-overlay__field">
                <label class="find-overlay__label" for="find-content-mode">
                  Files
                </label>
                <select
                  id="find-content-mode"
                  class="find-overlay__select"
                  data-testid="find-content-mode"
                  value={form().contentMode}
                  aria-describedby="find-content-hint"
                  onChange={(e) => edit({ contentMode: e.currentTarget.value as FindContentMode })}
                >
                  <option value="contains">Contain the text</option>
                  <option value="not_contains">Do not contain the text</option>
                  <option value="regex">Match a regular expression</option>
                </select>
              </div>
              <div class="find-overlay__options">
                <label class="find-overlay__check">
                  <input
                    type="checkbox"
                    data-testid="find-content-match-case"
                    checked={form().contentMatchCase ?? form().matchCase}
                    onChange={(e) => setCase("content", e.currentTarget.checked)}
                  />
                  Match case
                </label>
                <label class="find-overlay__check">
                  <input
                    type="checkbox"
                    data-testid="find-whole-words"
                    checked={form().wholeWords}
                    onChange={(e) => edit({ wholeWords: e.currentTarget.checked })}
                  />
                  Whole words
                </label>
              </div>
              <p class="find-overlay__hint" id="find-content-hint">
                Applies when Containing text is set on Search.
              </p>
            </fieldset>

            <fieldset class="find-overlay__group">
              <legend class="find-overlay__group-title">Entries</legend>
              <div class="find-overlay__field">
                <span class="find-overlay__label" id="find-target-label">
                  Look at
                </span>
                <div
                  class="find-overlay__segmented"
                  role="group"
                  aria-labelledby="find-target-label"
                >
                  <button
                    type="button"
                    class="find-overlay__segment"
                    classList={{
                      "find-overlay__segment--active": form().target === "files",
                    }}
                    data-testid="find-target-files"
                    aria-pressed={form().target === "files"}
                    onClick={() => edit({ target: "files" })}
                  >
                    Files
                  </button>
                  <button
                    type="button"
                    class="find-overlay__segment"
                    classList={{
                      "find-overlay__segment--active": form().target === "dirs",
                    }}
                    data-testid="find-target-dirs"
                    aria-pressed={form().target === "dirs"}
                    onClick={() => edit({ target: "dirs" })}
                  >
                    Directories
                  </button>
                  <button
                    type="button"
                    class="find-overlay__segment"
                    classList={{
                      "find-overlay__segment--active": form().target === "all",
                    }}
                    data-testid="find-target-all"
                    aria-pressed={form().target === "all"}
                    onClick={() => edit({ target: "all" })}
                  >
                    All
                  </button>
                </div>
              </div>
              <div class="find-overlay__field">
                <label class="find-overlay__label" for="find-hidden">
                  Hidden entries
                </label>
                <select
                  id="find-hidden"
                  class="find-overlay__select"
                  data-testid="find-hidden"
                  value={form().hidden}
                  onChange={(e) => edit({ hidden: e.currentTarget.value as FindHidden })}
                >
                  <option value="include">Include hidden entries</option>
                  <option value="exclude">Leave out hidden entries</option>
                </select>
              </div>
              <div class="find-overlay__options">
                <label class="find-overlay__check">
                  <input
                    type="checkbox"
                    data-testid="find-search-archives"
                    checked={form().searchArchives}
                    onChange={(e) => edit({ searchArchives: e.currentTarget.checked })}
                  />
                  Search archives
                </label>
                <label class="find-overlay__check">
                  <input type="checkbox" data-testid="find-skip-git-ignored"
                    checked={form().skipGitIgnored}
                    {...invalidProps("skipGitIgnored", "find-skip-git-ignored-error")}
                    onChange={(event) => edit({ skipGitIgnored: event.currentTarget.checked })} />
                  Skip Git-ignored entries
                </label>
              </div>
              <Show when={fieldError("skipGitIgnored")}>
                {(message) => <p class="find-overlay__field-error" id="find-skip-git-ignored-error" role="alert">{message()}</p>}
              </Show>
              <div class="find-overlay__field">
                <label class="find-overlay__label" for="find-max-archive-depth">
                  Max archive depth
                </label>
                <input
                  id="find-max-archive-depth"
                  class="shell-overlay__filter find-overlay__control"
                  type="number"
                  min="1"
                  max="8"
                  placeholder="2 (max 8)"
                  title="Nested archive inspection depth (1 to 8; empty uses default 2)"
                  value={form().maxArchiveDepth}
                  data-testid="find-max-archive-depth"
                  disabled={!form().searchArchives}
                  {...invalidProps("maxArchiveDepth", "find-max-archive-depth-error")}
                  onInput={(e) => edit({ maxArchiveDepth: e.currentTarget.value })}
                />
                <Show when={fieldError("maxArchiveDepth")}>
                  {(message) => (
                    <p
                      class="find-overlay__field-error"
                      id="find-max-archive-depth-error"
                      data-testid="find-max-archive-depth-error"
                      role="alert"
                    >
                      {message()}
                    </p>
                  )}
                </Show>
              </div>
            </fieldset>

            <fieldset class="find-overlay__group">
              <legend class="find-overlay__group-title">Size &amp; modified date</legend>
              <div class="find-overlay__field">
                <span class="find-overlay__label" id="find-size-label">
                  Size
                </span>
                <div
                  class="find-overlay__size-row"
                  role="group"
                  aria-labelledby="find-size-label"
                >
                  <input
                    class="shell-overlay__filter"
                    type="text"
                    placeholder="min, e.g. 500K"
                    aria-label="Minimum size"
                    value={form().sizeMin}
                    data-testid="find-size-min"
                    {...invalidProps("sizeMin", "find-size-error")}
                    onInput={(e) => edit({ sizeMin: e.currentTarget.value })}
                  />
                  <span class="find-overlay__size-sep" aria-hidden="true">
                    –
                  </span>
                  <input
                    class="shell-overlay__filter"
                    type="text"
                    placeholder="max, e.g. 10M"
                    aria-label="Maximum size"
                    value={form().sizeMax}
                    data-testid="find-size-max"
                    {...invalidProps("sizeMax", "find-size-error")}
                    onInput={(e) => edit({ sizeMax: e.currentTarget.value })}
                  />
                </div>
                <Show when={fieldError("sizeMin") ?? fieldError("sizeMax")}>
                  {(message) => (
                    <p class="find-overlay__field-error" id="find-size-error" data-testid="find-size-error" role="alert">
                      {message()}
                    </p>
                  )}
                </Show>
              </div>

              <div class="find-overlay__field">
                <label class="find-overlay__label" for="find-modified">
                  Modified
                </label>
                <select
                  id="find-modified"
                  class="find-overlay__select"
                  data-testid="find-modified"
                  value={form().modified}
                  {...invalidProps("modified", "find-modified-error")}
                  onChange={(e) => edit({ modified: e.currentTarget.value as FindModifiedChoice })}
                >
                  <For each={MODIFIED_CHOICES}>
                    {(choice) => (
                      <option value={choice.value}>{choice.label}</option>
                    )}
                  </For>
                </select>
                <Show when={form().modified === "within" || form().modified === "older_than"}>
                  <div class="find-overlay__size-row" role="group" aria-label="Age">
                    <input
                      class="shell-overlay__filter"
                      type="text"
                      inputMode="numeric"
                      placeholder="e.g. 3"
                      aria-label="Age"
                      value={form().modifiedAmount}
                      data-testid="find-modified-amount"
                      {...invalidProps("modifiedAmount", "find-modified-error")}
                      onInput={(e) => edit({ modifiedAmount: e.currentTarget.value })}
                    />
                    <select
                      class="find-overlay__select"
                      aria-label="Age unit"
                      data-testid="find-modified-unit"
                      value={form().modifiedUnit}
                      onChange={(e) => edit({ modifiedUnit: e.currentTarget.value as FindAgeUnit })}
                    >
                      <For each={AGE_UNITS}>
                        {(unit) => <option value={unit.value}>{unit.label}</option>}
                      </For>
                    </select>
                  </div>
                </Show>
                <Show when={form().modified === "range"}>
                  <div class="find-overlay__size-row" role="group" aria-label="Date range (local time)">
                    <input
                      class="shell-overlay__filter"
                      type="date"
                      aria-label="From (first day included)"
                      value={form().modifiedFrom}
                      data-testid="find-modified-from"
                      {...invalidProps("modifiedFrom", "find-modified-error")}
                      onInput={(e) => edit({ modifiedFrom: e.currentTarget.value })}
                    />
                    <span class="find-overlay__size-sep" aria-hidden="true">
                      –
                    </span>
                    <input
                      class="shell-overlay__filter"
                      type="date"
                      aria-label="To (last day included)"
                      value={form().modifiedTo}
                      data-testid="find-modified-to"
                      {...invalidProps("modifiedTo", "find-modified-error")}
                      onInput={(e) => edit({ modifiedTo: e.currentTarget.value })}
                    />
                  </div>
                </Show>
                <Show
                  when={
                    fieldError("modified") ??
                    fieldError("modifiedAmount") ??
                    fieldError("modifiedFrom") ??
                    fieldError("modifiedTo")
                  }
                >
                  {(message) => (
                    <p class="find-overlay__field-error" id="find-modified-error" data-testid="find-modified-error" role="alert">
                      {message()}
                    </p>
                  )}
                </Show>
              </div>
            </fieldset>

            <fieldset class="find-overlay__group">
              <legend class="find-overlay__group-title">Exclusions</legend>
              <div class="find-overlay__field">
                <label class="find-overlay__label" for="find-exclude-files">
                  Skip files named
                </label>
                <input
                  id="find-exclude-files"
                  class="shell-overlay__filter find-overlay__control"
                  type="text"
                  placeholder="*.log; *.tmp"
                  value={form().excludeFiles}
                  data-testid="find-exclude-files"
                  {...invalidProps("excludeFiles", "find-exclude-files-error")}
                  onInput={(e) => edit({ excludeFiles: e.currentTarget.value })}
                />
                <Show when={fieldError("excludeFiles")}>
                  {(message) => (
                    <p class="find-overlay__field-error" id="find-exclude-files-error" data-testid="find-exclude-files-error" role="alert">
                      {message()}
                    </p>
                  )}
                </Show>
              </div>
              <div class="find-overlay__field">
                <label class="find-overlay__label" for="find-exclude-folders">
                  Skip folders named
                </label>
                <div class="find-overlay__root-row">
                  <input
                    id="find-exclude-folders"
                    class="shell-overlay__filter find-overlay__control"
                    type="text"
                    placeholder="build; dist"
                    title="Skipped folders are not searched at all"
                    value={form().excludeFolders}
                    data-testid="find-exclude-folders"
                    {...invalidProps("excludeFolders", "find-exclude-folders-error")}
                    onInput={(e) => edit({ excludeFolders: e.currentTarget.value })}
                  />
                  <button
                    type="button"
                    class="find-overlay__quiet-btn"
                    data-testid="find-exclude-preset"
                    title="Add .git, node_modules and target"
                    onClick={() =>
                      edit({ excludeFolders: withCommonProjectExclusions(form().excludeFolders) })
                    }
                  >
                    Common project folders
                  </button>
                </div>
                <Show when={fieldError("excludeFolders")}>
                  {(message) => (
                    <p class="find-overlay__field-error" id="find-exclude-folders-error" data-testid="find-exclude-folders-error" role="alert">
                      {message()}
                    </p>
                  )}
                </Show>
              </div>
              <p class="find-overlay__hint">
                Names separated by semicolons; * and ? are wildcards.
              </p>
            </fieldset>

            <button type="submit" class="find-overlay__submit" tabIndex={-1} />
          </form>
        </section>

        <section
          id="find-page-saved"
          class="find-overlay__page find-overlay__settings"
          role="tabpanel"
          aria-labelledby="find-tab-saved"
          hidden={page() !== "saved"}
        >
          <div class="find-overlay__saved" data-testid="find-saved-page">
            <div class="find-overlay__saved-head">
              <div>
                <h3 class="find-overlay__page-title">Saved searches</h3>
                <p class="find-overlay__page-intro">
                  Saving keeps criteria under a name; loading only fills the
                  Search and Advanced pages. Nothing here starts a search or
                  changes the results you have.
                </p>
              </div>
              <button
                type="button"
                class="find-overlay__quiet-btn"
                data-testid="find-reset-criteria"
                title="Put every criterion back to its default — results are kept"
                onClick={() => resetCriteria()}
              >
                Reset criteria
              </button>
            </div>

            <Show when={saved().storeError}>
              {(reason) => (
                <p class="find-overlay__field-error" data-testid="find-saved-store-error" role="alert">
                  {`Saved searches are unavailable: ${reason()} Saving and loading will fail until this is fixed — check the saved-searches location (QUICKTHORN_SAVED_SEARCHES_FILE) and restart Quickthorn.`}
                </p>
              )}
            </Show>

            <Show when={saved().feedback}>
              {(feedback) => (
                <p
                  class="find-overlay__saved-feedback"
                  data-testid="find-saved-feedback"
                  data-tone={feedback().tone}
                  role={feedback().tone === "error" ? "alert" : "status"}
                >
                  {feedback().text}
                </p>
              )}
            </Show>

            <fieldset class="find-overlay__group">
              <legend class="find-overlay__group-title">{copyFrom() ? `Copy “${copyFrom()}”` : "Save current criteria"}</legend>
              <div class="find-overlay__root-row">
                <input
                  ref={saveInput}
                  id="find-saved-name"
                  aria-label="Name for the saved search"
                  class="shell-overlay__filter find-overlay__control"
                  type="text"
                  placeholder="Name, e.g. Project sources"
                  value={savedName()}
                  data-testid="find-saved-name"
                  onInput={(e) => setSavedName(e.currentTarget.value)}
                  onKeyDown={(e) => {
                    if (e.key !== "Enter") return;
                    e.preventDefault();
                    e.stopPropagation();
                    void saveNamed(false);
                  }}
                />
                <button
                  type="button"
                  class="shell-overlay__btn"
                  data-testid="find-saved-save"
                  disabled={saved().pending}
                  onClick={() => void saveNamed(false)}
                >
                  {copyFrom() ? "Save copy" : "Save"}
                </button>
                <Show when={copyFrom()}>
                  <button type="button" class="find-overlay__quiet-btn" onClick={() => beginSave()}>Cancel</button>
                </Show>
                <Show when={overwriteOffered()}>
                  <button
                    type="button"
                    class="shell-overlay__btn"
                    data-testid="find-saved-overwrite"
                    disabled={saved().pending}
                    title="Replace the saved search of that name with the current criteria"
                    onClick={() => void saveNamed(true)}
                  >
                    Overwrite
                  </button>
                </Show>
              </div>
            </fieldset>

            <fieldset class="find-overlay__group">
              <legend class="find-overlay__group-title">Your saved searches</legend>
              <Show when={saved().listError}>
                {(problem) => (
                  <p class="find-overlay__field-error" data-testid="find-saved-list-error" role="alert">
                    {problem()}
                  </p>
                )}
              </Show>
              <Show
                when={saved().entries.length > 0}
                fallback={
                  <Show when={saved().listed && saved().listError == null}>
                    <p class="find-overlay__hint" data-testid="find-saved-empty">
                      No saved searches yet. Fill in the criteria, name them
                      above and save.
                    </p>
                  </Show>
                }
              >
                <ul class="find-overlay__saved-list" data-testid="find-saved-list">
                  <For each={saved().entries}>
                    {(entry) => (
                      <li
                        class="find-overlay__saved-row"
                        data-testid="find-saved-row"
                        data-name={entry.name}
                      >
                        <div class="find-overlay__saved-main">
                          <Show
                            when={renaming() === entry.name}
                            fallback={<span class="find-overlay__saved-name">{entry.name}</span>}
                          >
                            <input
                              id="find-saved-rename-input"
                              aria-label={`New name for ${entry.name}`}
                              class="shell-overlay__filter find-overlay__control"
                              type="text"
                              value={renameDraft()}
                              data-testid="find-saved-rename-input"
                              ref={(el) => queueMicrotask(() => el.focus())}
                              onInput={(e) => setRenameDraft(e.currentTarget.value)}
                              onKeyDown={(e) => {
                                if (e.key === "Enter") {
                                  e.preventDefault();
                                  e.stopPropagation();
                                  void renameNamed(entry.name);
                                } else if (e.key === "Escape") {
                                  e.preventDefault();
                                  e.stopPropagation();
                                  setRenaming(null);
                                }
                              }}
                            />
                          </Show>
                          <Show
                            when={entry.unreadable == null}
                            fallback={
                              <span class="find-overlay__field-error">
                                Cannot be read: {entry.unreadable}
                              </span>
                            }
                          >
                            <span class="find-overlay__saved-summary" title={entry.summary}>
                              {entry.summary}
                            </span>
                          </Show>
                        </div>
                        <div class="find-overlay__saved-actions">
                          <Show
                            when={renaming() === entry.name}
                            fallback={
                              <Show
                                when={deleting() === entry.name}
                                fallback={
                                  <>
                                    <button
                                      type="button"
                                      class="shell-overlay__btn"
                                      data-testid="find-saved-load"
                                      disabled={saved().pending}
                                      title="Fill the Search and Advanced pages with these criteria — nothing is run"
                                      onClick={() => void loadInto(() => controller.loadSaved(entry.name), entry.name)}
                                    >
                                      Load
                                    </button>
                                    <button type="button" class="find-overlay__quiet-btn" data-testid="find-saved-duplicate"
                                      disabled={saved().pending} onClick={() => beginSave(entry.name)}>
                                      Duplicate
                                    </button>
                                    <button
                                      type="button"
                                      class="find-overlay__quiet-btn"
                                      data-testid="find-saved-rename"
                                      disabled={saved().pending}
                                      onClick={() => {
                                        setDeleting(null);
                                        setRenameDraft(entry.name);
                                        setRenaming(entry.name);
                                      }}
                                    >
                                      Rename
                                    </button>
                                    <button
                                      type="button"
                                      class="find-overlay__quiet-btn"
                                      data-testid="find-saved-delete"
                                      disabled={saved().pending}
                                      onClick={() => {
                                        setRenaming(null);
                                        setDeleting(entry.name);
                                      }}
                                    >
                                      Delete
                                    </button>
                                  </>
                                }
                              >
                                <span class="find-overlay__saved-confirm">
                                  Delete “{entry.name}”? A running search is not affected.
                                </span>
                                <button
                                  type="button"
                                  class="shell-overlay__btn"
                                  data-testid="find-saved-delete-confirm"
                                  disabled={saved().pending}
                                  onClick={() => void deleteNamed(entry.name)}
                                >
                                  Delete
                                </button>
                                <button
                                  type="button"
                                  class="find-overlay__quiet-btn"
                                  data-testid="find-saved-delete-cancel"
                                  onClick={() => setDeleting(null)}
                                >
                                  Keep
                                </button>
                              </Show>
                            }
                          >
                            <button
                              type="button"
                              class="shell-overlay__btn"
                              data-testid="find-saved-rename-confirm"
                              disabled={saved().pending}
                              onClick={() => void renameNamed(entry.name)}
                            >
                              Rename
                            </button>
                            <button
                              type="button"
                              class="find-overlay__quiet-btn"
                              data-testid="find-saved-rename-cancel"
                              onClick={() => setRenaming(null)}
                            >
                              Cancel
                            </button>
                          </Show>
                        </div>
                      </li>
                    )}
                  </For>
                </ul>
              </Show>
            </fieldset>

            <fieldset class="find-overlay__group" data-testid="find-recent-section">
              <legend class="find-overlay__group-title">Recent searches</legend>
              <Show when={saved().recentError}>
                {(problem) => (
                  <p class="find-overlay__field-error" data-testid="find-recent-error" role="alert">
                    {problem()}
                  </p>
                )}
              </Show>
              <Show
                when={saved().recording === true}
                fallback={
                  <Show when={saved().recording === false}>
                    <p class="find-overlay__hint" data-testid="find-recent-off">
                      Recent searches are off. The last ten searches you run
                      would be remembered here, including the content text you
                      search for, so it stays off unless you turn it on.
                    </p>
                    <div>
                      <button
                        type="button"
                        class="shell-overlay__btn"
                        data-testid="find-recent-enable"
                        disabled={saved().pending}
                        onClick={() => void controller.setRecording(true)}
                      >
                        Remember recent searches
                      </button>
                    </div>
                  </Show>
                }
              >
                <Show
                  when={saved().recent.length > 0}
                  fallback={
                    <p class="find-overlay__hint" data-testid="find-recent-empty">
                      No recent searches yet. The last ten you run are kept here.
                    </p>
                  }
                >
                  <ul class="find-overlay__saved-list" data-testid="find-recent-list">
                    <For each={saved().recent}>
                      {(entry) => (
                        <li class="find-overlay__saved-row" data-testid="find-recent-row">
                          <div class="find-overlay__saved-main">
                            <span class="find-overlay__saved-summary" title={entry.summary}>
                              {entry.summary}
                            </span>
                          </div>
                          <div class="find-overlay__saved-actions">
                            <button
                              type="button"
                              class="shell-overlay__btn"
                              data-testid="find-recent-load"
                              disabled={saved().pending}
                              title="Fill the Search and Advanced pages with these criteria — nothing is run"
                              onClick={() => void loadInto(() => controller.loadRecent(entry.index))}
                            >
                              Load
                            </button>
                          </div>
                        </li>
                      )}
                    </For>
                  </ul>
                </Show>
                <Show when={saved().recordError}>
                  {(problem) => (
                    <p class="find-overlay__field-error" data-testid="find-recent-record-error" role="alert">
                      The last search could not be recorded: {problem()}
                    </p>
                  )}
                </Show>
                <div class="find-overlay__saved-actions">
                  <button
                    type="button"
                    class="shell-overlay__btn"
                    data-testid="find-recent-clear"
                    disabled={saved().pending || saved().recent.length === 0}
                    onClick={() => void controller.clearRecent()}
                  >
                    Clear history
                  </button>
                  <button
                    type="button"
                    class="find-overlay__quiet-btn"
                    data-testid="find-recent-disable"
                    disabled={saved().pending}
                    title="Stop remembering searches and forget the history"
                    onClick={() => void controller.setRecording(false)}
                  >
                    Turn off
                  </button>
                </div>
              </Show>
            </fieldset>
          </div>
        </section>
      </div>

      {/* What an action came to — only while there is something to say. */}
      <Show when={discardOpen() || snap().actionError != null || snap().discarded}>
        <div class="find-overlay__feedback">
          <Switch>
            <Match when={discardOpen()}>
              <div
                class="find-overlay__feedback-row"
                data-testid="find-discard-confirmation"
                role="group"
                aria-labelledby="find-discard-scope"
              >
                <span id="find-discard-scope" class="find-overlay__feedback-text">
                  Discard this search? Its results are removed here and from every pane
                  showing them as Find results. Your criteria stay.
                </span>
                <button
                  type="button"
                  class="shell-overlay__btn"
                  data-testid="find-discard-confirm"
                  disabled={busy()}
                  onClick={() => void confirmDiscard()}
                >
                  Discard search
                </button>
                <button
                  type="button"
                  class="find-overlay__quiet-btn"
                  data-testid="find-discard-keep"
                  onClick={closeDiscard}
                >
                  Keep search
                </button>
              </div>
            </Match>
            <Match when={snap().actionError}>
              {(problem) => (
                <div
                  class="shell-overlay__error find-overlay__feedback-row"
                  data-testid="find-action-error"
                  role="alert"
                >
                  <span class="find-overlay__feedback-text">
                    {ACTION_FAILURE[problem().action]}: {problem().message}
                  </span>
                  <Show when={actionRetryable()}>
                    <button
                      type="button"
                      class="shell-overlay__btn"
                      data-testid="find-action-retry"
                      disabled={busy()}
                      onClick={retryAction}
                    >
                      Try again
                    </button>
                  </Show>
                </div>
              )}
            </Match>
            <Match when={snap().discarded}>
              <p class="find-overlay__feedback-text" data-testid="find-discarded" role="status">
                Search discarded. Its results were removed here and from every pane that showed
                them. Your criteria are kept.
              </p>
            </Match>
          </Switch>
        </div>
      </Show>

      <div class="shell-overlay__actions find-overlay__footer-bar">
        {/* One line, always: the label stays put and the in-progress
            directory truncates (leading ellipsis keeps the visible end — the
            directory actually being listed). `title` carries the full text. */}
        <p
          class="shell-overlay__hint find-overlay__footer"
          data-testid="find-footer"
          data-session={snap().session ?? undefined}
          role="status"
          title={findFooterLabel(snap())}
          tabIndex={sources().length > 0 ? 0 : undefined}
        >
          <span class="find-overlay__footer-label">
            {findFooterLabel({ ...snap(), currentDir: null })}
          </span>
          <Show when={footerDir()}>
            {(dir) => (
              <span class="find-overlay__footer-dir">
                {/* A flex item drops its leading space: keep it unbreakable. */}
                {" · "}
                {dir()}
              </span>
            )}
          </Show>
          <For each={sources()}>{source =>
            <span class="find-overlay__footer-source" data-testid="find-result-source">{source}</span>
          }</For>
          {/* Intentional exclusions: counted, never a coverage gap. */}
          <Show when={snap().failed ? null : exclusionSummary(snap().coverage)}>
            {(text) => (
              <span class="find-overlay__footer-exclusions" data-testid="find-exclusions">
                {/* A flex item drops its leading space: keep it unbreakable. */}
                {" · "}
                {text()}
              </span>
            )}
          </Show>
        </p>
        <div class="find-overlay__footer-actions">
          <Show when={hasIndexResults(snap().coverage) && snap().complete && canRetry()}>
            <button type="button" class="find-overlay__quiet-btn" data-testid="find-search-folders"
              disabled={busy()} onClick={() => void searchFolders()}>Search folders instead</button>
          </Show>
          <button
            type="button"
            class="find-overlay__quiet-btn"
            data-testid="find-discard"
            ref={discardRef}
            disabled={busy() || snap().session == null}
            aria-expanded={discardOpen()}
            title="Remove this search and its results from every pane — asks first"
            onClick={openDiscard}
          >
            Discard search…
          </button>
          {/* Hides the dialog like the header X and Escape (the test id is
              historical — nothing here cancels the search). */}
          <button
            type="button"
            class="shell-overlay__btn"
            data-testid="find-cancel"
            title="Close — the search and its results are kept"
            onClick={() => requestClose()}
          >
            Close
          </button>
          <button
            type="button"
            class="shell-overlay__btn find-overlay__search-btn"
            classList={{
              "shell-overlay__btn--primary": !jumpIsPrimary(),
            }}
            data-testid="find-start"
            disabled={busy()}
            onClick={() => (searching() ? void stopSearch() : void startSearch())}
          >
            {searching() ? "Stop search" : "Search"}
          </button>
        </div>
      </div>
    </dialog>
  );
}
