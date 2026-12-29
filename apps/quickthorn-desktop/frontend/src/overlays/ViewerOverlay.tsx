/**
 * F3 viewer window — modal over the active viewer session, rendered through
 * the shared FilePreview surface (first-class-file-preview).
 *
 * The dialog keeps: mode buttons (`view.set_mode` + fresh attach), wrap
 * toggle, meta line with position percentage, Esc / re-F3 / Close through
 * the single close path (`view.close` runs in the parent's dismiss).
 * Replaced: the paged list, Next-page button, and byte-offset goto — the
 * preview scroller virtualizes over the whole file, and keyboard scrolling
 * (arrows / PgUp / PgDn / Home / End) is the focused scroller's native
 * behavior (workspace chords are suppressed while a modal is open, and the
 * eager nav-key claim only runs when chords are live).
 *
 * Chrome (viewer-dialog-redesign): header (file identity + maximize/close),
 * toolbar (segmented mode control, wrap, search/goto), the preview filling
 * the remaining space, and a status bar carrying path/mode/stats. Maximize
 * is a persisted preference (`viewer.maximized_f3`, read at mount from the
 * same Settings query wrap uses, written on toggle) — see `viewerChrome.ts`
 * for the extracted, unit-tested settings round trip and toggle predicates.
 */
import { displayPath } from "../nativePath";
import { createSignal, For, onCleanup, onMount, Show } from "solid-js";

import { query } from "../api";
import { dispatch, execute } from "../coreCommandGateway";
import { PHOSPHOR_VIEWBOX, phosphorPaths } from "../icons/phosphor";
import { closeShellDialog } from "./dialog";
import { FilePreview, previewMetaLabel } from "./FilePreview.tsx";
import {
  createFilePreviewController,
  type FilePreviewController,
} from "./filePreview";
import {
  headerDoubleClickTogglesMaximize,
  isMaximizeShortcut,
  persistMaximized,
  readMaximizedPreference,
} from "./viewerChrome";

/** Wire args for `view.set_mode` (command catalog, not a generated enum). */
export type ViewerModeArg = "text" | "hex" | "image" | "auto";

const MODE_OPTIONS: { id: ViewerModeArg; label: string }[] = [
  { id: "auto", label: "Auto" },
  { id: "text", label: "Text" },
  { id: "hex", label: "Hex" },
  { id: "image", label: "Image" },
];

export interface ViewerOverlayProps {
  /** Dialog closed (Esc / Close) — parent clears its open signal. */
  onClose: () => void;
  /** Injected controller (tests). When omitted, builds a view-source one. */
  controller?: FilePreviewController;
}

/** Filename + parent directory, split for the header identity block. */
function splitPathForHeader(path: string | null): { name: string; parent: string } {
  if (path == null) return { name: "—", parent: "" };
  const normalized = path.replace(/[\\/]+$/, "");
  const lastSlash = Math.max(normalized.lastIndexOf("/"), normalized.lastIndexOf("\\"));
  if (lastSlash === -1) return { name: normalized, parent: "" };
  const name = normalized.slice(lastSlash + 1) || normalized;
  const parentSlice = normalized.slice(0, lastSlash);
  // A root-level file ("/file.txt") slices to an empty parent — the root
  // itself, not "no parent to show".
  const parent = parentSlice === "" ? normalized.slice(0, 1) : parentSlice;
  return { name, parent };
}

