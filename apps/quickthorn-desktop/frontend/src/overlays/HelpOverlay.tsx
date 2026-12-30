/**
 * Keyboard Help — the read-only shortcut reference
 * (workspace-keyboard-help-redesign, K01–K11).
 *
 * Reads the complete live registry on every open and every retry, then shows
 * *action names and keys* first: the stable command id and the registered
 * category live behind a per-row Details disclosure instead of occupying two
 * default columns. Nothing here executes a row's command — the disclosure is
 * a real `<button>` that only toggles its own panel, and the one action that
 * leaves is the customization handoff, which hands its command id to the
 * shell rather than dispatching anything itself.
 *
 * Decision logic is pure and lives next door: `help.ts` owns the fixed
 * groups, the three intersecting filters and every count; `helpLoad.ts` owns
 * the loading/failed/empty lifecycle including the two staleness rules. This
 * file is the DOM glue vitest's node environment cannot exercise.
 */
import { createEffect, createResource, createSignal, For, onCleanup, onMount, Show } from "solid-js";

import { query } from "../api";
import { onFavoritesInvalidated } from "../events";
import type { CommandInfo, QueryResult } from "../generated/api";
import { closeShellDialog } from "./dialog";
import { Glyph } from "./Glyph";
import {
  HELP_CATEGORIES,
  HELP_CATEGORY_LABEL,
  HELP_CLEAR_SEARCH,
  HELP_COMMAND_ID_LABEL,
  HELP_CUSTOMIZE_ALL,
  HELP_CUSTOMIZE_ONE,
  HELP_DETAILS_LABEL,
  HELP_DONE,
  HELP_EMPTY_DETAIL,
  HELP_EMPTY_TITLE,
  HELP_ERROR_DETAIL,
  HELP_ERROR_TECHNICAL,
  HELP_ERROR_TITLE,
  HELP_ESC_HINT,
  HELP_LOADING_COPY,
  HELP_NO_MATCH_DETAIL,
  HELP_NO_MATCH_TITLE,
  HELP_NO_SHORTCUT,
  HELP_RELOAD,
  HELP_RESET_FILTERS,
  HELP_RETRY,
  HELP_SEARCH_LABEL,
  HELP_SEARCH_PLACEHOLDER,
  HELP_SUBTITLE,
  HELP_TITLE,
  HELP_UNASSIGNED_HINT,
  HELP_UNASSIGNED_LABEL,
  helpCategoryTestId,
  helpCommandsQuery,
  helpCountLabel,
  helpFiltersRestrictBeyondQuery,
  initialHelpFilters,
  projectHelp,
  type HelpCategoryId,
  type HelpCommandRow,
  type HelpFilters,
} from "./help";
import { HelpRegistryLoader, type HelpLoadState } from "./helpLoad";
import { pickerViewKeys } from "./pickerHint";
import { loadPickerBindings } from "./pickerBindings";

/** Below this viewport width the sidebar becomes a labelled selector. */
export const HELP_NARROW_BREAKPOINT = 1000;

export interface HelpOverlayProps {
  /** Filters this opening starts from — restored after a Keymap visit. */
  initialFilters?: HelpFilters;
  /** Disclosure to focus on return from Keymap, when it is still visible. */
  focusCommandId?: string | null;
  /** Ordinary dismissal (Esc, X, Done) — the shell restores the origin. */
  onDismissed: () => void;
  /** Customize shortcuts (`null`) or Customize this shortcut (an exact id). */
  onCustomize: (commandId: string | null, filters: HelpFilters) => void;
}

async function loadHelpCommands(): Promise<CommandInfo[]> {
  const result: QueryResult = await query(helpCommandsQuery());
  if (!("Commands" in result)) {
    throw new Error(`expected a Commands result, got ${Object.keys(result)[0]}`);
  }
  return result.Commands;
}

