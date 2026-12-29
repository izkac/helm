import { onCleanup, onMount, Show, type JSX } from "solid-js";
import type { PhosphorIconName } from "../icons/phosphor";
import { displayPath } from "../nativePath";
import { Glyph } from "../overlays/Glyph";
import "../styles/operations.css";

/** Register before the prompt's initial focus handler so the field is visible. */
export function useOperationDialog(element: () => HTMLDialogElement, cancel: () => void) {
  onMount(() => {
    const dialog = element();
    function dismiss(event: Event) {
      event.preventDefault();
      cancel();
    }
    dialog.addEventListener("cancel", dismiss);
    if (typeof dialog.showModal === "function") dialog.showModal();
    else dialog.open = true;
    onCleanup(() => {
      dialog.removeEventListener("cancel", dismiss);
      if (dialog.open) dialog.close?.();
    });
  });
}

export function OperationHeader(props: { icon: PhosphorIconName; title: string; children?: JSX.Element }) {
  return <header class="name-prompt__header">
    <h2 class="name-prompt__title"><Glyph class="operation-icon" name={props.icon} />{props.title}</h2>
    {props.children}
  </header>;
}

export function OperationPath(props: { label: string; folder: string | null; name?: string; testId?: string }) {
  const prefix = () => {
    if (!props.folder) return "Other pane";
    const folder = displayPath(props.folder);
    if (!props.name || /[\\/]$/.test(folder)) return folder;
    return folder + (/^(?:[a-z]:\\|\\\\)/i.test(folder) ? "\\" : "/");
  };
  return <div class="operation-path" data-testid={props.testId}>
    <span>{props.label}</span>
    <bdi>{prefix()}<Show when={props.name && props.folder}><strong>{props.name}</strong></Show></bdi>
  </div>;
}

export interface ArchiveSource {
  folder: string | null;
  name?: string;
  count: number;
  fromCursor: boolean;
}

export function ArchiveContext(props: { source: ArchiveSource }) {
  const summary = () => {
    const { name, count } = props.source;
    if (name) return name;
    if (!count) return "Current selection";
    return count === 1 ? "1 selected item" : count + " selected items";
  };
  return <div class="operation-path">
    <span>Source</span>
    <div><strong>{summary()}</strong>
      <Show when={props.source.folder}>{path => <bdi>{displayPath(path())}</bdi>}</Show>
    </div>
  </div>;
}
