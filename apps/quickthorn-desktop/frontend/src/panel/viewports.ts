/**
 * How many rows each pane's scroller currently shows — the page size
 * paging commands need, which only the renderer knows (core's `PageArgs`
 * and `SelectRangePageArgs`: a bare chord dispatch defaults `rows` to 1,
 * i.e. "PgUp moves one row").
 *
 * A tiny registry rather than a signal: the value is read at most once per
 * keypress, by the chord resolver, which lives outside any component. The
 * `FilePanel` owning each pane registers its own measurer and unregisters
 * on cleanup, so a remounted panel never leaves a stale reader behind.
 */
import type { PaneSide } from "../generated/api";

const measurers = new Map<PaneSide, () => number>();

/** Register `measure` as `side`'s page-size source; returns the unregister. */
export function registerPageRows(side: PaneSide, measure: () => number): () => void {
  measurers.set(side, measure);
  return () => {
    measurers.delete(side);
  };
}

/** `side`'s current page size in rows, or `undefined` before its panel mounts. */
export function pageRows(side: PaneSide): number | undefined {
  return measurers.get(side)?.();
}

const verticalSteps = new Map<PaneSide, () => number>();

/**
 * Register how many entries `Up`/`Down` move in `side`: one in Details, the
 * grid width in Thumbnails (core steps by the same `view.grid_columns`).
 */
export function registerVerticalStep(side: PaneSide, step: () => number): () => void {
  verticalSteps.set(side, step);
  return () => {
    if (verticalSteps.get(side) === step) verticalSteps.delete(side);
  };
}

/** Entries one `Up`/`Down` moves in `side`; 1 before its panel mounts. */
export function verticalStep(side: PaneSide): number {
  return verticalSteps.get(side)?.() ?? 1;
}

/**
 * Is `id` a command whose page size is the renderer's to supply?
 *
 * The set lives here, not in `keys/`: the key layer is guarded (by
 * `keys/chord.test.ts`) against naming command namespaces, because a
 * frontend that names commands is deciding what a key means. This is the
 * opposite direction of knowledge — core resolved the command; the panel
 * only recognizes the ids whose `rows` it must measure for.
 */
export function isPageCommand(id: string, args?: Record<string, unknown>): boolean {
  return (
    id === "cursor.page_up" ||
    id === "cursor.page_down" ||
    id === "select.range_page_up" ||
    id === "select.range_page_down" ||
    isTreePageCommand(id, args)
  );
}

function isTreePageCommand(id: string, args?: Record<string, unknown>): boolean {
  return id === "tree.cursor" && (args?.move === "page_up" || args?.move === "page_down");
}

export function treePageRows(id: string, args?: Record<string, unknown>): number | undefined {
  if (!isTreePageCommand(id, args) || typeof document === "undefined") return undefined;
  const tree = document.querySelector<HTMLElement>("[data-tree-focused][data-tree-page-rows]");
  return tree ? Number(tree.dataset.treePageRows) : undefined;
}

/** The pane addressed by an outcome, falling back for commands without pane args. */
export function executedPaneSide(pane: PaneSide | undefined, activeSide: PaneSide): PaneSide {
  return pane ?? activeSide;
}

interface WorkspaceRefreshTargets {
  active_side: PaneSide;
  left: { active_tab: number };
  right: { active_tab: number };
}

/** Active tab in the pane addressed by a completed command. */
export function executedPaneTab(
  workspace: WorkspaceRefreshTargets,
  pane: PaneSide | undefined,
): number {
  const side = executedPaneSide(pane, workspace.active_side);
  return side === "left" ? workspace.left.active_tab : workspace.right.active_tab;
}
