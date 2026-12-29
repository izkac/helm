import { createEffect, createSignal, createUniqueId, For, Show } from "solid-js";
import type { Command, FolderTreeLayout } from "../generated/api";
import { FOLDER_TREE_CHOICES, FOLDER_TREE_HELP, FOLDER_TREE_LABEL } from "./folderTreeSetting";

export function FolderTreeSettingRow(props: {
  value: FolderTreeLayout;
  dispatch: (command: Command) => Promise<unknown>;
  onSaved?: (value: FolderTreeLayout) => void;
}) {
  const [saved, setSaved] = createSignal(props.value);
  const [draft, setDraft] = createSignal(props.value);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string>();
  const id = createUniqueId();
  const help = `${id}-help`;

  createEffect(() => {
    setSaved(props.value);
    setDraft(props.value);
    setError(undefined);
  });

  async function save(layout: FolderTreeLayout) {
    if (busy()) return;
    setBusy(true);
    setDraft(layout);
    setError(undefined);
    try {
      await props.dispatch({ SetFolderTreeLayout: { layout } });
      setSaved(layout);
      props.onSaved?.(layout);
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setBusy(false);
    }
  }

  return (
    <fieldset class="folder-tree-setting" aria-describedby={help} aria-busy={busy()}>
      <legend class="appearance-choice__label">{FOLDER_TREE_LABEL}</legend>
      <p class="appearance-choice__help" id={help}>{FOLDER_TREE_HELP}</p>
      <div class="folder-tree-setting__body">
        <div class="folder-tree-setting__choices">
          <For each={FOLDER_TREE_CHOICES}>{choice => (
            <label>
              <input type="radio" name={id} value={choice.value} checked={draft() === choice.value}
                aria-disabled={busy()} data-setting-id={draft() === choice.value ? "ui.folder_tree" : undefined}
                onClick={event => { if (busy()) event.preventDefault(); }}
                onChange={() => void save(choice.value)} />
              {choice.label}
            </label>
          )}</For>
          <button type="button" class="shell-overlay__btn settings-reset-btn" aria-label="Reset Folder tree to default"
            disabled={busy() || (saved() === "off" && draft() === "off")} onClick={() => void save("off")}>
            Reset to default
          </button>
        </div>
        <div class="folder-tree-setting__example" aria-hidden="true">
          <span>Layout preview</span>
          <div class="folder-tree-layout" data-testid="folder-tree-layout-preview">
            <Show when={draft() !== "off"}><LayoutMiniature tree /></Show>
            <LayoutMiniature active />
            <Show when={draft() === "per_pane"}><LayoutMiniature tree /></Show>
            <LayoutMiniature />
          </div>
        </div>
      </div>
      <Show when={error()}>{message => (
        <p class="shell-overlay__error" role="alert">
          {message()}{" "}
          <button type="button" class="shell-overlay__btn" onClick={() => void save(draft())}>Try again</button>
        </p>
      )}</Show>
    </fieldset>
  );
}

function LayoutMiniature(props: { tree?: boolean; active?: boolean }) {
  return <div class={props.tree ? "folder-tree-layout__tree" : "folder-tree-layout__pane"}
    classList={{ "folder-tree-layout__pane--active": props.active }}><i /><i /><i /></div>;
}