export function ViewerOverlay(props: ViewerOverlayProps) {
  const controller =
    props.controller ??
    createFilePreviewController({
      query,
      source: "view",
      execute: (id, args) => execute(id, args as Record<string, unknown>),
      settings: {
        readWrap: async () => {
          const result = await query("Settings");
          if (!("Settings" in result)) throw new Error("expected Settings result");
          return result.Settings.viewer.wrap_f3;
        },
        updateWrap: async (value) => {
          await dispatch({ UpdateSettings: { wrap_f3: value } });
        },
      },
    });

  const [tick, setTick] = createSignal(0);
  const [busy, setBusy] = createSignal(false);
  // The REQUESTED mode drives button highlighting: snapshot.mode is the
  // RESOLVED mode and is never "auto", so comparing it against the Auto
  // button left Auto permanently unlit (review nit 7).
  const [maximized, setMaximized] = createSignal(false);
  let dialogRef: HTMLDialogElement | undefined;

  const snap = () => {
    tick();
    return controller.snapshot();
  };

  const requestedMode = () => snap().modeExplicit ? snap().mode : "auto";

  onMount(() => {
    onCleanup(controller.subscribe(() => setTick((n) => n + 1)));
    onCleanup(() => controller.dispose());
    dialogRef?.showModal();
    void controller.attach().then(() => {
      // Keyboard scrolling needs the body (text/hex scroller or image frame)
      // focused from the start — not the first header button showModal picked.
      queueMicrotask(focusBody);
    });
    // The maximized preference is core truth, read once at open — same
    // shape as wrap's read-at-open, write-on-toggle round trip.
    void readMaximizedPreference(() => query("Settings"))
      .then((value) => setMaximized(value))
      .catch((err) => console.error("read maximized_f3 failed", err));
  });

  function focusBody() {
    dialogRef?.querySelector<HTMLElement>("[data-preview-body]")?.focus();
  }

  function requestClose() {
    closeShellDialog(dialogRef);
  }

  function toggleMaximize() {
    const next = !maximized();
    setMaximized(next);
    void persistMaximized(dispatch, next);
  }

  function onHeaderDblClick(event: MouseEvent) {
    if (!headerDoubleClickTogglesMaximize(event.target as HTMLElement)) return;
    toggleMaximize();
  }

  function onKeyDown(event: KeyboardEvent) {
    if (isMaximizeShortcut(event)) {
      event.preventDefault();
      event.stopPropagation();
      toggleMaximize();
      return;
    }
    if (event.ctrlKey && !event.altKey && !event.metaKey) {
      if (event.key.toLowerCase() === "f") {
        event.preventDefault();
        event.stopPropagation();
        controller.openSearch();
        return;
      }
      if (!event.shiftKey && event.key.toLowerCase() === "g") {
        event.preventDefault();
        event.stopPropagation();
        controller.openGoto();
        return;
      }
    }
    // Re-F3 while open: chords are suppressed, so close via the same path as Esc.
    if (event.key === "F3") {
      event.preventDefault();
      event.stopPropagation();
      requestClose();
    }
  }

  async function onMode(mode: ViewerModeArg) {
    setBusy(true);
    try {
      await controller.requestMode(mode);
    } catch (err) {
      console.error("view.set_mode failed", err);
    } finally {
      setBusy(false);
    }
  }

  const identity = () => {
    const split = splitPathForHeader(snap().path);
    return { name: split.name, parent: split.parent && displayPath(split.parent) };
  };

  return (
    <dialog
      ref={dialogRef}
      class="shell-overlay viewer-overlay"
      classList={{ "viewer-overlay--maximized": maximized() }}
      data-testid="viewer-overlay"
      aria-label="File viewer"
      onClose={() => props.onClose()}
      onKeyDown={onKeyDown}
    >
      <div class="viewer-overlay__header" onDblClick={onHeaderDblClick}>
        <div class="viewer-overlay__identity">
          <svg class="viewer-overlay__file-icon" viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
            <path d={phosphorPaths.file} />
          </svg>
          <div class="viewer-overlay__identity-text">
            <span class="viewer-overlay__filename">{identity().name}</span>
            <Show when={identity().parent}>
              <span class="viewer-overlay__dirname" title={identity().parent}>
                {identity().parent}
              </span>
            </Show>
          </div>
        </div>
        <div class="viewer-overlay__header-actions">
          <button
            type="button"
            class="viewer-overlay__icon-btn"
            data-testid="viewer-maximize-toggle"
            aria-pressed={maximized()}
            aria-label={maximized() ? "Restore" : "Maximize"}
            title={maximized() ? "Restore (Alt+Enter)" : "Maximize (Alt+Enter)"}
            onClick={() => toggleMaximize()}
          >
            <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
              <path d={maximized() ? phosphorPaths.cornersIn : phosphorPaths.cornersOut} />
            </svg>
          </button>
          <button
            type="button"
            class="viewer-overlay__icon-btn"
            data-testid="viewer-close"
            aria-label="Close"
            title="Close"
            onClick={() => requestClose()}
          >
            <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
              <path d={phosphorPaths.close} />
            </svg>
          </button>
        </div>
      </div>

      <div class="viewer-overlay__toolbar">
        <div
          class="viewer-overlay__segmented"
          role="group"
          aria-label="Viewer mode"
          data-testid="viewer-mode-controls"
        >
          <For each={MODE_OPTIONS}>
            {(option) => (
              <button
                type="button"
                class="viewer-overlay__segment"
                classList={{
                  "viewer-overlay__segment--active": requestedMode() === option.id,
                }}
                data-testid={`viewer-mode-${option.id}`}
                aria-pressed={requestedMode() === option.id}
                disabled={busy()}
                onClick={() => void onMode(option.id)}
              >
                {option.label}
              </button>
            )}
          </For>
        </div>
        <Show when={snap().mode === "text"}>
          <button
            type="button"
            class="shell-overlay__btn"
            data-testid="viewer-wrap-toggle"
            aria-pressed={snap().wrap}
            onClick={() => void controller.setWrapPersisted(!snap().wrap)}
          >
            Wrap
          </button>
        </Show>
        <div class="viewer-overlay__toolbar-actions">
          <button
            type="button"
            class="shell-overlay__btn"
            data-testid="viewer-search-open"
            title="Ctrl+F"
            onClick={() => controller.openSearch()}
          >
            Search
          </button>
          <button
            type="button"
            class="shell-overlay__btn"
            data-testid="viewer-goto-open"
            title="Ctrl+G"
            onClick={() => controller.openGoto()}
          >
            Go to line
          </button>
        </div>
      </div>

      <div class="viewer-overlay__body">
        <FilePreview
          controller={controller}
          testIdPrefix="viewer"
          focusable
          richEnabled
          onBarClosed={focusBody}
        />
      </div>

      <p class="viewer-overlay__status" data-testid="viewer-meta">
        <span class="viewer-overlay__status-segment viewer-overlay__status-path" data-testid="viewer-path">
          {snap().path == null ? "—" : displayPath(snap().path!)}
        </span>
        <span class="viewer-overlay__status-segment" data-testid="viewer-mode">
          {snap().mode ?? "—"}
        </span>
        <span class="viewer-overlay__status-segment" data-testid="viewer-stats">
          {previewMetaLabel(snap())}
        </span>
      </p>
    </dialog>
  );
}
