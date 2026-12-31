/**
 * Command palette overlay — fuzzy list from `Query::Commands`, execute on
 * confirm. Rows show title, category, optional description, and keycap
 * shortcuts; the dot-id stays searchable (core matches ids first) but is not
 * shown (UX-16). Native `<dialog>` (same D8 pattern as `IntroOverlay`): every
 * dismiss path calls `.close()`; the parent reacts to `onClose`.
 */
import { createEffect, createResource, createSignal, For, onMount, Show, untrack } from "solid-js";

import type { CommandInfo, UserCommandSnapshot } from "../generated/api";
import { closeShellDialog } from "./dialog";
import { Glyph } from "./Glyph";
import { pickerBindings } from "./pickerHint";
import { mergeUserCommandsForPalette } from "./userCommands";
import {
  clampPaletteIndex,
  highlightPaletteTitle,
  loadPaletteCommands,
  PALETTE_DEFAULT_PAGE_STEP,
  paletteCommandCountLabel,
  paletteKeyIndex,
  palettePageStep,
  recentPaletteIds,
  recordPaletteUse,
} from "./palette";

export interface PaletteOverlayProps {
  initialQuery?: string;
  /** Optional saved user commands from `Query::UserCommands` projected into the palette. */
  userCommands?: readonly UserCommandSnapshot[];
  /** Optional availability predicate; non-empty return disables the command with that hint. */
  disabledReason?: (command: CommandInfo) => string | undefined;
  /** After a successful confirm — parent closes + may refetch / route overlays. */
  onConfirm: (id: string) => void;
  /** Esc / Cancel — no execute. */
  onCancel: () => void;
}

const LIST_ID = "palette-command-list";

function optionId(index: number): string {
  return `palette-command-option-${index}`;
}

function commandBindings(command: CommandInfo): readonly string[] {
  return command.id === "hotlist.go" ? pickerBindings(command) : command.bindings;
}

