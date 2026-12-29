import { createEffect, createMemo, createSignal, createUniqueId, Index, on, onCleanup, Show, untrack } from "solid-js";
import { CoreError, query as queryCore } from "../api";
import { ContextMenu } from "../context-menu/ContextMenu";
import type { ContextMenuCommand } from "../context-menu/contextMenuModel";
import type { CoreCommandGateway } from "../coreCommandGateway";
import type { FolderTreeResult, FolderTreeRow, FolderTreeView, PaneSide, TreeOpenTarget } from "../generated/api";
import { PHOSPHOR_VIEWBOX, phosphorPaths } from "../icons/phosphor";
import { displayPath } from "../nativePath";
import { unavailablePresentation } from "./recoveryPane";

export function treeViewAddress(view: FolderTreeView): string {
  if (view === "shared") return view;
  return "side" in view ? view.side : `tab:${view.tab}`;
}

export type SubscribeFolderTree = (view: FolderTreeView, refresh: () => void) => () => void;

export interface FolderTreeProps {
  view: FolderTreeView;
  side?: PaneSide;
  gateway: Pick<CoreCommandGateway, "execute">;
  subscribe: SubscribeFolderTree;
  query?: typeof queryCore;
  viewportRows?: () => number;
  temporary?: boolean;
  canFocus?: boolean;
  treeId?: string;
  onPresence?: (present: boolean) => void;
  onMenuOpenChange?: (open: boolean) => void;
  onTemporaryClosedWithFocus?: () => void;
  onAction?: (id: string) => void;
  onError?: (message: string) => void;
}

function nodeState(row: FolderTreeRow): string {
  switch (row.state.kind) {
    // An unread folder is the normal state of every closed branch (F01): its
    // chevron says enough, and a badge on each row would crowd out the names.
    case "not_loaded": return "";
    case "loading":
      switch (row.state.phase) {
        case "streaming": return "Loading…";
        case "slow": return "Slow";
        case "stalled": return "Stalled";
      }
      break;
    case "no_subfolders": return "No subfolders";
    case "truncated": return `${row.state.omitted.toLocaleString()} more`;
    case "failed": return "Couldn't load";
    case "unavailable": return "Unavailable";
  }
  return "";
}

function unavailableReason(state: Extract<FolderTreeRow["state"], { kind: "unavailable" }>): string {
  return state.reason.kind === "mount_removed"
    ? "The location is no longer mounted."
    : new CoreError(state.reason.error).message;
}

function nodeDetails(row: FolderTreeRow): string {
  const state = row.state;
  const details = [row.kind === "archive" && "Mounted archive", row.kind === "link" && "Folder link", row.is_hidden && "Hidden folder"];
  if (state.kind === "not_loaded") details.push("Not loaded");
  if (state.kind === "loading" && state.phase === "slow") details.push("Taking longer…");
  if (state.kind === "loading" && state.phase === "stalled") details.push("Collapse to cancel");
  if (state.kind === "truncated") details.push(`${state.omitted.toLocaleString()} more subfolders`);
  if (state.kind === "failed") details.push(new CoreError(state.error).message);
  if (state.kind === "unavailable") details.push(unavailableReason(state));
  return details.filter(Boolean).join(" · ");
}

function canExpand(row: FolderTreeRow): boolean {
  return row.state.kind !== "no_subfolders" && row.state.kind !== "unavailable";
}

function menuCommands(row: FolderTreeRow, inPaneSide?: PaneSide): readonly ContextMenuCommand[] {
  const disabledReason = row.state.kind === "unavailable" ? unavailableReason(row.state) : undefined;
  const opposite = inPaneSide === "left" ? "right" : "left";
  return [
    { kind: "command", id: "tree.open", args: { target: "default" },
      title: inPaneSide ? `Open in ${opposite} pane` : "Open",
      shortcut: "Enter", testId: "tree-menu-open", disabledReason },
    { kind: "command", id: "tree.open", args: { target: "other" },
      title: inPaneSide ? `Open in ${inPaneSide} pane` : "Open in other pane",
      shortcut: "Shift+Enter", testId: "tree-menu-other", disabledReason },
    { kind: "command", id: "tree.reload", title: "Reload", shortcut: "Ctrl+R", testId: "tree-menu-reload" },
  ];
}

const ROW_LIMIT = 256;
const DEFAULT_ROW_HEIGHT = 27;

