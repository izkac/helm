import type { FolderOutline, FolderOutlineItem, FolderSearchArgs, FolderSearchRow, FolderSearchWindow } from "../generated/api";
import { CoreError } from "../coreError";

export interface OutlineData { ungrouped: string[]; groups: { id: string; name: string; entries: string[] }[] }
export interface FakeOutline {
  data: OutlineData;
  revision: number;
  /** Overrides the position core names, once. */
  initial?: number;
  search(args: FolderSearchArgs): FolderSearchWindow;
  fold(args: { folded: boolean; group_ids?: string[]; all?: boolean }): void;
}
export const outlineRow = (id: string, extra: Partial<FolderSearchRow> = {}): FolderSearchRow => ({
  id, favorite_id: id, name: id, path: "/fixture/" + id, target: { kind: "local", segments: [{ kind: "text", value: id }] },
  existing_tabs: [], recent: false, availability: { kind: "ready" }, ...extra,
} as unknown as FolderSearchRow);

/** Core's Favorites outline over made-up names, for tests: same positions, folding and revision rule. */
export function fakeOutline(data: OutlineData): FakeOutline {
  const folded = new Set<string>();
  return {
    data, revision: 1,
    fold({ folded: fold, group_ids, all }) {
      for (const id of all ? this.data.groups.map(group => group.id) : group_ids ?? []) if (fold) folded.add(id); else folded.delete(id);
      this.revision += 1;
    },
    search(args) {
      const revision = "folders:" + this.revision;
      if (args.expected_revision && args.expected_revision !== revision)
        throw new CoreError({ kind: "FavoriteConflict", reason: "Favorites changed", target: null, action: null } as unknown as ConstructorParameters<typeof CoreError>[0]);
      const text = args.text ?? "", matches = (id: string) => id.includes(text);
      const sections: FolderOutline["sections"] = [], all: (string | number)[] = [];
      const add = (kind: "ungrouped" | "group" | "matches", entries: string[], group?: { id: string; name: string }) => {
        if (!entries.length) return;
        const shut = !!group && folded.has(group.id);
        sections.push({ kind, id: group?.id, name: group?.name, offset: all.length, count: entries.length, eligible: group ? entries.length : 0, folded: shut } as FolderOutline["sections"][number]);
        if (group) all.push(sections.length - 1);
        if (!shut) all.push(...entries);
      };
      if (text) add("matches", [...this.data.ungrouped, ...this.data.groups.flatMap(group => group.entries)].filter(matches));
      else { add("ungrouped", this.data.ungrouped); for (const group of this.data.groups) add("group", group.entries, group); }
      const offset = args.offset ?? 0, rows: FolderSearchRow[] = [];
      const items = all.slice(offset, offset + (args.len ?? 50)).map((entry): FolderOutlineItem => typeof entry === "number"
        ? { kind: "heading", section: entry } : { kind: "folder", row: rows.push(outlineRow(entry)) - 1 });
      const first = sections[0]?.kind === "group" && !sections[0].folded ? 1 : 0;
      const initial = this.initial ?? (all.length ? first : null); this.initial = undefined;
      return { text, source: args.source ?? "favorites", generation: args.generation ?? 0, offset, rows, pairs: [], pairs_total: 0,
        total: all.length, more: offset + items.length < all.length, revision, store_revision: revision, quick_keys: [], groups: [],
        outline: { total: all.length, initial, sections, items } } as unknown as FolderSearchWindow;
    },
  };
}
