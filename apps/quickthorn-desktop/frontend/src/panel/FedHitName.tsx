import { displayPath } from "../nativePath";
import { Show } from "solid-js";

import { nameEllipsisParts, relativeHitLocation, splitHitPath, type NameSegment } from "../overlays/find";

const text = (parts: NameSegment[]) => parts.map((part) => part.text).join("");

/** Graphemes of the name's start a narrow cell always keeps visible. */
const HEAD_MIN_GRAPHEMES = 3;

/** The head's floor in `ch`: its first graphemes, or all of a shorter head. */
function headMinWidth(head: string): string {
  const graphemes = [...new Intl.Segmenter(undefined, { granularity: "grapheme" }).segment(head)].length;
  return `${Math.min(HEAD_MIN_GRAPHEMES, graphemes)}ch`;
}

/**
 * A fed pane row's name (workspace-find-redesign 4.3; FIND.md "The
 * results-pane exit"): the hit's FILE name only. Where it is lives in its
 * own Location column ({@link FedHitLocation}, UX-10) rather than glued to
 * the name. A long name truncates in the middle and keeps its extension. In
 * a cell too narrow for even that (a 25% split, 200% text) the start of the
 * name stays — up to {@link HEAD_MIN_GRAPHEMES} graphemes — and the
 * extension is clipped instead (the Ext column still names it), so rows
 * never all read ".txt". The core row's full path (`path`) stays the tooltip
 * and is what file actions use — presentation only.
 */
export function FedHitName(props: { path: string }) {
  const parts = () => nameEllipsisParts(splitHitPath(props.path).name, null);
  return (
    <span class="row__hit" title={displayPath(props.path)}>
      <span class="row__hit-name">
        <span class="row__hit-name-head" style={{ "min-width": headMinWidth(text(parts().head)) }}>
          {text(parts().head)}
        </span>
        <Show when={parts().tail.length > 0}>
          <span class="row__hit-name-tail">{text(parts().tail)}</span>
        </Show>
      </span>
    </span>
  );
}

/**
 * A fed pane row's Location cell (UX-10): the hit's folder relative to the
 * submitted search root it was found under, the Find dialog's own helper,
 * so both read the same. A search over several folders names each hit
 * relative to the root it was found under (the longest containing root when
 * they nest); a hit outside every root keeps its absolute folder.
 */
export function FedHitLocation(props: { path: string; roots: readonly string[] }) {
  const location = () => displayPath(relativeHitLocation(props.path, props.roots));
  return (
    <span class="row__location" title={location()}>
      {location()}
    </span>
  );
}