export function FolderTree(props: FolderTreeProps) {
  const [window, setWindow] = createSignal<FolderTreeResult>();
  const [windowOffset, setWindowOffset] = createSignal(0);
  const [rowHeight, setRowHeight] = createSignal(DEFAULT_ROW_HEIGHT);
  const [pageRows, setPageRows] = createSignal(1);
  const [error, setError] = createSignal<string>();
  const [menu, setMenu] = createSignal<{ row: FolderTreeRow; origin: HTMLElement; x: number; y: number }>();
  let section: HTMLElement | undefined;
  let scroller: HTMLDivElement | undefined;
  let measureRow: HTMLSpanElement | undefined;
  let disposed = false;
  let revealFocus = false;
  let revealPending = false;
  let sequence = 0;
  let requested: { offset: number; len: number; page: number; measured: boolean } | undefined;
  const title = () => props.temporary ? "Temporary tree" : "Folder tree";
  const inPane = () => typeof props.view === "object" && "tab" in props.view;
  const focusAllowed = () => !inPane() || props.canFocus === true;
  const currentFocus = () => scroller?.contains(document.activeElement) ?? false;
  const ownsFocus = () => section?.contains(document.activeElement)
    || (menu() != null && document.activeElement?.closest(".context-menu") != null);
  const present = createMemo(() => Boolean(window()));
  const menuOpen = createMemo(() => menu() != null);
  const cursorDetail = () => {
    const row = window()?.rows.find(row => row.has_cursor);
    return row && nodeDetails(row);
  };

  createEffect(() => {
    if (!menuOpen()) return;
    props.onMenuOpenChange?.(true);
    onCleanup(() => props.onMenuOpenChange?.(false));
  });

  function focusCursor() {
    (scroller?.querySelector<HTMLElement>('[aria-selected="true"]') ?? scroller)?.focus({ preventScroll: true });
  }

  // The tree invalidation can arrive before the workspace's new active side.
  createEffect(on(() => inPane() && focusAllowed(), active => {
    if (active && window()?.focused && !menuOpen()) focusCursor();
  }));

  function viewport() {
    const height = rowHeight();
    const scrollTop = scroller?.scrollTop ?? 0;
    const offset = Math.floor(scrollTop / height);
    const visible = scroller?.clientHeight || height;
    const len = Math.min(ROW_LIMIT, props.viewportRows?.() ?? Math.ceil((visible + scrollTop % height) / height));
    return { offset, len, page: props.viewportRows?.() ?? Math.max(1, Math.floor(visible / height)) };
  }

  async function refresh(force = false) {
    const { offset, len, page } = viewport();
    const measured = Boolean(scroller?.clientHeight);
    setPageRows(page);
    if (!force && requested?.offset === offset && requested.len === len
      && requested.page === page && requested.measured === measured) return;
    requested = { offset, len, page, measured };
    const ticket = ++sequence;
    try {
      const result = await (props.query ?? queryCore)({ FolderTree: { view: props.view, offset, len } });
      if (disposed || ticket !== sequence) return;
      if (!("FolderTree" in result)) throw new Error("Expected a folder tree window");
      const next = result.FolderTree;
      const previous = untrack(window);
      const takeFocus = next.focused && focusAllowed() && !menuOpen()
        && (!previous?.focused || currentFocus() || revealFocus);
      revealPending ||= !previous || next.cursor_index !== previous.cursor_index || (next.focused && !previous.focused);
      setError(undefined);
      setWindowOffset(offset);
      setWindow(next);
      if (!previous) props.onPresence?.(true);
      const cursor = next.cursor_index;
      if (previous && measured && scroller && revealPending) {
        revealPending = false;
        if (cursor != null) {
          const height = rowHeight();
          const top = scroller.scrollTop;
          if (cursor * height < top || (cursor + 1) * height > top + scroller.clientHeight) {
            const first = cursor * height < top ? cursor : cursor - page + 1;
            scroller.scrollTop = first * height;
            if (first !== offset) {
              revealFocus = takeFocus;
              void refresh();
              return;
            }
          }
        }
      }
      revealFocus = false;
      if (takeFocus) focusCursor();
    } catch (failure) {
      if (disposed || ticket !== sequence) return;
      const absent = failure instanceof CoreError && failure.api.kind === "FolderTargetStale";
      if (absent) {
        const restoreFocus = ownsFocus();
        setMenu(undefined);
        setWindow(undefined);
        props.onPresence?.(false);
        if (restoreFocus) props.onTemporaryClosedWithFocus?.();
      }
      setError(absent ? undefined : String(failure));
    }
  }

  createEffect(() => {
    const unsubscribe = props.subscribe(props.view, () => void refresh(true));
    onCleanup(() => {
      sequence++;
      unsubscribe();
    });
    untrack(() => void refresh(true));
  });
  onCleanup(() => {
    disposed = true;
    if (ownsFocus()) props.onTemporaryClosedWithFocus?.();
  });

  createEffect(() => {
    if (!present() || !scroller) return;
    const element = scroller;
    const measure = () => {
      const height = measureRow?.getBoundingClientRect().height;
      if (height) setRowHeight(height);
      void refresh();
    };
    if (typeof ResizeObserver !== "undefined") {
      const observer = new ResizeObserver(measure);
      observer.observe(element);
      if (measureRow) observer.observe(measureRow);
      onCleanup(() => observer.disconnect());
    }
    untrack(measure);
  });

  async function run(id: string, node?: string, target?: TreeOpenTarget) {
    try {
      if (node == null) await props.gateway.execute(id);
      else await props.gateway.execute(id, { view: treeViewAddress(props.view), node, ...(target ? { target } : {}) });
      props.onAction?.(id);
    } catch (failure) {
      props.onError?.(String(failure));
    }
  }

  function handleFocus() {
    if (props.canFocus && !window()?.focused) void run("tree.focus");
  }

  function exitToPane(event: FocusEvent) {
    const target = event.relatedTarget;
    if (window()?.focused && target instanceof HTMLElement
      && target.closest(".pane") && !target.closest(".folder-tree")) {
      if (inPane() && (!props.canFocus || target.closest(".pane") === scroller?.closest(".pane"))) return;
      void run("tree.unfocus");
    }
  }

  return (
    <Show when={window()} fallback={<Show when={error()}><p role="alert" class="folder-tree__message">{error()}</p></Show>}>
      {(data) => (
        <section ref={section} class="folder-tree" classList={{ "folder-tree--temporary": props.temporary, "folder-tree--in-pane": inPane() }}>
          <div class="folder-tree__heading">
            <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true"><path d={phosphorPaths.dirOpen} /></svg>
            <strong>{title()}</strong>
            <Show when={inPane()}>
              <span><kbd>Enter</kbd> Open in {props.side === "left" ? "right" : "left"} pane</span>
            </Show>
            <Show when={props.temporary}>
              <button type="button" class="folder-tree__control" aria-label="Close temporary folder tree" onClick={() => void run("tree.unfocus")}>
                <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true"><path d={phosphorPaths.close} /></svg>
              </button>
            </Show>
          </div>
          <Show when={!inPane()}><div class="folder-tree__meta">Follows {data().followed_pane} pane</div></Show>
          <div
            ref={scroller}
            id={props.treeId}
            class="folder-tree__scroll"
            role="tree"
            aria-label={inPane() ? `${props.side} pane folder tree` : title()}
            aria-busy={data().pending_loads > 0}
            tabindex={!focusAllowed() || data().rows.some(row => row.has_cursor) ? -1 : 0}
            data-tree-focused={data().focused && focusAllowed() ? "" : undefined}
            data-tree-page-rows={pageRows()}
            onFocusIn={handleFocus}
            onFocusOut={exitToPane}
            onScroll={() => { setMenu(undefined); void refresh(); }}
          >
            <span class="folder-tree__measure" ref={measureRow} aria-hidden="true" />
            <Show when={data().status === "folder"} fallback={
              <p class="folder-tree__message" role="status">
                {treeStatus(data().status)}
              </p>
            }>
              <div role="presentation" class="folder-tree__extent" style={{ height: `${data().total * rowHeight()}px` }}>
                <Index each={data().rows}>{(row, index) => {
                  const nameId = createUniqueId();
                  const statusId = createUniqueId();
                  const details = () => nodeDetails(row());
                  const badge = () => nodeState(row()) ||
                    (row().kind === "archive" ? "Archive" : row().kind === "link" ? "Link" : row().is_hidden ? "Hidden" : "");
                  const cancel = () => row().state.kind === "loading";
                  const open = () => void run("tree.open", row().node_id, "default");
                  return (
                    <div
                      class="folder-tree__row"
                      role="treeitem"
                      aria-level={row().depth + 1}
                      aria-labelledby={nameId}
                      aria-describedby={badge() || details() ? statusId : undefined}
                      aria-expanded={canExpand(row()) ? row().is_expanded : undefined}
                      aria-current={row().is_followed ? "location" : undefined}
                      aria-selected={row().has_cursor}
                      tabindex={row().has_cursor && focusAllowed() ? 0 : -1}
                      data-state={treeRowState(row().state)}
                      data-kind={row().kind}
                      data-hidden={row().is_hidden ? "" : undefined}
                      style={{ top: `${(windowOffset() + index) * rowHeight()}px`, "--tree-depth": row().depth }}
                      onMouseDown={event => {
                        if (event.button !== 0 || (!props.canFocus && !data().focused)) return;
                        event.preventDefault();
                        focusCursor();
                      }}
                      onContextMenu={event => {
                        event.preventDefault();
                        setMenu({ row: row(), origin: event.currentTarget, x: event.clientX, y: event.clientY });
                      }}
                    >
                      <Show when={canExpand(row())} fallback={<span class="folder-tree__expander" />}>
                        <button
                          type="button"
                          class="folder-tree__control folder-tree__expander"
                          tabindex={-1}
                          aria-label={cancel() ? "Collapse to cancel" : row().is_expanded ? "Collapse" : "Expand"}
                          title={cancel() ? "Collapse to cancel" : undefined}
                          onMouseDown={event => event.preventDefault()}
                          onClick={() => void run(row().is_expanded ? "tree.collapse" : "tree.expand", row().node_id)}
                        >
                          <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true"><path d={phosphorPaths.caretRight} /></svg>
                        </button>
                      </Show>
                      <svg class="folder-tree__icon" viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
                        <path d={row().kind === "archive" ? phosphorPaths.file : row().kind === "link" ? phosphorPaths.symlink : phosphorPaths.dir} />
                      </svg>
                      <button
                        type="button" tabindex={-1} class="folder-tree__control folder-tree__name" id={nameId}
                        title={displayPath(row().path)} disabled={row().state.kind === "unavailable"}
                        onMouseDown={event => event.preventDefault()} onClick={open}
                      >{row().name}</button>
                      <Show when={badge()} fallback={
                        <Show when={details()}>
                          <span id={statusId} class="folder-tree__description">{details()}</span>
                        </Show>
                      }>
                        <span id={statusId} class="folder-tree__status" title={details() || badge()}>
                          <span class="folder-tree__state-icon" aria-hidden="true" />
                          {badge()}
                          <Show when={details()}><span class="folder-tree__description">{details()}</span></Show>
                        </span>
                      </Show>
                      <Show when={row().state.kind === "truncated"}>
                        <button type="button" tabindex={-1} class="folder-tree__control folder-tree__open"
                          aria-label="Open in pane to see all subfolders" onMouseDown={event => event.preventDefault()} onClick={open}
                        >Open in pane</button>
                      </Show>
                    </div>
                  );
                }}</Index>
              </div>
            </Show>
          </div>
          <Show when={cursorDetail()}>{detail => <div class="folder-tree__detail">{detail()}</div>}</Show>
          <Show when={error()}><p class="folder-tree__message" role="alert">{error()}</p></Show>
          <Show when={!inPane()}>
            <div class="folder-tree__hint">
              <Show when={props.temporary} fallback={<><kbd>Alt+F10</kbd> Focus tree</>}>
                <kbd>Enter</kbd> Open · <kbd>Esc</kbd> Close
              </Show>
            </div>
          </Show>
          <Show when={menu()} keyed>{intent => (
            <ContextMenu anchor={intent} origin={intent.origin} entries={menuCommands(intent.row, inPane() ? props.side : undefined)}
              onActivate={(id, item) => {
                if (data().focused && intent.origin.isConnected) intent.origin.focus({ preventScroll: true });
                void run(id, intent.row.node_id, item.args?.target as TreeOpenTarget | undefined);
              }}
              onDismiss={() => setMenu(undefined)}
            />
          )}</Show>
        </section>
      )}
    </Show>
  );
}

function treeRowState(state: FolderTreeRow["state"]): string {
  return state.kind === "loading" ? state.phase : state.kind;
}

function treeStatus(status: FolderTreeResult["status"]): string {
  if (status === "no_folder_tree") return "No folder tree here. Network shows connections. Open a shared folder to see its tree.";
  if (status === "folder") return "";
  const { title, detail } = unavailablePresentation(status.unavailable.cause, null);
  return `${title}. ${detail}`;
}
