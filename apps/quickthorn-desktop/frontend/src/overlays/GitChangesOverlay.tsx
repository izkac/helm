/**
 * Git Changes: the whole worktree's status as a keyboard-first list.
 *
 * ↑/↓ Home/End move, Enter opens the highlighted file in the pane that opened
 * the view, F3 compares its unstaged edits (staged when it has none) and
 * Shift+F3 the other kind, PageUp/PageDown change page, Ctrl+R refreshes,
 * Esc closes. Paging
 * keeps the last good page painted; rows cannot be opened while a page,
 * refresh or failed scan makes their generation untrustworthy.
 */
import { batch, createSignal, For, Match, onCleanup, onMount, Show, Switch } from "solid-js";
import { query } from "../api";
import { coreCommands } from "../coreCommandGateway";
import type {
  GitChangeRow,
  GitChangesPage,
  GitDiffKind,
  GitIndexOutcome,
  GitStageConfirmationPrompt,
} from "../generated/api";
import { markerLabel } from "../panel/gitMarkers";
import { Glyph } from "./Glyph";
import { gitMarkerTone, sameGitPage, splitChangePath, VCS_PAGE_SIZE, VCS_POLL_MS } from "./vcsChanges";

export { markerLabel } from "../panel/gitMarkers";

/** What a screen reader says for a row: path, both sides in words, conflict. */
export function rowLabel(row: GitChangeRow): string {
  const renamed = row.original ? `, renamed from ${row.original}` : "";
  const conflict = row.conflict ? ", conflict" : "";
  return `${row.path}${renamed}. ${markerLabel("Staged", row.staged)}, ${markerLabel("Unstaged", row.unstaged)}${conflict}`;
}

/** F3 compares unstaged edits when the row has them, else staged ones; Shift+F3 the other. */
export function diffKind(row: GitChangeRow, other: boolean): GitDiffKind {
  const unstaged = row.unstaged !== "." && row.unstaged !== "!";
  return unstaged !== other ? "unstaged" : "staged";
}

