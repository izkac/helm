import { For, Show, type JSX } from "solid-js";
import type { FolderOutlineSection, FolderSearchPairRow, FolderSearchRow, FolderSearchSource, PaneSide } from "../generated/api";
import { PHOSPHOR_VIEWBOX, phosphorPaths } from "../icons/phosphor";
import { displayPath } from "../nativePath";
import { DynamicTemplate } from "./DynamicTemplate";
import { recordedFailureLabel, recordedHealthLabel } from "./favoriteObservations";
import { connectionLabel, folderRowAction, folderRowSources, folderDisplayPath, isSuggestion } from "./folderPicker";
import { groupOpenLabel, pairDestinations, pairRowLabel, presetSummary } from "./places";

export function Glyph(props: { path: string }) {
  return <svg class="favorites-picker__icon" viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true"><path d={props.path} /></svg>;
}
/** Shortened from the front, so the parents that tell two `src` folders apart stay visible. */
function LinePath(props: { children: JSX.Element }) {
  return <span class="favorites-picker__line-path"><bdi dir="ltr">{props.children}</bdi></span>;
}
const favorites = (count: number) => `${count} ${count === 1 ? "favorite" : "favorites"}`;

/** One word on where an unsaved result comes from. */
function originLabel(row: FolderSearchRow): string {
  return connectionLabel(row) ?? (row.project ? "Project" : isSuggestion(row) ? "Suggested" : row.recent ? "Recent" : row.existing_tabs.length ? "Open tab" : "");
}

interface LineProps { id: string; selected: boolean; indent: boolean; label: string; title: string; onOpen: () => void; onMenu: () => void }
function Line(props: LineProps & { children: JSX.Element; suggested?: boolean }) {
  return <li id={props.id} role="option" tabIndex={-1} aria-selected={props.selected} class="favorites-picker__line" title={props.title} aria-label={props.label}
    classList={{ "favorites-picker__line--selected": props.selected, "favorites-picker__line--in": props.indent }}
    data-suggested={props.suggested ? "true" : undefined}
    onPointerDown={event => event.preventDefault()} onClick={() => props.onOpen()}
    onContextMenu={event => { event.preventDefault(); props.onMenu(); }}>{props.children}</li>;
}
/** The few things worth reading at the end of a line. */
function Cues(props: { warning: string | null; notes: (string | null | undefined)[] }) {
  return <span class="favorites-picker__cues">
    <Show when={props.warning}>{text => <span class="favorites-picker__warning"><Glyph path={phosphorPaths.warning} />{text()}</span>}</Show>
    <For each={props.notes.filter(Boolean)}>{note => <span>{note}</span>}</For>
  </span>;
}

export function FolderLine(props: Omit<LineProps, "label" | "title"> & {
  row: FolderSearchRow; source: FolderSearchSource; typed: boolean; pane?: PaneSide; keyModifier?: string;
}) {
  const row = () => props.row;
  return <Line {...props} title={displayPath(row().path)} suggested={isSuggestion(row())}
    label={[row().name, row().project?.relative_target, displayPath(row().path), row().group, folderRowSources(row()), connectionLabel(row()),
      row().alias ? "Alias " + row().alias : null, row().quick_key ? `Quick key ${props.keyModifier}+${row().quick_key}` : null,
      folderRowAction(row(), props.pane), presetSummary(row().view), recordedHealthLabel(row().health)].filter(Boolean).join(", ")}>
    <span class="favorites-picker__line-name">{row().name}</span>
    <LinePath><Show when={row().dynamic} fallback={props.source === "project" && row().project ? row().project!.relative_target : folderDisplayPath(row().path)}>{dynamic => <DynamicTemplate template={dynamic().template} />}</Show></LinePath>
    <Cues warning={recordedFailureLabel(row().health) ?? (row().availability.kind === "repair" ? "Needs repair" : null)} notes={[
      props.source === "open_tabs" && row().switch_tab ? (row().switch_tab!.pane === "left" ? "Left pane" : "Right pane") : null,
      props.source === "project" ? row().group : row().favorite_id ? (props.typed ? row().group : null) : props.source === "favorites" ? originLabel(row()) : connectionLabel(row()),
      row().alias ? "@" + row().alias : null, row().quick_key ? `${props.keyModifier}+${row().quick_key}` : null]} />
  </Line>;
}

export function PairLine(props: Omit<LineProps, "label" | "title"> & { pair: FolderSearchPairRow; typed: boolean; keyModifier?: string }) {
  const pair = () => props.pair;
  return <Line {...props} title={pairDestinations(pair(), false)} label={[pairRowLabel(pair()), pair().group, recordedHealthLabel(pair().health)].filter(Boolean).join(", ")}>
    <span class="favorites-picker__line-name">{pair().name}</span>
    <span class="favorites-picker__line-pair"><For each={[pair().left, pair().right]}>{(side, index) => <>
      <Show when={index() === 1}><span aria-hidden="true">↔</span></Show>
      <LinePath><Show when={side.dynamic} fallback={folderDisplayPath(side.path)}>{dynamic => <DynamicTemplate template={dynamic().template} />}</Show></LinePath></>}</For></span>
    <Cues warning={recordedFailureLabel(pair().health) ?? ([pair().left, pair().right].some(side => side.availability.kind === "repair") ? "Needs repair" : null)}
      notes={[props.typed ? pair().group : null, pair().alias ? "@" + pair().alias : null, pair().quick_key ? `${props.keyModifier}+${pair().quick_key}` : null]} />
  </Line>;
}

/** A group's heading. Only a folded one takes the highlight: an open one says nothing its entries do not. */
export function GroupLine(props: {
  id: string; section: FolderOutlineSection; selected: boolean; pane: PaneSide; disabled: boolean;
  onToggle: () => void; onOpenTabs: () => void;
}) {
  const section = () => props.section, name = () => section().name ?? "";
  return <li id={props.id} role={section().folded ? "option" : "presentation"} aria-selected={section().folded ? props.selected : undefined}
    aria-label={section().folded ? `${name()}, group, ${favorites(section().count)}, folded` : undefined}
    class="favorites-picker__line favorites-picker__line--heading" classList={{ "favorites-picker__line--selected": props.selected }} data-group={section().id ?? undefined}
    onPointerDown={event => event.preventDefault()} onClick={() => { if (!props.disabled) props.onToggle(); }}>
    <button type="button" tabIndex={-1} class="favorites-picker__fold" aria-expanded={!section().folded} aria-label={(section().folded ? "Unfold " : "Fold ") + name()} disabled={props.disabled}>
      <Glyph path={section().folded ? phosphorPaths.caretRight : phosphorPaths.caretDown} /></button>
    <span class="favorites-picker__line-name">{name()}</span><span class="favorites-picker__count">{section().count}</span>
    <button type="button" tabIndex={-1} class="favorites-picker__link favorites-picker__tabs" aria-label={groupOpenLabel({ name: name(), eligible: section().eligible }, props.pane)}
      disabled={props.disabled || section().eligible === 0} title={section().eligible === 0 ? "This group has no single-folder favorites to open." : undefined}
      onClick={event => { event.stopPropagation(); props.onOpenTabs(); }}>Open as tabs ({section().eligible})</button>
  </li>;
}
