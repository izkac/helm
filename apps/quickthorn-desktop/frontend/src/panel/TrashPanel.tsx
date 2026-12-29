/**
 * The session-scoped Trash route panel (Tasks 5.1 / 5.2).
 *
 * Renders solely from core's bounded `Query::TrashWindow` (at most 256 rows per
 * request; default page size 64). Never sorts, filters or resolves rows in JS.
 * Every mutation (`trash.restore`, `trash.restore_to`, `trash.purge`,
 * `trash.empty`, `OpenOsTrash`) dispatches through the shared
 * `CoreCommandGateway` and carries a bounded `TrashCapture`.
 */
import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";

import { query as defaultQueryCore } from "../api";
import type { CoreCommandGateway } from "../coreCommandGateway";
import type {
  PaneSide,
  Query,
  QueryResult,
  TrashCapture,
  TrashRow,
  TrashSortField,
  TrashWindow,
} from "../generated/api";
import { PHOSPHOR_VIEWBOX, phosphorPaths } from "../icons/phosphor";
import {
  buildTrashCapture,
  formatTrashDeletedAt,
  formatTrashOriginalLocation,
  formatTrashSize,
  formatTrashSourceBadge,
  nextTrashSort,
  openOsTrashLabel,
  TRASH_PAGE_LEN,
  trashActionAvailability,
  trashContextMenuActions,
  trashTruncationBanner,
  type TrashContextAction,
} from "./trashPanel";

/** Regular-weight 256-grid trash bin glyph matching the Phosphor icon set. */
const TRASH_ICON_PATH =
  "M216,48H176V40a24,24,0,0,0-24-24H104A24,24,0,0,0,80,40v8H40a8,8,0,0,0,0,16h8V208a16,16,0,0,0,16,16H192a16,16,0,0,0,16-16V64h8a8,8,0,0,0,0-16ZM96,40a8,8,0,0,1,8-8h48a8,8,0,0,1,8,8v8H96Zm96,168H64V64H192ZM112,104v64a8,8,0,0,1-16,0V104a8,8,0,0,1,16,0Zm48,0v64a8,8,0,0,1-16,0V104a8,8,0,0,1,16,0Z";

/** Rows stepped by PageUp / PageDown inside the bounded Trash page. */
const TRASH_PAGE_STEP = 16;

export interface TrashPanelProps {
  side: PaneSide;
  tab: number;
  /** Bumped on `Event::TrashUpdated` for this tab so the panel re-queries core. */
  revision: number;
  /** True when the sibling pane's active tab is a File route (`trash.restore_to`). */
  otherPaneIsFile: boolean;
  commandGateway: CoreCommandGateway;
  /** Route a Trash command (`trash.restore`, `trash.restore_to`, `trash.purge`, `trash.empty`). */
  onRunTrashCommand: (
    commandId: "trash.restore" | "trash.restore_to" | "trash.purge" | "trash.empty",
    capture: TrashCapture,
  ) => Promise<void>;
  /** Navigate back in this tab's history (activates this tab/pane first). */
  onBack: (tab: number) => void;
  /** Show an actionable error/hint in the shell status line. */
  onError: (message: string | null) => void;
  /** Activate this pane and tab when interacted with. */
  onFocusPane: (side: PaneSide, tab: number) => Promise<void> | void;
  /** Injectable query seam for tests. */
  queryCore?: (q: Query) => Promise<QueryResult>;
}

interface RowMenuState {
  row: TrashRow;
  x: number;
  y: number;
}

function rowIconPath(kind: TrashRow["kind"]): string {
  if (kind === "directory") return phosphorPaths.dir;
  if (kind === "symlink") return phosphorPaths.symlink;
  return phosphorPaths.file;
}

