import type { SelectionSummary } from "../generated/api";
import { formatBytes } from "./format";

export type PaneSelectionSummaryInput = Pick<
  SelectionSummary,
  "selected_count" | "hidden_selected_count" | "known_bytes" | "unknown_size_count"
>;

/** Footer count/selection line from the bounded core summary plus the tab total. */
export function paneSelectionSummary(input: {
  listingTotal: number;
  summary?: PaneSelectionSummaryInput | null;
}): string {
  const selected = input.summary?.selected_count ?? 0;
  if (selected === 0) {
    return `${input.listingTotal} ${input.listingTotal === 1 ? "item" : "items"}`;
  }
  const parts = [`${selected} ${selected === 1 ? "item" : "items"} selected`];
  const hidden = input.summary?.hidden_selected_count ?? 0;
  if (hidden > 0) {
    parts.push(`${hidden} hidden`);
  }
  const knownBytes = input.summary?.known_bytes ?? 0;
  if (knownBytes > 0) {
    parts.push(formatBytes(knownBytes));
  }
  const unknown = input.summary?.unknown_size_count ?? 0;
  if (unknown > 0) {
    parts.push(`${unknown} unknown size${unknown === 1 ? "" : "s"}`);
  }
  return parts.join(" · ");
}
