import { displayPath } from "../nativePath";
import { For, Show, type JSX } from "solid-js";

import type { PaneSide } from "../generated/api";
import { PHOSPHOR_VIEWBOX, phosphorPaths } from "../icons/phosphor";
import { FED_PANE_NOTE } from "./fedPaneRestrictions";

export interface FindResultsStripProps {
  side: PaneSide;
  /** Where the search looked (core's display string for the submitted root). */
  location: string;
  sources?: readonly string[];
  /** A Close results for this pane is waiting on core. */
  closing: boolean;
  /** Close results: return this exact tab to its own folder listing. */
  onClose: () => void;
  /** Edit search: show the Find dialog again on its Search page. */
  onEditSearch: () => void;
  /** The "Find results · <query> · N matches" summary FilePanel renders from core's chrome. */
  children: JSX.Element;
}

/**
 * The fed pane's heading in place of the breadcrumbs (UX-10): what the rows
 * are, since the folder underneath is not it.
 */
export function findResultsHeading(info: { pattern: string; root: string }): string {
  return `Find results: ${info.pattern} in ${displayPath(info.root)}`;
}

/** "5 matches", "1 match". */
export function matchCount(total: number): string {
  return `${total} ${total === 1 ? "match" : "matches"}`;
}

/**
 * The fed pane's own search strip (workspace-find-redesign task 4.3; FIND.md
 * "The results-pane exit"): the query summary with **Edit search** and
 * **Close results** at the trailing edge, and the searched location on its
 * own line under it. The pane's breadcrumb row shows
 * {@link findResultsHeading} instead of the folder underneath (UX-10).
 *
 * Close results is a labelled button, separate from the tab's ✕. Its name is
 * its visible words, "Close results" (label in name). A narrow split drops
 * the words and leaves the X (CSS container rule, compact-control minimum
 * size); with no content left, the X is named by its title, "Close find
 * results", which is also its tooltip. The same command is in Commands as
 * "Close Find Results".
 *
 * Tab and Shift+Tab here are plain focus moves (5.3 finding 12): the shell
 * feeds every keydown reaching `window` to core, where Tab is `panel.switch`
 * — right from the file list (TC), wrong from a button in this strip, which
 * could then only be left backwards. They stop at the strip, so the browser
 * moves focus on in document order: strip, breadcrumbs, rows.
 */
export function FindResultsStrip(props: FindResultsStripProps) {
  return (
    <section
      class="panel__find-strip"
      data-testid={`pane-${props.side}-find-strip`}
      aria-label={`${props.side === "left" ? "Left" : "Right"} pane find results`}
      onKeyDown={(event) => {
        if (event.key === "Tab" && !event.ctrlKey && !event.altKey && !event.metaKey) event.stopPropagation();
      }}
    >
      <div class="panel__find-strip-line">
        {props.children}
        <span class="panel__find-strip-actions">
          <button
            type="button"
            class="panel__find-edit"
            data-testid={`pane-${props.side}-find-edit`}
            title="Edit search"
            onClick={() => props.onEditSearch()}
          >
            <svg class="panel__find-strip-icon" viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
              <path d={phosphorPaths.magnifyingGlass} />
            </svg>
            <span class="panel__find-edit-label">Edit search</span>
          </button>
          <button
            type="button"
            class="panel__find-close"
            data-testid={`pane-${props.side}-find-close`}
            title="Close find results"
            disabled={props.closing}
            aria-busy={props.closing ? "true" : undefined}
            onClick={() => props.onClose()}
          >
            <svg class="panel__find-strip-icon" viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
              <path d={phosphorPaths.close} />
            </svg>
            <span class="panel__find-close-label">Close results</span>
          </button>
        </span>
      </div>
      <p class="panel__find-location" data-testid={`pane-${props.side}-find-location`} title={displayPath(props.location)}>
        Searched in {displayPath(props.location)}
      </p>
      <Show when={(props.sources?.length ?? 0) > 0}>
        <div class="panel__find-sources" tabIndex={0} role="region" aria-label="Search sources">
          <For each={props.sources}>{source =>
            <p class="panel__find-source" data-testid={`pane-${props.side}-find-source`}>{source}</p>
          }</For>
        </div>
      </Show>
      <p class="panel__find-restrictions" data-testid={`pane-${props.side}-find-restrictions`}>
        {FED_PANE_NOTE}
      </p>
    </section>
  );
}
