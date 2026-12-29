/**
 * Properties / Open With dialog.
 *
 * One native `<dialog>` per open request: mount starts the core request
 * (`Command::PrepareFileTool` via the controller), Esc/Close go through
 * `closeShellDialog` so the dialog's own focus-restore path runs, and the
 * `close` event releases the core request with `Command::CloseFileTool`.
 * Everything the reader sees comes from `overlays/fileTools.ts` — including
 * the explicit "Unavailable" markers, which are never substituted with 0 or
 * the Unix epoch.
 */
import { createMemo, createSignal, For, onMount, Show, type Accessor } from "solid-js";

import { query } from "../api";
import { dispatch } from "../coreCommandGateway";
import type {
  ApplicationChoice,
  DetectedEditorSnapshot,
  FileSource,
  FileToolPurpose,
  FolderTarget,
} from "../generated/api";
import { closeShellDialog } from "./dialog";
import { loadEditorDiagnostics } from "./tools";
import {
  createFileToolController,
  describeFileInformation,
  type FileToolController,
  type FileToolSnapshot,
} from "./fileTools";

export interface FileToolsOverlayProps {
  purpose: FileToolPurpose;
  /**
   * Why this dialog opened instead of the operating system's Properties
   * dialog. Shown, never swallowed: a fallback the reader cannot see would be
   * a silent substitution (system-file-properties).
   */
  reason?: string | null;
  /** Rendered pane identity, read once when the request is captured. */
  source: () => FileSource | null;
  /** A background menu's captured folder; Properties then targets only it. */
  folder?: () => FolderTarget | null;
  /** Called after the controller queues its core capture. */
  onCaptureQueued?: () => void;
  onClose: () => void;
  /** Injected controller (tests / parent). When omitted, builds via factory. */
  controller?: FileToolController;
}

const TITLES: Record<FileToolPurpose, string> = {
  Properties: "Properties",
  OpenWith: "Open With",
};

const HINTS: Record<FileToolPurpose, string> = {
  Properties:
    "Metadata for the chosen files. Fields the system could not answer are marked Unavailable; directories are never traversed.",
  OpenWith:
    "Choose an installed application or executable for the files captured when this dialog opened.",
};

