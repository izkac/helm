import type { FolderSection } from "../generated/api";

// Listing indices address real entries (and the parent). Visual slots also
// include the headings, even for adjacent or entirely folded sections.
export function sectionLayout(groups: readonly FolderSection[], parent: boolean) {
  let index = parent ? 1 : 0;
  const headings = groups.map((group, i) => {
    const length = group.collapsed ? 0 : group.count;
    const heading = { ...group, first: index, slot: index + i, length };
    index += length;
    return heading;
  });
  function through(value: number, key: "first" | "slot") {
    let lo = 0, hi = headings.length;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (headings[mid]![key] <= value) lo = mid + 1;
      else hi = mid;
    }
    return lo;
  }
  return {
    headings, slots: index + headings.length,
    label: (entry: number) => headings[through(entry, "first") - 1]?.label,
    slotOf: (entry: number) => entry + through(entry, "first"),
    entryAt: (slot: number) => slot - through(slot - 1, "slot"),
  };
}
export type SectionLayout = ReturnType<typeof sectionLayout>;
