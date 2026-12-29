// The dialog is at most 50rem high. Leave a buffer on each side so ordinary
// wheel movement can reuse the same bounded answer.
export const SYNC_WINDOW = 96;
export const SYNC_ROW_HEIGHT = 64;
const BUFFER = 16;
// Stay under WebView scroll-height limits even for millions of rows.
const MAX_TRACK = 12_000_000;

export function syncScroll(total: number, height: number, top: number, offset: number, loaded: number) {
  const full = total * SYNC_ROW_HEIGHT;
  const track = Math.min(full, MAX_TRACK);
  const max = Math.max(0, track - height);
  const physical = Math.max(0, Math.min(top, max));
  const scale = max > 0 ? (full - height) / max : 1;
  const logical = physical * scale;
  const first = Math.floor(logical / SYNC_ROW_HEIGHT);
  const end = Math.min(total, Math.ceil((logical + height) / SYNC_ROW_HEIGHT));
  const lastOffset = Math.max(0, total - SYNC_WINDOW);
  const start = first < offset + BUFFER || end > offset + SYNC_WINDOW - BUFFER
    ? Math.max(0, Math.min(first - Math.floor(SYNC_WINDOW / 2), lastOffset))
    : offset;

  // Compress only the empty space. Actual file rows always keep their height.
  const space = Math.max(0, track - loaded * SYNC_ROW_HEIGHT);
  const before = Math.max(0, Math.min(space, Math.round(offset * SYNC_ROW_HEIGHT - (logical - physical))));
  return { start, before, after: space - before, first, end, max, scale };
}