export function TrashPanel(props: TrashPanelProps) {
  const queryCore = props.queryCore ?? defaultQueryCore;
  const [windowData, setWindowData] = createSignal<TrashWindow | null>(null);
  const [offset, setOffset] = createSignal(0);
  const [filterInput, setFilterInput] = createSignal("");
  const [loadError, setLoadError] = createSignal<string | null>(null);
  const [rowMenu, setRowMenu] = createSignal<RowMenuState | null>(null);
  let panelRef: HTMLElement | undefined;
  let filterRef: HTMLInputElement | undefined;
  let fetchSeq = 0;
  let filterPending = 0;

  async function fetchWindow(requestedOffset = offset()): Promise<TrashWindow | null> {
    const seq = ++fetchSeq;
    try {
      const result = await queryCore({
        TrashWindow: {
          pane: props.side,
          tab: props.tab,
          offset: requestedOffset,
          len: TRASH_PAGE_LEN,
        },
      });
      if (seq !== fetchSeq) return null;
      if (!("TrashWindow" in result)) {
        setLoadError("Unexpected response when reading Trash.");
        return null;
      }
      const win = result.TrashWindow;
      setWindowData(win);
      if (filterPending === 0) {
        setFilterInput(win.filter);
      }
      setLoadError(null);
      if (requestedOffset > 0 && requestedOffset >= win.filtered_total && win.filtered_total > 0) {
        const clamped = Math.floor((win.filtered_total - 1) / TRASH_PAGE_LEN) * TRASH_PAGE_LEN;
        setOffset(clamped);
        return fetchWindow(clamped);
      }
      return win;
    } catch (err) {
      if (seq === fetchSeq) {
        setLoadError(err instanceof Error ? err.message : String(err));
      }
      return null;
    }
  }

  createEffect(() => {
    void props.side;
    void props.tab;
    filterPending = 0;
    setOffset(0);
  });

  createEffect(() => {
    void props.side;
    void props.tab;
    void props.revision;
    void offset();
    void fetchWindow();
  });

  // Dismiss the row context menu on outside click or Escape.
  createEffect(() => {
    if (rowMenu() == null) return;
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as HTMLElement | null;
      if (target?.closest('[data-testid="trash-context-menu"]')) return;
      setRowMenu(null);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        setRowMenu(null);
      }
    };
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    onCleanup(() => {
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
    });
  });

  const availability = () => trashActionAvailability(windowData(), props.otherPaneIsFile);
  const truncation = () => {
    const win = windowData();
    return win ? trashTruncationBanner(win) : null;
  };
  const sourceBadges = () => (windowData()?.sources ?? []).map(formatTrashSourceBadge);

  function scrollCursorIntoView(): void {
    queueMicrotask(() => {
      const el = panelRef?.querySelector<HTMLElement>(".trash-panel__row.row--cursor");
      if (typeof el?.scrollIntoView === "function") {
        el.scrollIntoView({ block: "nearest" });
      }
    });
  }

  async function dispatchTrashMutation(
    cmd: Parameters<CoreCommandGateway["dispatch"]>[0],
    options: { resetOffset?: boolean; revealCursor?: boolean } = {},
  ): Promise<void> {
    await props.onFocusPane(props.side, props.tab);
    props.onError(null);
    try {
      await props.commandGateway.dispatch(cmd);
      if (options.resetOffset) setOffset(0);
      await fetchWindow(options.resetOffset ? 0 : offset());
      if (options.revealCursor) scrollCursorIntoView();
    } catch (err) {
      props.onError(err instanceof Error ? err.message : String(err));
    }
  }

  async function runAction(
    commandId: "trash.restore" | "trash.restore_to" | "trash.purge" | "trash.empty",
  ): Promise<void> {
    const win = windowData();
    if (win == null) return;
    await props.onFocusPane(props.side, props.tab);
    await props.onRunTrashCommand(commandId, buildTrashCapture(win));
    await fetchWindow();
  }

  async function runRowContextAction(row: TrashRow, action: TrashContextAction): Promise<void> {
    setRowMenu(null);
    if (action.disabled) return;
    await props.onFocusPane(props.side, props.tab);
    props.onError(null);
    try {
      // Address the right-clicked row explicitly by opaque key: if it is not
      // already part of a multi-selection, clear selection and move cursor to
      // this exact key before capturing the fresh TrashCapture.
      if (!row.selected) {
        await props.commandGateway.dispatch({
          ClearTrashSelection: { pane: props.side, tab: props.tab },
        });
        await props.commandGateway.dispatch({
          SetTrashCursor: { pane: props.side, tab: props.tab, key: row.key },
        });
      }
      const fresh = await fetchWindow();
      if (fresh == null) return;
      await props.onRunTrashCommand(action.id, buildTrashCapture(fresh));
      await fetchWindow();
    } catch (err) {
      props.onError(err instanceof Error ? err.message : String(err));
    }
  }

  function onHeaderSort(field: TrashSortField): void {
    const win = windowData();
    if (win == null || win.support.state === "unsupported") return;
    const next = nextTrashSort(win.sort, field);
    void dispatchTrashMutation(
      { SetTrashSort: { pane: props.side, tab: props.tab, sort: next } },
      { resetOffset: true },
    );
  }

  function onFilterChange(value: string): void {
    setFilterInput(value);
    filterPending += 1;
    void dispatchTrashMutation(
      { SetTrashFilter: { pane: props.side, tab: props.tab, filter: value } },
      { resetOffset: true },
    ).finally(() => {
      filterPending = Math.max(0, filterPending - 1);
    });
  }

  function clearFilterAndFocusPanel(): void {
    if (filterInput() !== "") {
      onFilterChange("");
    }
    panelRef?.focus();
  }

  function moveCursor(target: TrashRow | undefined): void {
    if (!target) return;
    void dispatchTrashMutation(
      { SetTrashCursor: { pane: props.side, tab: props.tab, key: target.key } },
      { revealCursor: true },
    );
  }

  function onPanelKeyDown(event: KeyboardEvent): void {
    if (event.target instanceof HTMLInputElement || event.target instanceof HTMLTextAreaElement) {
      return;
    }
    if ((event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && event.key.toLowerCase() === "f") {
      event.preventDefault();
      event.stopPropagation();
      filterRef?.focus();
      filterRef?.select();
      return;
    }
    if (event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return;
    if (event.key === "Backspace") {
      event.preventDefault();
      event.stopPropagation();
      props.onBack(props.tab);
      return;
    }
    if (event.key === "Escape") {
      const win = windowData();
      if (filterInput() !== "") {
        event.preventDefault();
        event.stopPropagation();
        onFilterChange("");
      } else if ((win?.selected_count ?? 0) > 0) {
        event.preventDefault();
        event.stopPropagation();
        void dispatchTrashMutation({ ClearTrashSelection: { pane: props.side, tab: props.tab } });
      }
      return;
    }
    const win = windowData();
    if (win == null || win.rows.length === 0) return;
    const rows = win.rows;
    const curIndex = win.cursor == null ? -1 : rows.findIndex((r) => r.key === win.cursor);
    if (event.key === "ArrowDown") {
      event.preventDefault();
      event.stopPropagation();
      moveCursor(rows[Math.min(rows.length - 1, curIndex + 1)]);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      event.stopPropagation();
      moveCursor(rows[curIndex <= 0 ? 0 : curIndex - 1]);
    } else if (event.key === "PageDown") {
      event.preventDefault();
      event.stopPropagation();
      moveCursor(rows[Math.min(rows.length - 1, (curIndex < 0 ? 0 : curIndex) + TRASH_PAGE_STEP)]);
    } else if (event.key === "PageUp") {
      event.preventDefault();
      event.stopPropagation();
      moveCursor(rows[Math.max(0, (curIndex < 0 ? 0 : curIndex) - TRASH_PAGE_STEP)]);
    } else if (event.key === "Home") {
      event.preventDefault();
      event.stopPropagation();
      moveCursor(rows[0]);
    } else if (event.key === "End") {
      event.preventDefault();
      event.stopPropagation();
      moveCursor(rows[rows.length - 1]);
    } else if ((event.key === " " || event.key === "Insert") && curIndex >= 0) {
      event.preventDefault();
      event.stopPropagation();
      const current = rows[curIndex];
      const advance = event.key === "Insert" ? rows[Math.min(rows.length - 1, curIndex + 1)] : undefined;
      if (current) {
        void (async () => {
          await dispatchTrashMutation({
            ToggleTrashSelect: { pane: props.side, tab: props.tab, key: current.key },
          });
          if (advance && advance.key !== current.key) {
            await dispatchTrashMutation(
              { SetTrashCursor: { pane: props.side, tab: props.tab, key: advance.key } },
              { revealCursor: true },
            );
          }
        })();
      }
    }
  }

  function onRowClick(row: TrashRow, event: MouseEvent): void {
    panelRef?.focus();
    setRowMenu(null);
    if (event.ctrlKey || event.metaKey) {
      void dispatchTrashMutation({
        ToggleTrashSelect: { pane: props.side, tab: props.tab, key: row.key },
      });
    } else {
      void dispatchTrashMutation({
        SetTrashCursor: { pane: props.side, tab: props.tab, key: row.key },
      });
    }
  }

  function onRowContextMenu(row: TrashRow, event: MouseEvent): void {
    event.preventDefault();
    event.stopPropagation();
    void props.onFocusPane(props.side, props.tab);
    setRowMenu({ row, x: event.clientX, y: event.clientY });
  }

  function onOpenOsTrash(): void {
    void dispatchTrashMutation("OpenOsTrash");
  }

  function sortIndicator(field: TrashSortField): string {
    const sort = windowData()?.sort;
    if (sort == null || sort.field !== field) return "";
    return sort.descending ? " ↓" : " ↑";
  }

  const unsupportedSupport = () => {
    const s = windowData()?.support;
    return s?.state === "unsupported" ? s : null;
  };
  const pageRangeText = () => {
    const win = windowData();
    if (win == null || win.filtered_total === 0) return "0 items";
    const start = offset() + 1;
    const end = Math.min(offset() + win.rows.length, win.filtered_total);
    if (win.filtered_total <= TRASH_PAGE_LEN) {
      return `${win.filtered_total.toLocaleString()} ${win.filtered_total === 1 ? "item" : "items"}`;
    }
    return `${start}–${end} of ${win.filtered_total.toLocaleString()}`;
  };

  return (
    <section
      ref={panelRef}
      class="pane__body trash-panel"
      data-testid={`pane-${props.side}-trash-panel`}
      aria-label={`Trash (${props.side} pane)`}
      tabIndex={-1}
      onPointerDown={() => void props.onFocusPane(props.side, props.tab)}
      onKeyDown={onPanelKeyDown}
    >
      <header class="trash-panel__header">
        <div class="trash-panel__title-group">
          <button
            type="button"
            class="trash-panel__icon-btn"
            data-testid={`trash-${props.side}-back`}
            aria-label="Back to previous folder"
            title="Back (Backspace)"
            onClick={() => props.onBack(props.tab)}
          >
            <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
              <path d={phosphorPaths.arrowLeft} />
            </svg>
          </button>
          <svg class="trash-panel__title-icon" viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
            <path d={TRASH_ICON_PATH} />
          </svg>
          <h2 class="trash-panel__title">Trash</h2>
          <Show when={windowData()?.loading}>
            <span class="trash-panel__badge" role="status">Loading…</span>
          </Show>
        </div>
        <div class="trash-panel__controls">
          <div class="trash-panel__filter-wrap">
            <svg class="trash-panel__filter-icon" viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
              <path d={phosphorPaths.magnifyingGlass} />
            </svg>
            <input
              ref={filterRef}
              type="search"
              class="trash-panel__filter"
              data-testid={`trash-${props.side}-filter`}
              aria-label="Filter Trash items"
              placeholder="Filter Trash… (Ctrl+F)"
              value={filterInput()}
              onInput={(e) => onFilterChange(e.currentTarget.value)}
              onKeyDown={(e) => {
                e.stopPropagation();
                if (e.key === "Escape") {
                  e.preventDefault();
                  clearFilterAndFocusPanel();
                } else if (e.key === "ArrowDown") {
                  e.preventDefault();
                  panelRef?.focus();
                }
              }}
            />
            <Show when={filterInput() !== ""}>
              <button
                type="button"
                class="trash-panel__filter-clear"
                aria-label="Clear filter"
                title="Clear filter"
                onClick={clearFilterAndFocusPanel}
              >
                <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
                  <path d={phosphorPaths.close} />
                </svg>
              </button>
            </Show>
          </div>
          <button
            type="button"
            class="trash-panel__icon-btn"
            data-testid={`trash-${props.side}-refresh`}
            aria-label="Refresh Trash"
            title="Refresh Trash (Ctrl+R)"
            onClick={() => void dispatchTrashMutation({ RefreshTrash: { pane: props.side, tab: props.tab } })}
          >
            <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
              <path d={phosphorPaths.arrowClockwise} />
            </svg>
          </button>
        </div>
      </header>

      <div class="trash-panel__subbar">
        <div class="trash-panel__actions" role="toolbar" aria-label="Trash actions">
          <button
            type="button"
            class="trash-panel__btn trash-panel__btn--primary"
            data-testid={`trash-${props.side}-restore`}
            disabled={!availability().canRestore}
            title={availability().restoreTitle}
            onClick={() => void runAction("trash.restore")}
          >
            Restore
          </button>
          <button
            type="button"
            class="trash-panel__btn"
            data-testid={`trash-${props.side}-restore-to`}
            disabled={!availability().canRestoreToOther}
            title={availability().restoreToOtherTitle}
            onClick={() => void runAction("trash.restore_to")}
          >
            Restore to other pane
          </button>
          <button
            type="button"
            class="trash-panel__btn trash-panel__btn--danger"
            data-testid={`trash-${props.side}-purge`}
            disabled={!availability().canPurge}
            title={availability().purgeTitle}
            onClick={() => void runAction("trash.purge")}
          >
            Delete permanently
          </button>
          <button
            type="button"
            class="trash-panel__btn trash-panel__btn--danger"
            data-testid={`trash-${props.side}-empty`}
            disabled={!availability().canEmpty}
            title={availability().emptyTitle}
            onClick={() => void runAction("trash.empty")}
          >
            Empty Trash
          </button>
        </div>

        <Show when={sourceBadges().length > 0}>
          <div class="trash-panel__sources" data-testid={`trash-${props.side}-sources`}>
            <For each={sourceBadges()}>
              {(badge) => (
                <span
                  class="trash-panel__source-pill"
                  data-source-state={badge.state}
                  title={badge.detail ?? `${badge.label}: ${badge.stateText}`}
                >
                  <span>{badge.label}: {badge.stateText}</span>
                  <Show when={badge.warnings}>{(w) => <span> · {w()}</span>}</Show>
                </span>
              )}
            </For>
          </div>
        </Show>
      </div>

      <Show when={truncation()}>
        {(banner) => (
          <p class="trash-panel__banner" role="status" data-testid={`trash-${props.side}-truncated`}>
            {banner()}
          </p>
        )}
      </Show>

      <Show when={loadError()}>
        {(err) => (
          <p class="trash-panel__banner trash-panel__banner--error" role="alert">
            {err()}
          </p>
        )}
      </Show>

      <Show
        when={unsupportedSupport()}
        fallback={
          <>
            <div class="trash-panel__table-wrap">
              <div class="trash-panel__col-headers" role="row">
                <button
                  type="button"
                  class="panel__sort-button trash-panel__col-header"
                  data-testid={`trash-${props.side}-sort-name`}
                  onClick={() => onHeaderSort("name")}
                >
                  <span>Name</span>
                  <Show when={sortIndicator("name")}>
                    <span class="panel__sort-direction">{sortIndicator("name")}</span>
                  </Show>
                </button>
                <button
                  type="button"
                  class="panel__sort-button trash-panel__col-header"
                  data-testid={`trash-${props.side}-sort-original`}
                  onClick={() => onHeaderSort("original_location")}
                >
                  <span>Original location</span>
                  <Show when={sortIndicator("original_location")}>
                    <span class="panel__sort-direction">{sortIndicator("original_location")}</span>
                  </Show>
                </button>
                <button
                  type="button"
                  class="panel__sort-button trash-panel__col-header"
                  data-testid={`trash-${props.side}-sort-deleted`}
                  onClick={() => onHeaderSort("deleted_at")}
                >
                  <span>Deleted</span>
                  <Show when={sortIndicator("deleted_at")}>
                    <span class="panel__sort-direction">{sortIndicator("deleted_at")}</span>
                  </Show>
                </button>
                <button
                  type="button"
                  class="panel__sort-button trash-panel__col-header trash-panel__col-header--size"
                  data-testid={`trash-${props.side}-sort-size`}
                  onClick={() => onHeaderSort("size")}
                >
                  <span>Size</span>
                  <Show when={sortIndicator("size")}>
                    <span class="panel__sort-direction">{sortIndicator("size")}</span>
                  </Show>
                </button>
              </div>
              <Show
                when={(windowData()?.rows.length ?? 0) > 0}
                fallback={
                  <div class="empty-state trash-panel__empty" data-testid={`trash-${props.side}-empty-state`}>
                    <p class="empty-state__title">
                      {windowData()?.loading
                        ? "Reading Trash…"
                        : filterInput() !== ""
                          ? "No Trash items match this filter"
                          : "Trash is empty"}
                    </p>
                    <p class="empty-state__hint">
                      {filterInput() !== ""
                        ? "Clear the filter to see all retained items."
                        : "Deleted local files appear here until restored or permanently deleted."}
                    </p>
                  </div>
                }
              >
                <div class="trash-panel__rows" role="listbox" aria-label="Trash items">
                  <For each={windowData()?.rows ?? []}>
                    {(row) => {
                      const isCursor = () => windowData()?.cursor === row.key;
                      return (
                        <div
                          class="row trash-panel__row"
                          classList={{
                            "row--cursor": isCursor(),
                            "row--selected": row.selected,
                            "row--dir": row.kind === "directory",
                            "row--symlink": row.kind === "symlink",
                          }}
                          role="option"
                          aria-selected={row.selected || isCursor()}
                          data-testid="trash-row"
                          data-trash-key={row.key}
                          onClick={(e) => onRowClick(row, e)}
                          onContextMenu={(e) => onRowContextMenu(row, e)}
                        >
                          <span class="row__name-cell trash-panel__cell--name" title={row.name}>
                            <input
                              type="checkbox"
                              class="row__check"
                              classList={{ "row__check--on": row.selected }}
                              checked={row.selected}
                              tabIndex={-1}
                              aria-label={`Select ${row.name}`}
                              data-testid="trash-row-check"
                              onClick={(e) => e.stopPropagation()}
                              onChange={() => {
                                panelRef?.focus();
                                void dispatchTrashMutation({
                                  ToggleTrashSelect: {
                                    pane: props.side,
                                    tab: props.tab,
                                    key: row.key,
                                  },
                                });
                              }}
                            />
                            <svg
                              class="row__icon"
                              viewBox={PHOSPHOR_VIEWBOX}
                              fill="currentColor"
                              aria-hidden="true"
                            >
                              <path d={rowIconPath(row.kind)} />
                            </svg>
                            <span class="row__name">{row.name}</span>
                          </span>
                          <span
                            class="row__modified trash-panel__cell trash-panel__cell--location"
                            title={formatTrashOriginalLocation(row.original_location)}
                          >
                            {formatTrashOriginalLocation(row.original_location)}
                          </span>
                          <span class="row__modified trash-panel__cell trash-panel__cell--deleted">
                            {formatTrashDeletedAt(row.deleted_at_secs)}
                          </span>
                          <span class="row__size trash-panel__cell trash-panel__cell--size">
                            {formatTrashSize(row.size_bytes, row.kind)}
                          </span>
                        </div>
                      );
                    }}
                  </For>
                </div>
              </Show>
            </div>

            <footer class="panel__footer trash-panel__footer" data-testid={`trash-${props.side}-footer`}>
              <span>
                {pageRangeText()}
                <Show when={(windowData()?.selected_count ?? 0) > 0}>
                  {` · ${windowData()?.selected_count.toLocaleString()} selected`}
                </Show>
              </span>
              <Show when={(windowData()?.filtered_total ?? 0) > TRASH_PAGE_LEN}>
                <div class="trash-panel__pager">
                  <button
                    type="button"
                    class="trash-panel__pager-btn"
                    disabled={offset() === 0}
                    onClick={() => setOffset(Math.max(0, offset() - TRASH_PAGE_LEN))}
                  >
                    Previous
                  </button>
                  <button
                    type="button"
                    class="trash-panel__pager-btn"
                    disabled={offset() + TRASH_PAGE_LEN >= (windowData()?.filtered_total ?? 0)}
                    onClick={() => setOffset(offset() + TRASH_PAGE_LEN)}
                  >
                    Next
                  </button>
                </div>
              </Show>
            </footer>
          </>
        }
      >
        {(unsupported) => (
          <div class="empty-state trash-panel__unsupported" data-testid={`trash-${props.side}-unsupported`}>
            <p class="empty-state__title">Trash browsing is not supported on this platform</p>
            <p class="empty-state__hint">{unsupported().reason}</p>
            <Show when={unsupported().can_open_os_trash}>
              <button
                type="button"
                class="trash-panel__btn trash-panel__btn--primary"
                data-testid={`trash-${props.side}-open-os`}
                onClick={onOpenOsTrash}
              >
                {openOsTrashLabel(unsupported().reason)}
              </button>
            </Show>
          </div>
        )}
      </Show>

      <Show when={rowMenu()}>
        {(menu) => (
          <div
            class="trash-panel__context-menu"
            role="menu"
            data-testid="trash-context-menu"
            style={{ left: `${menu().x}px`, top: `${menu().y}px` }}
          >
            <For each={trashContextMenuActions(menu().row, props.otherPaneIsFile)}>
              {(action) => (
                <button
                  type="button"
                  role="menuitem"
                  class="trash-panel__context-item"
                  classList={{ "trash-panel__context-item--danger": action.danger }}
                  data-testid={`trash-ctx-${action.id.replace(".", "-")}`}
                  disabled={action.disabled}
                  title={action.reason ?? action.label}
                  onClick={() => void runRowContextAction(menu().row, action)}
                >
                  {action.label}
                </button>
              )}
            </For>
          </div>
        )}
      </Show>
    </section>
  );
}