export function PaletteOverlay(props: PaletteOverlayProps) {
  const [filter, setFilter] = createSignal(props.initialQuery ?? "");
  const [selected, setSelected] = createSignal(0);
  const [totalCount, setTotalCount] = createSignal(0);
  const [commands] = createResource(filter, loadPaletteCommands);
  const recentSet = new Set(recentPaletteIds());
  let dialogRef: HTMLDialogElement | undefined;
  let inputRef: HTMLInputElement | undefined;
  let bodyRef: HTMLDivElement | undefined;
  let listRef: HTMLUListElement | undefined;
  /** Set before `.close()` so the single `onClose` path can tell confirm from cancel. */
  let confirmedId: string | null = null;
  /** Enter came before the list for the typed text; run it when the list is here. */
  let confirmWaiting = false;

  onMount(() => {
    dialogRef?.showModal();
    inputRef?.focus();
  });

  function loaded(): CommandInfo[] | undefined {
    return commands.error ? undefined : commands.latest;
  }

  function list(): CommandInfo[] {
    const base = loaded() ?? [];
    const extras = props.userCommands;
    if (!extras || extras.length === 0) return base;
    return mergeUserCommandsForPalette(base, extras, filter());
  }

  function highlight(): number {
    return clampPaletteIndex(selected(), list().length);
  }

  function activeOptionId(): string | undefined {
    return list().length > 0 ? optionId(highlight()) : undefined;
  }

  function isFiltered(): boolean {
    return filter().trim().length > 0;
  }

  function isRecent(id: string): boolean {
    return !isFiltered() && recentSet.has(id);
  }

  createEffect(() => {
    const items = loaded();
    if (items !== undefined && !isFiltered()) {
      setTotalCount(items.length);
    }
  });

  function scrollActiveIntoView(index: number) {
    if (index === 0 && bodyRef) {
      bodyRef.scrollTop = 0;
    }
    const row = listRef?.children[index];
    if (row instanceof HTMLElement && typeof row.scrollIntoView === "function") {
      row.scrollIntoView({ block: "nearest" });
    }
  }

  /** Keep the highlighted option visible whenever selection or results change. */
  createEffect(() => {
    const items = list();
    const index = highlight();
    if (items.length === 0) return;
    scrollActiveIntoView(index);
  });

  function measurePageStep(): number {
    if (!bodyRef || !listRef) return PALETTE_DEFAULT_PAGE_STEP;
    const first = listRef.children[0];
    const second = listRef.children[1];
    let pitch = 0;
    if (
      first instanceof HTMLElement &&
      second instanceof HTMLElement &&
      second.offsetTop > first.offsetTop
    ) {
      pitch = second.offsetTop - first.offsetTop;
    } else if (first instanceof HTMLElement) {
      pitch = first.offsetHeight;
    }
    return palettePageStep(bodyRef.clientHeight, pitch);
  }

  function requestClose() {
    closeShellDialog(dialogRef);
  }

  function clearFilter() {
    confirmWaiting = false;
    setFilter("");
    setSelected(0);
    if (bodyRef) bodyRef.scrollTop = 0;
    inputRef?.focus();
  }

  function confirmAt(index: number) {
    const items = list();
    if (items.length === 0) return;
    const command = items[clampPaletteIndex(index, items.length)];
    if (!command) return;
    if (props.disabledReason?.(command)) return;
    confirmedId = command.id;
    requestClose();
  }

  function highlightedDisabled(): boolean {
    const items = list();
    if (items.length === 0) return true;
    const command = items[highlight()];
    return !command || Boolean(props.disabledReason?.(command));
  }

  function confirm() {
    // Until the answer arrives the rows still belong to the previous text, so
    // the top one may be another command.
    if (commands.loading) {
      confirmWaiting = true;
      return;
    }
    confirmAt(highlight());
  }

  createEffect(() => {
    if (commands.loading || !confirmWaiting) return;
    confirmWaiting = false;
    if (!commands.error) confirmAt(untrack(highlight));
  });

  /** Native Esc already closes the dialog (cancel→close); do not preventDefault. */
  function onDialogClose() {
    const id = confirmedId;
    confirmedId = null;
    if (id != null) {
      recordPaletteUse(id);
      props.onConfirm(id);
    } else {
      props.onCancel();
    }
  }

  function onKeyDown(event: KeyboardEvent) {
    if (event.altKey || event.metaKey || event.isComposing) return;
    const next = paletteKeyIndex(highlight(), list().length, event.key, {
      pageStep: measurePageStep(),
      ctrlKey: event.ctrlKey,
      filterActive: event.target === inputRef && filter().length > 0,
    });
    if (next !== null) {
      event.preventDefault();
      const unchanged = next === highlight();
      setSelected(next);
      if (unchanged) {
        scrollActiveIntoView(next);
      }
      return;
    }
    if (event.key === "Enter") {
      if (event.target instanceof HTMLButtonElement) return;
      event.preventDefault();
      event.stopPropagation();
      confirm();
    }
  }

  return (
    <dialog
      ref={dialogRef}
      class="shell-overlay palette-overlay"
      aria-label="Command palette"
      onClose={onDialogClose}
      onKeyDown={onKeyDown}
    >
      <header class="shell-overlay__header palette-overlay__header">
        <div class="palette-overlay__title-row">
          <h2 class="shell-overlay__title">Commands</h2>
          <div class="palette-overlay__header-meta">
            <Show when={loaded() !== undefined}>
              <span class="palette-overlay__count" aria-live="polite">
                {paletteCommandCountLabel(list().length, totalCount(), isFiltered())}
              </span>
            </Show>
            <button
              type="button"
              class="palette-overlay__close"
              aria-label="Close command palette"
              title="Close (Esc)"
              onClick={() => requestClose()}
            >
              <Glyph name="close" class="palette-overlay__close-icon" />
            </button>
          </div>
        </div>
        <div class="palette-overlay__search">
          <Glyph name="magnifyingGlass" class="palette-overlay__search-icon" />
          <input
            ref={inputRef}
            class="shell-overlay__filter palette-overlay__filter"
            type="text"
            role="combobox"
            aria-label="Filter commands"
            aria-expanded="true"
            aria-autocomplete="list"
            aria-controls={LIST_ID}
            aria-activedescendant={activeOptionId()}
            placeholder="Filter commands…"
            value={filter()}
            onInput={(e) => {
              confirmWaiting = false;
              setFilter(e.currentTarget.value);
              setSelected(0);
              if (bodyRef) bodyRef.scrollTop = 0;
            }}
            autocomplete="off"
            spellcheck={false}
          />
          <Show when={filter().length > 0}>
            <button
              type="button"
              class="palette-overlay__clear"
              aria-label="Clear filter"
              title="Clear filter"
              onClick={clearFilter}
            >
              <Glyph name="close" class="palette-overlay__clear-icon" />
            </button>
          </Show>
        </div>
      </header>
      <div ref={bodyRef} class="shell-overlay__body palette-overlay__body">
        <Show
          when={commands.error}
          fallback={
            <Show when={loaded()} fallback={<p class="shell-overlay__loading">Loading…</p>}>
              {(items) => (
                <Show
                  when={items().length > 0}
                  fallback={
                    <div class="palette-overlay__empty">
                      <Glyph name="magnifyingGlass" class="palette-overlay__empty-icon" />
                      <p class="palette-overlay__empty-title">No matching commands</p>
                      <Show when={isFiltered()}>
                        <p class="palette-overlay__empty-detail">
                          No commands match “{filter().trim()}”.
                        </p>
                        <button
                          type="button"
                          class="shell-overlay__btn"
                          onClick={clearFilter}
                        >
                          Clear filter
                        </button>
                      </Show>
                    </div>
                  }
                >
                  <ul
                    ref={listRef}
                    id={LIST_ID}
                    class="shell-overlay__list palette-overlay__list"
                    role="listbox"
                    aria-label="Commands"
                  >
                    <For each={items()}>
                      {(command, index) => {
                        const chords = () => commandBindings(command);
                        const disabledHint = () => props.disabledReason?.(command);
                        return (
                          <li
                            id={optionId(index())}
                            class="shell-overlay__row palette-overlay__row"
                            classList={{
                              "shell-overlay__row--active": index() === highlight(),
                              "palette-overlay__row--disabled": Boolean(disabledHint()),
                            }}
                            role="option"
                            aria-selected={index() === highlight()}
                            aria-disabled={disabledHint() ? "true" : undefined}
                            data-command-id={command.id}
                            data-command-category={command.category}
                            title={disabledHint() ?? command.description ?? undefined}
                            onClick={() => {
                              setSelected(index());
                              confirmAt(index());
                            }}
                          >
                            <span class="shell-overlay__row-main palette-overlay__row-main">
                              <span class="palette-overlay__row-headline">
                                <span class="shell-overlay__row-title">
                                  <For each={highlightPaletteTitle(command.title, filter())}>
                                    {(segment) => (
                                      <Show when={segment.match} fallback={<>{segment.text}</>}>
                                        <mark class="palette-overlay__match">{segment.text}</mark>
                                      </Show>
                                    )}
                                  </For>
                                </span>
                                <Show when={isRecent(command.id)}>
                                  <span class="palette-overlay__recent">Recent</span>
                                </Show>
                              </span>
                              <span class="palette-overlay__row-sub">
                                <span class="shell-overlay__row-id shell-overlay__row-category palette-overlay__category">
                                  {command.category}
                                </span>
                                <Show when={disabledHint() ?? command.description}>
                                  {(detail) => (
                                    <>
                                      <span class="palette-overlay__row-sep" aria-hidden="true">·</span>
                                      <span class="palette-overlay__row-desc">{detail()}</span>
                                    </>
                                  )}
                                </Show>
                              </span>
                            </span>
                            <span class="shell-overlay__row-meta palette-overlay__row-meta">
                              <Show
                                when={chords().length > 0}
                                fallback={<span class="palette-overlay__unbound">unbound</span>}
                              >
                                <For each={chords()}>
                                  {(chord, chordIndex) => (
                                    <>
                                      <Show when={chordIndex() > 0}>
                                        <span class="palette-overlay__binding-sep" aria-hidden="true">
                                          {", "}
                                        </span>
                                      </Show>
                                      <kbd class="palette-overlay__kbd">{chord}</kbd>
                                    </>
                                  )}
                                </For>
                              </Show>
                            </span>
                          </li>
                        );
                      }}
                    </For>
                  </ul>
                </Show>
              )}
            </Show>
          }
        >
          {(err) => (
            <p class="shell-overlay__error">
              {err() instanceof Error ? err().message : String(err())}
            </p>
          )}
        </Show>
      </div>
      <footer class="shell-overlay__actions palette-overlay__actions">
        <div class="palette-overlay__hints" aria-hidden="true">
          <span class="palette-overlay__hint">
            <kbd class="palette-overlay__hint-kbd">↑↓</kbd>
            <span>Move</span>
          </span>
          <span class="palette-overlay__hint">
            <kbd class="palette-overlay__hint-kbd">PgUp/PgDn</kbd>
            <span>Page</span>
          </span>
          <span class="palette-overlay__hint">
            <kbd class="palette-overlay__hint-kbd">↵</kbd>
            <span>Run</span>
          </span>
          <span class="palette-overlay__hint">
            <kbd class="palette-overlay__hint-kbd">Esc</kbd>
            <span>Close</span>
          </span>
        </div>
        <div class="palette-overlay__buttons">
          <button type="button" class="shell-overlay__btn" onClick={() => requestClose()}>
            Cancel
          </button>
          <button
            type="button"
            class="shell-overlay__btn shell-overlay__btn--primary"
            disabled={highlightedDisabled()}
            onClick={() => confirm()}
          >
            Run
          </button>
        </div>
      </footer>
    </dialog>
  );
}
