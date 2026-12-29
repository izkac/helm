/**
 * The drawer row track's own visible label — OPERATIONS.md "Expanded queue":
 * "known progress fills it; fresh queued work shows an empty track labelled
 * 'Not started'; an unknown total is a clearly labelled indeterminate
 * track." Reads `bandText.ts`'s already-tested `RowTrack` shape so the
 * drawer and the band agree on what "known"/"not-started"/"indeterminate"
 * mean; this module only adds the text a track's own kind maps to.
 */
import type { RowTrack } from "./bandText";

export function trackLabelText(track: RowTrack): string {
  switch (track.kind) {
    case "known":
      return `${track.percent}%`;
    case "not-started":
      return "Not started";
    case "indeterminate":
      return "Indeterminate";
  }
}
