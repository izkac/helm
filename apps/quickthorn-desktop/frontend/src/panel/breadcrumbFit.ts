/**
 * Breadcrumb overflow (UX-09): when a long path does not fit, the leading
 * ancestors after the root collapse into one "…" button so the current
 * folder always stays visible — no horizontal scrollbar. The root crumb (the
 * Locations entry) and the current folder are never collapsed.
 */

/** Crumbs that may collapse: every one between the root and the last. */
export function maxHiddenCrumbs(count: number): number {
  return Math.max(0, count - 2);
}

/**
 * The fewest leading ancestors to hide so the bar fits. `fits(hidden)`
 * applies that many and measures; when nothing fits, everything collapsible
 * collapses and the current folder clips.
 */
export function fitHiddenCrumbs(count: number, fits: (hidden: number) => boolean): number {
  const max = maxHiddenCrumbs(count);
  for (let hidden = 0; hidden < max; hidden += 1) {
    if (fits(hidden)) return hidden;
  }
  return max;
}

/** Crumbs `1..=hidden` sit behind the "…" button. */
export function isCrumbHidden(index: number, hidden: number): boolean {
  return index >= 1 && index <= hidden;
}

/** Next menu item index for a roving-focus key, or null when the key is not one. */
export function crumbMenuStep(key: string, current: number, count: number): number | null {
  if (count <= 0) return null;
  switch (key) {
    case "ArrowDown": return (current + 1) % count;
    case "ArrowUp": return (current - 1 + count) % count;
    case "Home": return 0;
    case "End": return count - 1;
    default: return null;
  }
}