export function GitChangesOverlay(props: { onClose: () => void; onJump: () => void; onDiff: () => void }) {
  const [displayed, setDisplayed] = createSignal<{ offset: number; page: GitChangesPage }>({
    offset: 0, page: "Pending",
  });
  const offset = () => displayed().offset;
  const page = () => displayed().page;
  const [fetchingPage, setFetchingPage] = createSignal(false);
  const [polling, setPolling] = createSignal(false);
  const [scanPending, setScanPending] = createSignal(false);
  const [error, setError] = createSignal("");
  const [notice, setNotice] = createSignal("");
  const [action, setAction] = createSignal<"refresh" | "jump" | "diff" | "stage" | "unstage">();
  const [highlight, setHighlight] = createSignal(0);
  const [marked, setMarked] = createSignal<ReadonlySet<string>>(new Set());
  const [pendingStageConfirm, setPendingStageConfirm] = createSignal<GitStageConfirmationPrompt | null>(null);
  const busy = () => action() !== undefined;
  let dialog: HTMLDialogElement | undefined;
  let revision = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;

  async function load(start: number, version: number, isPoll: boolean) {
    if (!isPoll) setFetchingPage(true);
    try {
      const result = await query({ GitChanges: { offset: start, limit: VCS_PAGE_SIZE } });
      if (version !== revision || typeof result !== "object" || !("GitChanges" in result)) return;
      const current = result.GitChanges;
      const readyPage = typeof current === "object" && "Ready" in current ? current.Ready : undefined;
      if (readyPage && !readyPage.refreshing && start >= readyPage.total) {
        const lastOffset = Math.floor(Math.max(0, readyPage.total - 1) / VCS_PAGE_SIZE) * VCS_PAGE_SIZE;
        if (lastOffset !== start) {
          showPage(lastOffset);
          return;
        }
      }
      const keepPolling = current === "Pending" || !!readyPage?.refreshing;
      batch(() => {
        setError("");
        setScanPending(current === "Pending");
        setPolling(keepPolling);
        if (current !== "Pending") {
          const moved = start !== offset();
          if (moved) setHighlight(0);
          if (moved || !sameGitPage(page(), current)) {
            setDisplayed({ offset: start, page: current });
          }
        }
        if (!isPoll) setFetchingPage(false);
      });
      if (keepPolling) {
        timer = setTimeout(() => void load(start, version, true), VCS_POLL_MS);
      }
    } catch (failure) {
      if (version === revision) {
        batch(() => {
          setError(String(failure));
          setPolling(false);
          setScanPending(false);
          if (!isPoll) setFetchingPage(false);
        });
      }
    } finally {
      if (version === revision && !isPoll) setFetchingPage(false);
    }
  }

  function showPage(start: number) {
    clearTimeout(timer);
    batch(() => {
      setError("");
      setPolling(false);
      setFetchingPage(true);
    });
    void load(start, ++revision, false);
  }

  async function refresh() {
    clearTimeout(timer);
    batch(() => {
      setAction("refresh");
      setError("");
      setPolling(false);
    });
    const version = ++revision;
    try {
      await coreCommands.dispatch("RefreshGitChanges");
      if (version === revision) await load(offset(), version, false);
    } catch (failure) {
      if (version === revision) {
        batch(() => {
          setError(String(failure));
          setPolling(false);
        });
      }
    } finally {
      setAction(undefined);
    }
  }

  async function jump(generation: number, index: number) {
    setAction("jump");
    try {
      await coreCommands.dispatch({ JumpGitChange: { generation, index } });
      props.onJump();
      dialog?.close();
    } catch (failure) {
      setError(String(failure));
    } finally {
      setAction(undefined);
    }
  }

  async function compare(generation: number, index: number, kind: GitDiffKind) {
    setAction("diff");
    try {
      await coreCommands.dispatch({ DiffGitChange: { generation, index, kind } });
      props.onDiff();
      dialog?.close();
    } catch (failure) {
      setError(String(failure));
    } finally {
      setAction(undefined);
    }
  }

  function selectedTargetPaths(): string[] {
    const chosen = marked();
    if (chosen.size > 0) return [...chosen];
    const row = rows()[active()];
    return row ? [row.path] : [];
  }

  function toggleMark(path: string) {
    setMarked((prev) => {
      const next = new Set(prev);
      if (next.has(path)) next.delete(path);
      else next.add(path);
      return next;
    });
  }

  function applyIndexOutcome(outcome: GitIndexOutcome) {
    if (outcome.status === "confirmation_required") {
      setPendingStageConfirm(outcome.prompt);
      setNotice("");
      return;
    }
    setPendingStageConfirm(null);
    setNotice(outcome.message);
    if (outcome.status === "applied") {
      setMarked(new Set<string>());
      showPage(offset());
    }
  }

  async function stageSelected() {
    const paths = selectedTargetPaths();
    if (paths.length === 0 || busy()) return;
    setAction("stage");
    setError("");
    try {
      const result = await coreCommands.dispatch({ StageGitFiles: { paths, confirmed: false } });
      if (result && typeof result === "object" && "GitIndexOutcome" in result) {
        applyIndexOutcome(result.GitIndexOutcome);
      }
    } catch (failure) {
      setError(String(failure));
    } finally {
      setAction(undefined);
    }
  }

  async function resolveStageConfirm(confirmed: boolean) {
    if (busy()) return;
    setAction("stage");
    setError("");
    try {
      const result = await coreCommands.dispatch({ ConfirmGitStage: { confirmed } });
      if (result && typeof result === "object" && "GitIndexOutcome" in result) {
        applyIndexOutcome(result.GitIndexOutcome);
      }
    } catch (failure) {
      setError(String(failure));
    } finally {
      setAction(undefined);
    }
  }

  async function unstageSelected() {
    const paths = selectedTargetPaths();
    if (paths.length === 0 || busy()) return;
    setAction("unstage");
    setError("");
    setPendingStageConfirm(null);
    try {
      const result = await coreCommands.dispatch({ UnstageGitFiles: { paths } });
      if (result && typeof result === "object" && "GitIndexOutcome" in result) {
        applyIndexOutcome(result.GitIndexOutcome);
      }
    } catch (failure) {
      setError(String(failure));
    } finally {
      setAction(undefined);
    }
  }

  const ready = () => {
    const current = page();
    return typeof current === "object" && "Ready" in current ? current.Ready : undefined;
  };
  const unavailable = () => {
    const current = page();
    return typeof current === "object" && "Unavailable" in current ? current.Unavailable : undefined;
  };

  const refreshing = () => action() === "refresh" || (polling() && (scanPending() || !!ready()?.refreshing));
  const scanning = () => refreshing() || (page() === "Pending" && !error());
  const rows = () => ready()?.rows ?? [];
  /** Highlight clamped to the rows on screen; a refresh can shorten the page. */
  const active = () => Math.max(0, Math.min(highlight(), rows().length - 1));
  const total = () => ready()?.total ?? 0;
  const totalPages = () => Math.max(1, Math.ceil(total() / VCS_PAGE_SIZE));
  const currentPage = () => Math.floor(offset() / VCS_PAGE_SIZE) + 1;
  const canPrevious = () => offset() > 0 && !busy() && !fetchingPage();
  const canNext = () => !!ready() && offset() + VCS_PAGE_SIZE < total() && !busy() && !fetchingPage();
  const canRefresh = () => !busy() && !fetchingPage() && !polling();

  /** Why a row cannot be opened right now, or undefined when it can. */
  function blocked(row: GitChangeRow): string | undefined {
    const current = ready();
    if (!row.can_jump) return "This name cannot be opened on this system.";
    if (!current || busy() || fetchingPage() || scanPending() || error() || current.refreshing
      || current.error || current.generation === 0) return "Wait for the scan to finish.";
    return undefined;
  }

  function open(index: number) {
    const row = rows()[index];
    const current = ready();
    if (!row || !current || blocked(row)) return;
    void jump(current.generation, offset() + index);
  }

  function diff(index: number, other: boolean) {
    const row = rows()[index];
    const current = ready();
    if (!row || !current || blocked(row)) return;
    void compare(current.generation, offset() + index, diffKind(row, other));
  }

  function move(index: number) {
    setHighlight(Math.max(0, Math.min(index, rows().length - 1)));
    document.getElementById(`git-change-row-${active()}`)?.scrollIntoView({ block: "nearest" });
  }

  function onKeyDown(event: KeyboardEvent) {
    if (pendingStageConfirm()) {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        void resolveStageConfirm(false);
      }
      return;
    }
    if (event.target instanceof HTMLButtonElement && (event.key === "Enter" || event.key === " ")) return;
    const step: Record<string, () => void> = {
      ArrowDown: () => move(active() + 1),
      ArrowUp: () => move(active() - 1),
      Home: () => move(0),
      End: () => move(rows().length - 1),
      PageDown: () => { if (canNext()) showPage(offset() + VCS_PAGE_SIZE); },
      PageUp: () => { if (canPrevious()) showPage(offset() - VCS_PAGE_SIZE); },
      Enter: () => open(active()),
      " ": () => {
        const row = rows()[active()];
        if (row) toggleMark(row.path);
      },
      s: () => { void stageSelected(); },
      S: () => { void stageSelected(); },
      u: () => { void unstageSelected(); },
      U: () => { void unstageSelected(); },
    };
    const handler = event.ctrlKey && event.key.toLowerCase() === "r"
      ? () => { if (canRefresh()) void refresh(); }
      : event.key === "F3" && !event.ctrlKey && !event.altKey
      ? () => diff(active(), event.shiftKey)
      : event.ctrlKey || event.altKey ? undefined : step[event.key];
    if (!handler) return;
    // Ctrl+R would otherwise reload the webview.
    event.preventDefault();
    event.stopPropagation();
    handler();
  }

  function focusList(list: HTMLUListElement) {
    queueMicrotask(() => {
      const focused = document.activeElement;
      if (list.isConnected && (focused == null || focused === document.body || focused === dialog)) list.focus();
    });
  }

  onMount(() => {
    dialog?.showModal();
    dialog?.focus();
    showPage(0);
  });
  onCleanup(() => {
    ++revision;
    clearTimeout(timer);
  });

  return (
    <dialog
      ref={dialog}
      class="shell-overlay git-changes"
      data-testid="git-changes"
      tabIndex={-1}
      aria-label="Git Changes"
      onClose={props.onClose}
      onKeyDown={onKeyDown}
    >
      <header class="shell-overlay__header git-changes__header">
        <div class="git-changes__title-row">
          <div class="git-changes__title-group">
            <h2 class="shell-overlay__title">Git Changes</h2>
            <Show when={ready()}>
              {result => (
                <>
                  <span class="git-changes__branch" data-testid="git-changes-branch" title="Current branch">
                    <Glyph name="gitBranch" class="git-changes__branch-icon" />
                    {result().branch ?? "Detached or unknown branch"}
                  </span>
                  <span class="git-changes__count-pill" classList={{ "git-changes__count-pill--clean": result().total === 0 }}>
                    {result().total === 0
                      ? "Clean"
                      : `${result().total.toLocaleString()} ${result().total === 1 ? "change" : "changes"}`}
                  </span>
                </>
              )}
            </Show>
          </div>
          <button
            type="button"
            class="git-changes__close-icon-btn"
            aria-label="Close Git Changes"
            title="Close (Esc)"
            onClick={() => dialog?.close()}
          >
            <Glyph name="close" class="git-changes__close-icon" />
          </button>
        </div>
        <p class="shell-overlay__hint git-changes__subtitle">
          Whole worktree, including files outside the active folder.
        </p>
      </header>

      <div class="git-changes__progress-track" classList={{ "git-changes__progress-track--active": scanning() || fetchingPage() }} aria-hidden="true">
        <div class="git-changes__progress-bar" />
      </div>

      <div class="shell-overlay__body git-changes__body">
        <Switch>
          <Match when={page() === "Pending"}>
            <div class="git-changes__state" role="status">
              <span class="action-spinner git-changes__state-spinner" aria-hidden="true" />
              <p class="git-changes__state-title">Scanning the worktree…</p>
              <p class="git-changes__state-detail">Reading Git status across the repository.</p>
            </div>
          </Match>
          <Match when={page() === "Disabled"}>
            <div class="git-changes__state" data-testid="git-changes-disabled">
              <Glyph name="gitBranch" class="git-changes__state-icon" />
              <p class="git-changes__state-title">Git integration is off</p>
              <p class="git-changes__state-detail">Turn it on in Settings → Version control.</p>
            </div>
          </Match>
          <Match when={page() === "Closed"}>
            <div class="git-changes__state">
              <Glyph name="gitBranch" class="git-changes__state-icon" />
              <p class="git-changes__state-title">No worktree open</p>
              <p class="git-changes__state-detail">Open Git Changes from a folder inside a Git worktree.</p>
            </div>
          </Match>
          <Match when={unavailable()}>
            {message => (
              <div class="git-changes__notice git-changes__notice--padded" data-testid="git-changes-unavailable">
                <Glyph name="warning" class="git-changes__notice-icon" />
                <p class="git-changes__notice-text">
                  <strong>Git status is unavailable.</strong> {message()}
                </p>
              </div>
            )}
          </Match>
          <Match when={ready()}>{result => <>
            <Show when={refreshing() || (fetchingPage() && !refreshing()) || (!error() && !refreshing() && result().error)}>
              <div class="git-changes__banners">
                <Show when={refreshing()}>
                  <p class="git-changes__status" role="status">
                    <Glyph name="arrowClockwise" class="git-changes__status-icon git-changes__spin" />
                    Refreshing. Showing the previous scan.
                  </p>
                </Show>
                <Show when={fetchingPage() && !refreshing()}>
                  <p class="git-changes__status" role="status">
                    <span class="action-spinner git-changes__status-spinner" aria-hidden="true" />
                    Loading changes…
                  </p>
                </Show>
                <Show when={!error() && !refreshing() && result().error}>{failure =>
                  <div class="git-changes__notice" role="alert">
                    <Glyph name="warning" class="git-changes__notice-icon" />
                    <p class="git-changes__notice-text">
                      <strong>Refresh failed.</strong> Showing the previous scan. {failure()}
                    </p>
                  </div>
                }</Show>
              </div>
            </Show>
            <Show
              when={result().rows.length > 0}
              fallback={
                <Show when={result().total === 0}>
                  <div class="git-changes__state git-changes__state--clean">
                    <Glyph name="checkCircle" class="git-changes__clean-icon" />
                    <p class="git-changes__state-title" data-testid="git-changes-clean">
                      {refreshing() || fetchingPage() || result().error || error()
                        ? "The previous scan found no changes."
                        : "Working tree is clean."}
                    </p>
                  </div>
                </Show>
              }
            >
              <div class="git-changes__columns" aria-hidden="true">
                <span title="Staged in the index">Staged</span>
                <span title="Changed in the working tree">Unstaged</span>
                <span>File</span>
              </div>
              <div class="git-changes__scroll">
                <ul
                  ref={focusList}
                  class="shell-overlay__list git-changes__list"
                  data-testid="git-changes-list"
                  role="listbox"
                  tabIndex={0}
                  aria-label="Changed files"
                  aria-activedescendant={rows().length > 0 ? `git-change-row-${active()}` : undefined}
                >
                  <For each={result().rows}>{(row, index) => {
                    const path = splitChangePath(row.path);
                    const isBlocked = () => blocked(row);
                    return (
                      <li
                        id={`git-change-row-${index()}`}
                        class="shell-overlay__row git-changes__row"
                        classList={{ "shell-overlay__row--active": index() === active() }}
                        role="option"
                        aria-selected={index() === active()}
                        aria-disabled={isBlocked() ? "true" : undefined}
                        aria-label={rowLabel(row)}
                        title={isBlocked() ?? "Open in its pane"}
                        data-testid={`git-change-row-${index()}`}
                        onClick={() => { setHighlight(index()); open(index()); }}
                      >
                        <For each={[["Staged", row.staged], ["Unstaged", row.unstaged]] as const}>
                          {([side, marker]) => {
                            const tone = gitMarkerTone(side, marker);
                            return (
                              <span
                                class={`git-changes__marker git-changes__marker--${tone}`}
                                title={markerLabel(side, marker)}
                              >{marker === "." ? "·" : marker}</span>
                            );
                          }}
                        </For>
                        <span class="git-changes__path">
                          <Show when={marked().has(row.path)}>
                            <span class="git-changes__marked" aria-label="Marked">* </span>
                          </Show>
                          <span class="git-changes__name">{path.name}</span>
                          <Show when={path.folder}>
                            <span class="git-changes__folder">{path.folder}</span>
                          </Show>
                          <Show when={row.original}>
                            {original => <span class="git-changes__renamed">← {original()}</span>}
                          </Show>
                        </span>
                        <span class="git-changes__row-end">
                          <Show when={row.conflict}>
                            <span class="git-changes__conflict">Conflict</span>
                          </Show>
                          <Show when={index() === active() && !isBlocked()}>
                            <kbd class="git-changes__row-enter" aria-hidden="true">↵</kbd>
                          </Show>
                        </span>
                      </li>
                    );
                  }}</For>
                </ul>
              </div>
            </Show>
          </>}</Match>
        </Switch>
        <Show when={pendingStageConfirm()}>
          {(prompt) => (
            <div class="git-changes__banners" data-testid="git-changes-stage-confirm">
              <div class="git-changes__notice" role="alert">
                <Glyph name="warning" class="git-changes__notice-icon" />
                <div class="git-changes__notice-text">
                  <p>{prompt().message}</p>
                  <p>
                    <button
                      type="button"
                      class="shell-overlay__btn shell-overlay__btn--primary"
                      data-testid="git-changes-confirm-stage"
                      disabled={busy()}
                      onClick={() => void resolveStageConfirm(true)}
                    >
                      Replace staged
                    </button>
                    {" "}
                    <button
                      type="button"
                      class="shell-overlay__btn"
                      data-testid="git-changes-cancel-stage"
                      disabled={busy()}
                      onClick={() => void resolveStageConfirm(false)}
                    >
                      Cancel
                    </button>
                  </p>
                </div>
              </div>
            </div>
          )}
        </Show>
        <Show when={notice()}>
          {(text) => (
            <div class="git-changes__banners">
              <p class="git-changes__status" role="status" data-testid="git-changes-notice">
                {text()}
              </p>
            </div>
          )}
        </Show>
        <Show when={error()}>{message =>
          <div class="git-changes__banners">
            <div class="git-changes__notice" role="alert">
              <Glyph name="warning" class="git-changes__notice-icon" />
              <p class="git-changes__notice-text">{message()}{ready() ? " Showing the previous page." : ""}</p>
            </div>
          </div>
        }</Show>
      </div>

      <footer class="shell-overlay__actions git-changes__actions">
        <div class="git-changes__footer-left">
          <Show when={ready() && total() > 0}>
            <div class="git-changes__pager">
              <Show when={totalPages() > 2}>
                <button
                  type="button"
                  class="shell-overlay__btn git-changes__page-edge"
                  aria-label="First page"
                  title="First page"
                  disabled={!canPrevious()}
                  onClick={() => showPage(0)}
                >«</button>
              </Show>
              <button
                type="button"
                class="shell-overlay__btn"
                aria-label="Previous page"
                title="Previous page (PageUp)"
                data-testid="git-changes-previous"
                disabled={!canPrevious()}
                onClick={() => showPage(offset() - VCS_PAGE_SIZE)}
              >Previous</button>
              <span class="git-changes__range-group">
                <span class="git-changes__range" data-testid="git-changes-range">
                  {offset() + 1}–{Math.min(offset() + rows().length, total())} of {total()}
                </span>
                <Show when={totalPages() > 1}>
                  <span class="git-changes__page-num">({currentPage()}/{totalPages()})</span>
                </Show>
              </span>
              <button
                type="button"
                class="shell-overlay__btn"
                aria-label="Next page"
                title="Next page (PageDown)"
                data-testid="git-changes-next"
                disabled={!canNext()}
                onClick={() => showPage(offset() + VCS_PAGE_SIZE)}
              >Next</button>
              <Show when={totalPages() > 2}>
                <button
                  type="button"
                  class="shell-overlay__btn git-changes__page-edge"
                  aria-label="Last page"
                  title="Last page"
                  disabled={!canNext()}
                  onClick={() => showPage((totalPages() - 1) * VCS_PAGE_SIZE)}
                >»</button>
              </Show>
            </div>
          </Show>
          <div class="git-changes__hints" aria-hidden="true">
            <span class="git-changes__hint"><kbd class="git-changes__kbd">↑↓</kbd><span>Move</span></span>
            <span class="git-changes__hint"><kbd class="git-changes__kbd">Space</kbd><span>Mark</span></span>
            <span class="git-changes__hint"><kbd class="git-changes__kbd">S</kbd><span>Stage</span></span>
            <span class="git-changes__hint"><kbd class="git-changes__kbd">U</kbd><span>Unstage</span></span>
            <span class="git-changes__hint"><kbd class="git-changes__kbd">↵</kbd><span>Open</span></span>
            <span class="git-changes__hint"><kbd class="git-changes__kbd">F3</kbd><span>Diff</span></span>
            <span class="git-changes__hint"><kbd class="git-changes__kbd">Ctrl+R</kbd><span>Refresh</span></span>
            <span class="git-changes__hint"><kbd class="git-changes__kbd">Esc</kbd><span>Close</span></span>
          </div>
        </div>
        <div class="git-changes__buttons">
          <button
            type="button"
            class="shell-overlay__btn git-changes__action-btn"
            title="Stage marked whole files (S)"
            data-testid="git-changes-stage"
            disabled={busy() || rows().length === 0}
            onClick={() => void stageSelected()}
          >Stage</button>
          <button
            type="button"
            class="shell-overlay__btn git-changes__action-btn"
            title="Unstage marked whole files (U)"
            data-testid="git-changes-unstage"
            disabled={busy() || rows().length === 0}
            onClick={() => void unstageSelected()}
          >Unstage</button>
          <button
            type="button"
            class="shell-overlay__btn git-changes__action-btn"
            title="Refresh (Ctrl+R)"
            data-testid="git-changes-refresh"
            disabled={!canRefresh()}
            onClick={() => void refresh()}
          >
            <Glyph name="arrowClockwise" class={`git-changes__btn-icon${scanning() ? " git-changes__spin" : ""}`} />Refresh</button>
          <button
            type="button"
            class="shell-overlay__btn shell-overlay__btn--primary"
            data-testid="git-changes-close"
            onClick={() => dialog?.close()}
          >Close</button>
        </div>
      </footer>
    </dialog>
  );
}
