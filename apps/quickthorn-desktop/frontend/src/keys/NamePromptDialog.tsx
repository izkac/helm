/**
 * Minimal modal that collects a non-empty name for mkdir / rename.
 * Esc / Cancel → onCancel (no Execute). Confirm / Enter → onConfirm(name).
 */
import { OperationHeader, useOperationDialog, OperationPath } from "./OperationDialog";
import { displayPath } from "../nativePath";
import { createSignal, For, onMount, Show } from "solid-js";
import type { FavoritePathSegment, FavoriteTarget, MissingFolderCreationResult, MissingFolderPlan } from "../generated/api";
import { trapTabFocus } from "../overlays/focusTrap";
import { resolvedDestination } from "../overlays/dynamicTarget";

import { namePromptTitle } from "./namePrompt";

export interface NamePromptProps {
  commandId: string;
  destination?: string | null;
  onConfirm: (name: string, openInEditor?: boolean) => void;
  onCancel: () => void;
  /** Default state for the `file.create` "Open in editor" toggle. */
  initialOpenInEditor?: boolean;
  /** Why `name` cannot be confirmed, shown inline; the dialog stays open. */
  validate?: (name: string) => string | null;
  missing?: { plan: MissingFolderPlan; submitted: boolean; result?: MissingFolderCreationResult; error?: string; onOperations?: (job?: number) => void };
}

/** Presentation only. Native segments stay tagged; never turn this label into a target. */
function Segment(props: { segment: FavoritePathSegment }) {
  return <>{props.segment.kind === "text" ? props.segment.value : `[${props.segment.encoding}: ${props.segment.hex}]`}</>;
}
function ParentTarget(props: { target: FavoriteTarget }) {
  return <Show when={props.target.kind === "local" ? props.target.segments : null} fallback={<span>See the retained target</span>}>
    {segments => <span>/<For each={segments()}>{(segment, index) => <>{index() ? "/" : ""}<Segment segment={segment} /></>}</For></span>}
  </Show>;
}

export function NamePrompt(props: NamePromptProps) {
  const [value, setValue] = createSignal("");
  const [openInEditor, setOpenInEditor] = createSignal(Boolean(props.initialOpenInEditor));
  const [problem, setProblem] = createSignal<string | null>(null);
  let inputRef: HTMLInputElement | undefined;
  let container!: HTMLDialogElement;
  useOperationDialog(() => container, () => props.onCancel());
  let cancelRef: HTMLButtonElement | undefined;

  onMount(() => {
    inputRef?.focus();
    inputRef?.select();
    if (props.missing) cancelRef?.focus();
  });

  function submit() {
    if (props.missing) { if (!props.missing.submitted) props.onConfirm(""); return; }
    const name = value().trim();
    if (name.length === 0) {
      return;
    }
    const refusal = props.validate?.(name) ?? null;
    if (refusal != null) {
      setProblem(refusal);
      inputRef?.focus();
      return;
    }
    if (props.commandId === "file.create") {
      props.onConfirm(name, openInEditor());
      return;
    }
    props.onConfirm(name);
  }

  function onKeyDown(event: KeyboardEvent) {
    event.stopPropagation();
    if (event.isComposing || event.keyCode === 229) return;
    trapTabFocus(container, event);
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      props.onCancel();
      return;
    }
    if (event.key === "Enter" && !props.missing && !(event.target instanceof HTMLButtonElement)) {
      event.preventDefault();
      event.stopPropagation();
      submit();
    }
  }

  return (
    <dialog
      ref={container}
      class="name-prompt name-prompt--compact"
      role="dialog"
      aria-modal="true"
      aria-label={props.missing ? "New folder" : namePromptTitle(props.commandId)}
      onKeyDown={onKeyDown}
    >
      <OperationHeader icon={props.commandId === "file.create" ? "file" : "folderPlus"} title={props.missing ? "New folder" : namePromptTitle(props.commandId)} />
      <Show when={props.missing} fallback={<>
        <Show when={props.destination}>{folder => <OperationPath label="In folder" folder={folder()} />}</Show>
        <label class="name-prompt__field">
          <span class="name-prompt__label">Name</span>
          <input
            ref={inputRef}
            class="name-prompt__input"
            type="text"
            value={value()}
            onInput={(e) => {
              setValue(e.currentTarget.value);
              setProblem(null);
            }}
            aria-invalid={problem() != null}
            aria-describedby={problem() != null ? "name-prompt-problem" : undefined}
            autocomplete="off"
            spellcheck={false}
          />
          <Show when={problem()}>
            {(text) => (
              <span id="name-prompt-problem" class="name-prompt__error" role="alert" data-testid="name-prompt-error">
                {text()}
              </span>
            )}
          </Show>
        </label>
        <Show when={props.commandId === "file.create"}>
          <label class="name-prompt__toggle">
            <input
              type="checkbox"
              data-testid="name-prompt-open-in-editor"
              checked={openInEditor()}
              onChange={(e) => setOpenInEditor(e.currentTarget.checked)}
            />
            <span>Open in editor</span>
          </label>
        </Show></>}>{missing => <div class="name-prompt__missing">
        <p>Full path: <span>{displayPath(missing().plan.resolved.path)}</span></p>
        <p>Existing parent: <Show when={missing().plan.existing_ancestor}>{parent => <ParentTarget target={parent()} />}</Show></p>
        <p>Folders to create, in order:</p><ol><For each={missing().plan.missing}>{segment => <li><Segment segment={segment} /></li>}</For></ol>
        <Show when={missing().submitted}><p role="status">{missing().result ? `Creation ${missing().result!.status}` : missing().error ? "Creation refused" : "Submitting creation…"}
          <Show when={missing().result?.current_job != null}> · Operation {missing().result?.current_job}</Show></p>
          <Show when={missing().result?.created.length}><p>Created folders:</p><ol><For each={missing().result?.created}>{created => <li><Segment segment={created.segment} /> · Operation {created.job}</li>}</For></ol></Show>
          <Show when={missing().result?.status === "resolution_changed"}><p role="alert">The target changed. Close this form and activate the favorite again to review a fresh plan.
            <Show when={resolvedDestination(missing().result?.resolution)}>{destination => <> New target: {displayPath(destination().path)}</>}</Show></p></Show>
          <p>Completed operations keep their normal queue and Undo status.</p>
          <button type="button" class="name-prompt__btn" onClick={() => missing().onOperations?.(missing().result?.current_job ?? missing().result?.created.at(-1)?.job)}>{!missing().error && (!missing().result || missing().result!.status === "pending") ? "Stop and view operations" : "View operations"}</button>
        </Show>
        <Show when={missing().result?.error?.reason || missing().error}>{error => <p role="alert">{error()}</p>}</Show>
      </div>}</Show>
      <div class="name-prompt__actions">
        <button ref={cancelRef} type="button" class="name-prompt__btn" onClick={() => props.onCancel()}>
          {props.missing?.submitted ? (!props.missing.result || props.missing.result.status === "pending") && !props.missing.error ? "Cancel creation" : "Close" : "Cancel"}
        </button>
        <button
          type="button"
          class="name-prompt__btn name-prompt__btn--primary"
          onClick={() => submit()}
          disabled={props.missing?.submitted}
        >
          {props.missing ? "Confirm" : props.commandId === "file.create" ? "Create file" : props.commandId === "file.mkdir" ? "Create folder" : "OK"}
        </button>
      </div>
    </dialog>
  );
}
