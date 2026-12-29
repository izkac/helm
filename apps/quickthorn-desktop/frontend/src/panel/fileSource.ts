import type { FileSource, GitWindow, PaneSide, WindowResult } from "../generated/api";
import type { WindowRequest } from "./window";

export interface VisibleFileWindow extends WindowRequest {
  tab: number;
  path: string;
  generation: number;
  git: GitWindow | null | undefined;
  heldOffset: number;
}

const readers = new Map<PaneSide, () => FileSource | null>();
const initialReads = new Map<PaneSide, () => boolean>();
const visibleReaders = new Map<PaneSide, () => VisibleFileWindow | null>();

export function registerVisibleFileWindow(side: PaneSide, read: () => VisibleFileWindow | null): () => void {
  visibleReaders.set(side, read);
  return () => { if (visibleReaders.get(side) === read) visibleReaders.delete(side); };
}

export function visibleFileWindow(side: PaneSide): VisibleFileWindow | null {
  return visibleReaders.get(side)?.() ?? null;
}
/** Scalar identity only; names/paths always come from core's coherent export. */
export function registerFileSource(side: PaneSide, read: () => FileSource | null, initialReading: () => boolean = () => false): () => void {
  readers.set(side, read);
  initialReads.set(side, initialReading);
  return () => { if (readers.get(side) === read) { readers.delete(side); initialReads.delete(side); } };
}
export function renderedFileSource(side: PaneSide): FileSource | null {
  if (paneInitialReading(side)) return null;
  return readers.get(side)?.() ?? null;
}
export function paneInitialReading(side: PaneSide): boolean {
  return initialReads.get(side)?.() ?? false;
}
/**
 * The source a pane reports for the listing it renders now: a fed pane's
 * find window (its hits' full paths), or — once Close results published the
 * folder again — that folder's own listing. Core refuses a source that no
 * longer matches what the tab shows.
 */
export function fileSourceOf(pane: PaneSide, tab: number, window: WindowResult | null): FileSource | null {
  return window == null ? null : { pane, tab, source_id: window.source_id ?? 0, generation: window.generation, fallback_index: null };
}