export function FileToolsOverlay(props: FileToolsOverlayProps) {
  const [tick, setTick] = createSignal(0);
  const [executablePath, setExecutablePath] = createSignal("");
  const [detectedEditors, setDetectedEditors] = createSignal<DetectedEditorSnapshot[]>([]);
  const controller =
    props.controller ??
    createFileToolController({
      dispatch,
      query,
      source: props.source,
      folder: props.folder,
      // Every transition, not just the settled one: the loading state exists
      // only between them.
      onChange: () => setTick((n) => n + 1),
    });

  let dialogRef: HTMLDialogElement | undefined;
  let closeButtonRef: HTMLButtonElement | undefined;

  const snap: Accessor<FileToolSnapshot> = createMemo(() => {
    tick();
    return controller.snapshot();
  });

  async function run(operation: () => Promise<void>) {
    try {
      await operation();
    } finally {
      setTick((n) => n + 1);
    }
  }

  onMount(() => {
    dialogRef?.showModal();
    void run(() => controller.open(props.purpose));
    props.onCaptureQueued?.();
    if (props.purpose === "OpenWith") {
      void loadEditorDiagnostics()
        .then((diag) => setDetectedEditors(diag.detected))
        .catch(() => {});
    }
    queueMicrotask(() => closeButtonRef?.focus());
  });

  function requestClose() {
    closeShellDialog(dialogRef);
  }

  function onDialogClose() {
    // Release the core-side request; a window still in flight for it is
    // discarded by the controller rather than reopening this dialog.
    void run(() => controller.close());
    props.onClose();
  }

  function onLaunch(application: ApplicationChoice) {
    void run(() => controller.launch(application));
  }

  function onLaunchExecutable(event: SubmitEvent) {
    event.preventDefault();
    const trimmed = executablePath().trim();
    if (trimmed.length === 0) return;
    onLaunch({ Executable: { path: trimmed } });
  }

  const busyText = () =>
    props.purpose === "Properties" ? "Reading file information…" : "Finding applications…";

  return (
    <dialog
      ref={dialogRef}
      class="shell-overlay file-tools-overlay"
      data-testid="file-tools-overlay"
      data-purpose={props.purpose}
      aria-label={TITLES[props.purpose]}
      onClose={onDialogClose}
    >
      <header class="shell-overlay__header">
        <h2 class="shell-overlay__title">{TITLES[props.purpose]}</h2>
        <p class="shell-overlay__hint">{HINTS[props.purpose]}</p>
        <Show when={props.reason}>
          {(reason) => (
            <p class="shell-overlay__hint" role="status" data-testid="file-tools-reason">
              {reason()}
            </p>
          )}
        </Show>
      </header>

      <div class="shell-overlay__body">
        <Show when={snap().loading}>
          <p class="shell-overlay__loading" data-testid="file-tools-loading">
            {busyText()}
          </p>
        </Show>

        <Show when={snap().error}>
          {(message) => (
            <p class="shell-overlay__error" role="alert" data-testid="file-tools-error">
              {message()}
            </p>
          )}
        </Show>

        <Show when={props.purpose === "OpenWith"}>
          <Show when={snap().applicationsUnavailable}>
            {(reason) => (
              <p class="shell-overlay__hint" data-testid="open-with-unavailable">
                {reason()}
              </p>
            )}
          </Show>
          <ul class="shell-overlay__list" data-testid="open-with-applications">
            <For each={snap().applications}>
              {(application) => (
                <li class="shell-overlay__row">
                  <button
                    type="button"
                    class="shell-overlay__btn"
                    data-testid="open-with-application"
                    data-application-id={application.id}
                    disabled={snap().loading}
                    onClick={() => onLaunch({ Installed: { id: application.id } })}
                  >
                    {application.name}
                  </button>
                </li>
              )}
            </For>
          </ul>
          <Show when={detectedEditors().length > 0}>
            <div class="settings-editor__detected" data-testid="open-with-editors">
              <p class="shell-overlay__hint">Quick edit with an installed editor:</p>
              <div class="settings-editor__chips" role="group" aria-label="Edit with installed editor">
                <For each={detectedEditors()}>
                  {(editor) => (
                    <button
                      type="button"
                      class="settings-editor__chip"
                      title={editor.command}
                      data-testid={`open-with-editor-${editor.id}`}
                      disabled={snap().loading}
                      onClick={() => onLaunch({ Executable: { path: editor.program } })}
                    >
                      {editor.name}
                    </button>
                  )}
                </For>
              </div>
            </div>
          </Show>
          <form class="shell-overlay__form" data-testid="open-with-executable-form" onSubmit={onLaunchExecutable}>
            <label class="shell-overlay__hint" for="open-with-executable-path">
              Or launch with an executable path
            </label>
            <input
              id="open-with-executable-path"
              class="shell-overlay__filter"
              type="text"
              data-testid="open-with-executable-path"
              value={executablePath()}
              onInput={(e) => setExecutablePath(e.currentTarget.value)}
            />
            <button
              type="submit"
              class="shell-overlay__btn"
              data-testid="open-with-executable-launch"
              disabled={snap().loading || executablePath().trim().length === 0}
            >
              Launch
            </button>
          </form>
        </Show>

        <ul class="shell-overlay__list" data-testid="file-tools-rows">
          <For each={snap().rows}>
            {(info) => (
              <li class="shell-overlay__row" data-testid="file-tools-row">
                <span class="shell-overlay__row-title">{info.file.name}</span>
                <Show when={props.purpose === "Properties"}>
                  <dl class="shell-overlay__row-meta">
                    <For each={describeFileInformation(info)}>
                      {(field) => (
                        <div data-testid="file-tools-field" data-field={field.label}>
                          <dt>{field.label}</dt>
                          <dd>{field.value}</dd>
                        </div>
                      )}
                    </For>
                  </dl>
                </Show>
                <Show when={info.errors.length > 0}>
                  <ul class="shell-overlay__row-meta" data-testid="file-tools-row-errors">
                    <For each={info.errors}>{(text) => <li>{text}</li>}</For>
                  </ul>
                </Show>
              </li>
            )}
          </For>
        </ul>

        <Show when={!snap().loading && snap().rows.length === 0 && snap().error == null}>
          <p class="shell-overlay__hint" data-testid="file-tools-empty">
            No files were captured for this request.
          </p>
        </Show>
      </div>

      <div class="shell-overlay__actions">
        <span class="shell-overlay__hint" data-testid="file-tools-progress">
          {snap().processed} of {snap().total} inspected
        </span>
        <button
          ref={closeButtonRef}
          type="button"
          class="shell-overlay__btn shell-overlay__btn--primary"
          data-testid="file-tools-close"
          onClick={requestClose}
        >
          Close
        </button>
      </div>
    </dialog>
  );
}