export function HelpOverlay(props: HelpOverlayProps) {
  const [pickerBindings, { refetch: reloadPickerBindings }] = createResource(() => loadPickerBindings().catch(() => null));
  const start = props.initialFilters ?? initialHelpFilters();
  const [search, setSearch] = createSignal(start.query);
  const [category, setCategory] = createSignal<HelpCategoryId>(start.category);
  const [unassignedOnly, setUnassignedOnly] = createSignal(start.unassignedOnly);
  const [expanded, setExpanded] = createSignal<string | null>(null);
  const [load, setLoad] = createSignal<HelpLoadState>({ kind: "loading" });
  const [narrow, setNarrow] = createSignal(
    typeof window !== "undefined" && window.innerWidth < HELP_NARROW_BREAKPOINT,
  );

  let dialogRef: HTMLDialogElement | undefined;
  let searchRef: HTMLInputElement | undefined;
  let doneRef: HTMLButtonElement | undefined;
  let bodyRef: HTMLDivElement | undefined;
  /** What the dialog itself focused, so a later settle can tell whether the
   *  user has since chosen somewhere else and must not be moved. */
  let autoFocused: Element | null = null;
  /** Set by the customization actions so the one dialog close path can tell
   *  a handoff from an ordinary dismissal. */
  let pendingCustomize: { commandId: string | null } | null = null;

  const loader = new HelpRegistryLoader({
    load: loadHelpCommands,
    onChange: (state) => {
      setLoad(state);
      if (state.kind === "ready") settleFocus();
    },
  });

  const filters = (): HelpFilters => ({
    query: search(),
    category: category(),
    unassignedOnly: unassignedOnly(),
  });

  const commands = (): readonly CommandInfo[] => {
    const state = load();
    return state.kind === "ready" ? state.commands : [];
  };

  const ready = () => load().kind === "ready";
  const usable = () => ready() && commands().length > 0;
  const projection = () => projectHelp(commands(), filters());
  const pickerRows = () => {
    const bindings = pickerBindings();
    if (!bindings) return [];
    // Picker-scoped actions are not registry commands: each row is the effective
    // scoped metadata, so a rebound action shows its key and an unbound one "No shortcut".
    const scoped = (id: string, title: string, binding: string | string[] | null | undefined, description: string | null = null): CommandInfo =>
      ({ id, title, bindings: binding ? [binding].flat() : [], category: "Hotlist", description, args_schema: {} });
    const rows: CommandInfo[] = [
      scoped("folders.next_view", "Next view", pickerViewKeys(commands())),
      scoped("folders.fold_group", "Fold group", "Left"),
      scoped("folders.unfold_group", "Unfold group", "Right"),
      scoped("folders.previous_group", "Previous group", "Ctrl+Up"),
      scoped("folders.next_group", "Next group", "Ctrl+Down"),
      scoped("folders.copy_here", "Copy selection here", bindings.copy_here),
      scoped("folders.move_here", "Move selection here", bindings.move_here),
      scoped("folders.pair_current_tabs", "Open pair in current tabs", bindings.pair_current_tabs),
      scoped("folders.pair_swapped", "Open pair swapped", bindings.pair_swapped),
      scoped("folders.add_both_panes", "Add both panes as pair", bindings.add_both_panes),
      scoped("folders.undo_open", "Undo open", bindings.undo_open),
      scoped("folders.show_target", "Show target", bindings.show_target,
        "Preview a dynamic template, newest child or repo folder. Selecting a file-system favorite does not resolve it. Escape cancels pending resolution; review a changed destination before opening again."),
    ];
    return projectHelp(rows, filters()).groups.flatMap(group => group.rows);
  };

  function onViewportResize() {
    setNarrow(window.innerWidth < HELP_NARROW_BREAKPOINT);
  }

  onMount(() => {
    dialogRef?.showModal();
    // Done first, deliberately: the registry is not loaded yet, so search
    // and the categories are disabled, and a disabled control is not a
    // legitimate place to leave a keyboard user.
    doneRef?.focus();
    autoFocused = doneRef ?? null;
    window.addEventListener("resize", onViewportResize);
    void loader.request();
    let alive = true, unlisten: (() => void) | undefined;
    void onFavoritesInvalidated(() => { if (alive) void loader.request(); })
      .then(stop => { if (alive) unlisten = stop; else stop(); }).catch(() => {});
    onCleanup(() => { alive = false; unlisten?.(); });
  });

  onCleanup(() => {
    loader.dispose();
    window.removeEventListener("resize", onViewportResize);
  });

  /**
   * Move to search once the registry lands — but only from the control this
   * dialog focused itself. A user who tabbed to Done, a category or a row
   * while the query was in flight keeps their place.
   */
  function settleFocus() {
    queueMicrotask(() => {
      const focusTarget = props.focusCommandId
        ? dialogRef?.querySelector<HTMLElement>(
            `[data-command-id="${CSS.escape(props.focusCommandId)}"]`,
          )
        : null;
      const active = document.activeElement;
      if (active !== autoFocused && active !== dialogRef && active !== document.body) return;
      const next = focusTarget ?? searchRef;
      next?.focus();
      autoFocused = next ?? null;
    });
  }

  function requestClose() {
    closeShellDialog(dialogRef);
  }

  function requestCustomize(commandId: string | null) {
    pendingCustomize = { commandId };
    closeShellDialog(dialogRef);
  }

  function onDialogClose() {
    const handoff = pendingCustomize;
    pendingCustomize = null;
    if (handoff) props.onCustomize(handoff.commandId, filters());
    else props.onDismissed();
  }

  function selectCategory(id: HelpCategoryId) {
    // Search and the checkbox are deliberately untouched: changing where you
    // are looking is not a request to forget what you were looking for.
    setCategory(id);
    setExpanded(null);
    if (bodyRef) bodyRef.scrollTop = 0;
  }

  function clearSearch() {
    setSearch("");
    searchRef?.focus();
  }

  function resetFilters() {
    const initial = initialHelpFilters();
    setSearch(initial.query);
    setCategory(initial.category);
    setUnassignedOnly(initial.unassignedOnly);
    searchRef?.focus();
  }

  function toggleDetails(row: HelpCommandRow) {
    setExpanded((current) => (current === row.id ? null : row.id));
  }

  function retry() {
    // Filters are intact by construction — only the registry is re-fetched.
    void loader.request();
    void reloadPickerBindings();
  }

  // Collapse a disclosure whose row the filters just removed, so a reopened
  // panel can never belong to a command that is no longer on screen.
  createEffect(() => {
    const open = expanded();
    if (open === null) return;
    const visible = projection().groups.some((group) =>
      group.rows.some((row) => row.id === open),
    );
    if (!visible) setExpanded(null);
  });

  function Keycaps(caps: { row: HelpCommandRow }) {
    return (
      <span class="help-overlay__bindings">
        <Show
          when={!caps.row.unbound}
          fallback={
            <span class="help-overlay__no-shortcut" data-testid="help-no-shortcut">
              {HELP_NO_SHORTCUT}
            </span>
          }
        >
          <For each={caps.row.bindings}>
            {(binding, index) => (
              <>
                <Show when={index() > 0}>
                  <span class="help-overlay__binding-or">or</span>
                </Show>
                <kbd class="help-overlay__binding-cap" data-testid="help-binding-cap">
                  {binding}
                </kbd>
              </>
            )}
          </For>
        </Show>
      </span>
    );
  }

  function Row(entry: { row: HelpCommandRow; context: boolean }) {
    const open = () => expanded() === entry.row.id;
    return (
      <li class="help-overlay__command" data-testid={entry.row.testId}>
        <button
          type="button"
          class="help-overlay__row"
          data-testid={entry.row.detailsTestId}
          data-command-id={entry.row.id}
          data-command-category={entry.row.rawCategory}
          aria-expanded={open()}
          aria-controls={`help-panel-${entry.row.id}`}
          aria-label={`${HELP_DETAILS_LABEL}: ${entry.row.title}`}
          onClick={() => toggleDetails(entry.row)}
        >
          <span class="help-overlay__command-main">
            <span class="help-overlay__command-title">
              <For each={entry.row.titleSegments}>
                {(segment) => (
                  <Show when={segment.match} fallback={<>{segment.text}</>}>
                    <mark class="help-overlay__match">{segment.text}</mark>
                  </Show>
                )}
              </For>
            </span>
            <Show when={entry.context}>
              <span class="help-overlay__command-context">{entry.row.groupLabel}</span>
            </Show>
          </span>
          <Keycaps row={entry.row} />
          <Glyph
            name={open() ? "caretUp" : "caretRight"}
            class="help-overlay__disclosure-icon"
          />
        </button>
        <Show when={open()}>
          <div
            id={`help-panel-${entry.row.id}`}
            class="help-overlay__details"
            data-testid={`help-details-panel-${entry.row.id}`}
          >
            <Show when={entry.row.description}>
              {description => <p class="help-overlay__detail-line">{description()}</p>}
            </Show>
            <p class="help-overlay__detail-line">
              {HELP_COMMAND_ID_LABEL}: <span class="help-overlay__detail-value">{entry.row.id}</span>
            </p>
            <For each={entry.row.furtherBindings}>{binding => <p class="help-overlay__detail-line"><kbd>{binding}</kbd></p>}</For>
            <p class="help-overlay__detail-line">
              {HELP_CATEGORY_LABEL}:{" "}
              <span class="help-overlay__detail-value">{entry.row.rawCategory}</span>
            </p>
            <button
              type="button"
              class="help-overlay__detail-action"
              data-testid={`help-customize-${entry.row.id}`}
              onClick={() => requestCustomize(entry.row.id)}
            >
              {HELP_CUSTOMIZE_ONE}
            </button>
          </div>
        </Show>
      </li>
    );
  }

  return (
    <dialog
      ref={dialogRef}
      class="shell-overlay help-overlay"
      classList={{ "help-overlay--narrow": narrow() }}
      data-testid="help-dialog"
      aria-labelledby="help-title"
      onClose={onDialogClose}
    >
      <header class="shell-overlay__header help-overlay__header">
        <div class="help-overlay__heading">
          <h2 class="shell-overlay__title" id="help-title">
            {HELP_TITLE}
          </h2>
          <p class="help-overlay__subtitle">{HELP_SUBTITLE}</p>
        </div>
        <button
          type="button"
          class="help-overlay__close"
          data-testid="help-close"
          aria-label="Close Keyboard Help"
          onClick={requestClose}
        >
          <Glyph name="close" class="help-overlay__close-icon" />
        </button>
        <label for="help-search" class="help-overlay__search-label">
          {HELP_SEARCH_LABEL}
        </label>
        <div class="help-overlay__search-wrap">
          <Glyph name="magnifyingGlass" class="help-overlay__search-icon" />
          <input
            ref={searchRef}
            id="help-search"
            class="shell-overlay__filter help-overlay__search"
            data-testid="help-search"
            type="text"
            value={search()}
            placeholder={HELP_SEARCH_PLACEHOLDER}
            autocomplete="off"
            spellcheck={false}
            disabled={!usable()}
            onInput={(event) => {
              setSearch(event.currentTarget.value);
              setExpanded(null);
            }}
          />
          <Show when={usable() && search() !== ""}>
            <button
              type="button"
              class="help-overlay__search-clear"
              data-testid="help-search-clear"
              aria-label={HELP_CLEAR_SEARCH}
              onClick={clearSearch}
            >
              <Glyph name="close" class="help-overlay__search-clear-icon" />
            </button>
          </Show>
        </div>
      </header>

      <div class="help-overlay__layout">
        <Show
          when={!narrow()}
          fallback={
            <div class="help-overlay__category-select">
              <label for="help-category-select">{HELP_CATEGORY_LABEL}:</label>
              <select
                id="help-category-select"
                data-testid="help-category-select"
                disabled={!usable()}
                value={category()}
                onChange={(event) =>
                  selectCategory(event.currentTarget.value as HelpCategoryId)
                }
              >
                <For each={HELP_CATEGORIES}>
                  {(entry) => <option value={entry.id}>{entry.label}</option>}
                </For>
              </select>
            </div>
          }
        >
          <nav class="help-overlay__sidebar" aria-label="Shortcut categories">
            <For each={HELP_CATEGORIES}>
              {(entry) => (
                <button
                  type="button"
                  class="help-overlay__category"
                  classList={{ "help-overlay__category--current": category() === entry.id }}
                  data-testid={helpCategoryTestId(entry.id)}
                  aria-current={category() === entry.id ? "true" : undefined}
                  disabled={!usable()}
                  onClick={() => selectCategory(entry.id)}
                >
                  <Glyph name={entry.icon} class="help-overlay__category-icon" />
                  <span class="help-overlay__category-label">{entry.label}</span>
                </button>
              )}
            </For>
          </nav>
        </Show>

        <section class="help-overlay__results" aria-label="Shortcuts">
          <div class="help-overlay__results-head">
            <div class="help-overlay__results-heading">
              <h3 class="help-overlay__results-title" data-testid="help-results-title">
                {projection().heading}
              </h3>
              <Show when={ready()}>
                <p
                  class="help-overlay__result-count"
                  data-testid="help-result-count"
                  role="status"
                  aria-live="polite"
                  aria-atomic="true"
                >
                  {helpCountLabel(projection().count)}
                </p>
              </Show>
            </div>
            <label class="help-overlay__unassigned">
              <input
                type="checkbox"
                data-testid="help-unassigned"
                checked={unassignedOnly()}
                disabled={!usable()}
                onChange={(event) => {
                  setUnassignedOnly(event.currentTarget.checked);
                  setExpanded(null);
                }}
              />
              <span>{HELP_UNASSIGNED_LABEL}</span>
            </label>
          </div>

          <div class="help-overlay__body" ref={bodyRef}>
            <Show when={load().kind === "loading"}>
              <div class="help-overlay__state" data-testid="help-loading">
                <span class="help-overlay__spinner" aria-hidden="true" />
                <p class="help-overlay__state-title" role="status" aria-live="polite">
                  {HELP_LOADING_COPY}
                </p>
              </div>
            </Show>

            <Show when={load().kind === "error" ? load() : null}>
              {(state) => (
                <div class="help-overlay__state" data-testid="help-error" role="alert">
                  <Glyph name="warning" class="help-overlay__state-icon" />
                  <p class="help-overlay__state-title">{HELP_ERROR_TITLE}</p>
                  <p class="help-overlay__state-detail">{HELP_ERROR_DETAIL}</p>
                  <button
                    type="button"
                    class="shell-overlay__btn shell-overlay__btn--primary"
                    data-testid="help-retry"
                    onClick={retry}
                  >
                    {HELP_RETRY}
                  </button>
                  <details class="help-overlay__technical">
                    <summary data-testid="help-error-technical">{HELP_ERROR_TECHNICAL}</summary>
                    <p class="help-overlay__technical-text" data-testid="help-error-message">
                      {(state() as { kind: "error"; message: string }).message}
                    </p>
                  </details>
                </div>
              )}
            </Show>

            <Show when={ready() && commands().length === 0}>
              <div class="help-overlay__state" data-testid="help-empty-registry">
                <Glyph name="info" class="help-overlay__state-icon" />
                <p class="help-overlay__state-title">{HELP_EMPTY_TITLE}</p>
                <p class="help-overlay__state-detail">{HELP_EMPTY_DETAIL}</p>
                <button
                  type="button"
                  class="shell-overlay__btn"
                  data-testid="help-reload"
                  onClick={retry}
                >
                  {HELP_RELOAD}
                </button>
              </div>
            </Show>

            <Show when={usable() && projection().count === 0 && pickerRows().length === 0}>
              <div class="help-overlay__state" data-testid="help-no-matches">
                <Glyph name="magnifyingGlass" class="help-overlay__state-icon" />
                <p class="help-overlay__state-title">{HELP_NO_MATCH_TITLE}</p>
                <p class="help-overlay__state-detail">{HELP_NO_MATCH_DETAIL}</p>
                <div class="help-overlay__state-actions">
                  <Show when={search().trim() !== ""}>
                    <button
                      type="button"
                      class="shell-overlay__btn"
                      data-testid="help-clear-search"
                      onClick={clearSearch}
                    >
                      {HELP_CLEAR_SEARCH}
                    </button>
                  </Show>
                  <Show when={helpFiltersRestrictBeyondQuery(filters())}>
                    <button
                      type="button"
                      class="shell-overlay__btn"
                      data-testid="help-reset-filters"
                      onClick={resetFilters}
                    >
                      {HELP_RESET_FILTERS}
                    </button>
                  </Show>
                </div>
              </div>
            </Show>

            <Show when={usable() && projection().count > 0}>
              <div class="help-overlay__groups">
                <For each={projection().groups}>
                  {(group) => (
                    <section
                      class="help-overlay__group"
                      data-testid="help-group"
                      aria-labelledby={group.label ? `help-group-${group.key}` : undefined}
                      aria-label={group.label ? undefined : projection().heading}
                    >
                      <Show when={group.label}>
                        {(label) => (
                          <h4 id={`help-group-${group.key}`} class="help-overlay__group-title">
                            {label()}
                          </h4>
                        )}
                      </Show>
                      <ul class="help-overlay__commands">
                        <For each={group.rows}>
                          {(row) => <Row row={row} context={projection().showGroupContext} />}
                        </For>
                      </ul>
                    </section>
                  )}
                </For>
                <Show when={unassignedOnly()}>
                  <p class="help-overlay__unassigned-hint" data-testid="help-unassigned-hint">
                    {HELP_UNASSIGNED_HINT}
                  </p>
                </Show>
              </div>
            </Show>
            {/* Picker-scoped keys override the global ones only while the
                picker owns the keyboard, so they come after the global
                File / Navigation / Pane shortcuts, in their own section (UX-16). */}
            <Show when={pickerRows().length > 0}>
              <section
                class="help-overlay__group help-overlay__scoped"
                data-testid="help-picker-shortcuts"
                aria-labelledby="help-group-picker"
              >
                <h4 id="help-group-picker" class="help-overlay__group-title">Favorites picker</h4>
                <p class="help-overlay__state-detail">While the picker owns keyboard input.</p>
                <p class="help-overlay__state-detail">Enter @alias or @alias/sub to preview a saved folder. Tab accepts completion; ./@name opens a literal relative name. Review a changed destination before opening again.</p>
                <For each={pickerRows()}>{row => <div>
                  <p class="help-overlay__scoped-row">
                    <span class="help-overlay__command-title">{row.title}</span><Keycaps row={row} />
                  </p>
                  <Show when={row.description}>{description => <p class="help-overlay__state-detail">{description()}</p>}</Show>
                </div>}</For>
              </section>
            </Show>
          </div>
        </section>
      </div>

      <div class="shell-overlay__actions help-overlay__footer">
        <button
          type="button"
          class="help-overlay__customize"
          data-testid="help-customize-all"
          disabled={!usable()}
          onClick={() => requestCustomize(null)}
        >
          <Glyph name="gear" class="help-overlay__customize-icon" />
          {HELP_CUSTOMIZE_ALL}
        </button>
        <span class="help-overlay__esc-hint">{HELP_ESC_HINT}</span>
        <button
          ref={doneRef}
          type="button"
          class="shell-overlay__btn shell-overlay__btn--primary help-overlay__done"
          data-testid="help-done"
          onClick={requestClose}
        >
          {HELP_DONE}
        </button>
      </div>
    </dialog>
  );
}
