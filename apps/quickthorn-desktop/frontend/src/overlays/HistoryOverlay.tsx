/**
 * Directory history overlay — back/forward stacks from `Query::TabHistory`.
 * Confirm dispatches `Command::Navigate` then closes via native `.close()`.
 *
 * Same D8 / IntroOverlay dismiss path as the other shell overlays: Esc,
 * Cancel, and successful Go call `.close()`; parent reacts to `onClose`.
 *
 * Opens with keyboard focus on the list, its highlight on the folder Back
 * would open, so Enter goes there (UX-15a). `showModal()` alone put focus on
 * Cancel.
 */
import { createMemo, createResource, createSignal, For, onMount, Show } from "solid-js";

import type { PaneSide, PaneRoute } from "../generated/api";
import { closeShellDialog } from "./dialog";
import {
  flattenHistoryRows,
  loadTabHistory,
  navigateToHistoryPath,
  type HistoryRow,
} from "./history";

export interface HistoryOverlayProps {
  pane: PaneSide | undefined;
  /** After a successful navigate — parent closes + refetches workspace. */
  onConfirm: () => void;
  onCancel: () => void;
}

export function HistoryOverlay(props: HistoryOverlayProps) {
  const [history] = createResource(loadTabHistory);
  const [selected, setSelected] = createSignal<number | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let dialogRef: HTMLDialogElement | undefined;
  /** Set before `.close()` so the single `onClose` path can tell confirm from cancel. */
  let confirmed = false;

  const rows = createMemo(() => {
    const h = history();
    return h ? flattenHistoryRows(h) : [];
  });

  onMount(() => {
    dialogRef?.showModal();
    // Not Cancel (the UA's first focusable): the list takes focus once the
    // history has loaded; until then the dialog itself holds it.
    dialogRef?.focus();
  });

  /** The nearest previous folder (what Back opens), else the first row. */
  function defaultIndex(): number {
    const h = history();
    return h && h.back.length > 0 ? h.back.length - 1 : 0;
  }

  function focusList(list: HTMLUListElement) {
    queueMicrotask(() => {
      const active = document.activeElement;
      if (!list.isConnected) return;
      if (active == null || active === document.body || active === dialogRef) list.focus();
    });
  }

  function clamp(index: number): number {
    const count = rows().length;
    if (count <= 0) return 0;
    if (index < 0) return 0;
    if (index >= count) return count - 1;
    return index;
  }

  function highlight(): number {
    return clamp(selected() ?? defaultIndex());
  }

  function requestClose() {
    closeShellDialog(dialogRef);
  }

  async function pick(route: PaneRoute) {
    setBusy(true);
    setError(null);
    try {
      if (props.pane == null) throw new Error("Workspace is not available");
      await navigateToHistoryPath(route, props.pane);
      confirmed = true;
      requestClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setBusy(false);
    }
  }

  function confirmSelected() {
    const list = rows();
    if (list.length === 0) return;
    const row = list[highlight()];
    if (!row) return;
    void pick(row.route);
  }

  function onDialogClose() {
    if (confirmed) {
      confirmed = false;
      props.onConfirm();
    } else {
      props.onCancel();
    }
  }

  function onKeyDown(event: KeyboardEvent) {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setSelected(clamp(highlight() + 1));
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      setSelected(clamp(highlight() - 1));
      return;
    }
    if (event.key === "Enter") {
      // A focused button (Cancel / Go) keeps its own native activation.
      if (event.target instanceof HTMLButtonElement) return;
      event.preventDefault();
      event.stopPropagation();
      confirmSelected();
    }
  }

  function sectionLabel(section: HistoryRow["section"]): string {
    return section === "back" ? "Back" : "Forward";
  }

  return (
    <dialog
      ref={dialogRef}
      class="shell-overlay"
      tabIndex={-1}
      aria-label="Directory history"
      onClose={onDialogClose}
      onKeyDown={onKeyDown}
    >
      <header class="shell-overlay__header">
        <h2 class="shell-overlay__title">History</h2>
        <p class="shell-overlay__hint">Folders you visited in this tab. Enter opens the highlighted one.</p>
      </header>
      <div class="shell-overlay__body">
        <Show when={history.error} fallback={
          <Show when={history()} fallback={<p class="shell-overlay__loading">Loading…</p>}>
            {(_h) => (
              <Show
                when={rows().length > 0}
                fallback={<p class="shell-overlay__loading">No history yet.</p>}
              >
                <ul
                  class="shell-overlay__list"
                  role="listbox"
                  tabIndex={0}
                  aria-label="Visited folders"
                  data-testid="history-list"
                  aria-activedescendant={`history-row-${highlight()}`}
                  ref={focusList}
                >
                  <For each={rows()}>
                    {(row, index) => (
                      <li
                        id={`history-row-${index()}`}
                        class="shell-overlay__row"
                        classList={{ "shell-overlay__row--active": index() === highlight() }}
                        role="option"
                        aria-selected={index() === highlight()}
                        onClick={() => {
                          setSelected(index());
                          void pick(row.route);
                        }}
                      >
                        <span class="shell-overlay__row-main">
                          <span class="shell-overlay__row-section">{sectionLabel(row.section)}</span>
                          <span class="shell-overlay__row-title">{row.label}</span>
                        </span>
                      </li>
                    )}
                  </For>
                </ul>
              </Show>
            )}
          </Show>
        }>
          {(err) => (
            <p class="shell-overlay__error">
              {err() instanceof Error ? err().message : String(err())}
            </p>
          )}
        </Show>
        <Show when={error()}>
          {(text) => <p class="shell-overlay__error">{text()}</p>}
        </Show>
      </div>
      <div class="shell-overlay__actions">
        <button type="button" class="shell-overlay__btn" onClick={() => requestClose()}>
          Cancel
        </button>
        <button
          type="button"
          class="shell-overlay__btn shell-overlay__btn--primary"
          disabled={busy() || rows().length === 0}
          onClick={() => confirmSelected()}
        >
          Go
        </button>
      </div>
    </dialog>
  );
}
