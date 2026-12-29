import { createSignal, For, onMount, Show } from "solid-js";
import type { LinkOptions, LinkKind } from "../generated/api";
import { trapTabFocus } from "../overlays/focusTrap";
import { displayPath } from "../nativePath";
import { OperationHeader, OperationPath, useOperationDialog } from "./OperationDialog";

const kinds = ["symlink", "hardlink", "junction"] as const;
const labels = { symlink: "Symbolic link", hardlink: "Hard link", junction: "Junction" };

export function LinkPrompt(props: {
  initialKind?: LinkKind;
  load: () => Promise<LinkOptions>;
  submit: (args: Record<string, string>) => Promise<void>;
  cancel: () => void;
}) {
  const [options, setOptions] = createSignal<LinkOptions>();
  const [kind, setKind] = createSignal<LinkKind>("symlink");
  const [relative, setRelative] = createSignal(false);
  const [name, setName] = createSignal("");
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const target = () => displayPath(options()?.absolute ?? options()?.name ?? "");
  const leaf = () => Math.max(target().lastIndexOf("/"), target().lastIndexOf("\\")) + 1;
  let dialog!: HTMLDialogElement;
  const cancel = () => { if (!busy()) props.cancel(); };
  useOperationDialog(() => dialog, cancel);

  onMount(async () => {
    dialog.focus();
    try {
      const result = await props.load();
      setKind(props.initialKind ?? result.preferred);
      setName(result.name ?? "");
      setOptions(result);
      const field = dialog.querySelector<HTMLInputElement>(".name-prompt__input");
      if (field) { field.focus(); field.select(); }
      else dialog.querySelector<HTMLInputElement>("input:checked:not(:disabled)")?.focus();
    } catch (e) { setError(String(e)); }
  });

  const enabled = () => {
    const data = options();
    return data && !busy() && data[kind()].status === "available"
      && (data.count !== 1 || name().trim().length > 0);
  };
  async function submit() {
    if (!enabled()) return;
    setBusy(true);
    try {
      const args: Record<string, string> = { kind: kind() };
      if (options()?.count === 1) args.name = name();
      if (kind() === "symlink") args.target_form = relative() ? "relative" : "absolute";
      await props.submit(args);
    } catch (e) { setError(String(e)); }
    finally {
      setBusy(false);
      if (dialog.open && !dialog.contains(document.activeElement)) dialog.focus();
    }
  }
  return <dialog class="operation-form" aria-label="Create link" ref={dialog}
    onKeyDown={e => {
      e.stopPropagation();
      if (e.isComposing || e.keyCode === 229) return;
      if (e.key === "Escape") { e.preventDefault(); cancel(); }
      trapTabFocus(dialog, e);
    }}>
    <form class="name-prompt" onSubmit={e => { e.preventDefault(); void submit(); }}>
      <OperationHeader icon="symlink" title="Create link">
        <Show when={options()}>{data => <span>{data().count} {data().count === 1 ? "target" : "targets"} selected</span>}</Show>
      </OperationHeader>
      <Show when={options()} fallback={!error() && <p role="status">Checking...</p>}>{data => <>
        <Show when={data().count === 1}>
          <div class="operation-path"><span>Points to</span>
            <bdi>{target().slice(0, leaf())}<strong>{target().slice(leaf())}</strong></bdi>
          </div>
        </Show>
        <fieldset class="operation-kinds" disabled={busy()}>
          <legend>Link type</legend>
          <div>
            <For each={kinds}>{key =>
              <label><input type="radio" name="kind" checked={key === kind()}
                disabled={data()[key].status !== "available"} onChange={() => { setKind(key); setError(""); }} />
                {labels[key]}
              </label>}
            </For>
          </div>
          <For each={kinds}>{key => {
            const availability = data()[key];
            if (availability.status === "available") return null;
            return <p class="name-prompt__label">{labels[key]} — {availability.status === "unavailable"
              ? availability.reason : `${availability.incompatible_count} incompatible, change the selection`}</p>;
          }}</For>
        </fieldset>
        <Show when={data().count === 1}>
          <label class="name-prompt__field">Link name
            <input class="name-prompt__input" disabled={busy()} autocomplete="off" spellcheck={false}
              value={name()} onInput={e => { setName(e.currentTarget.value); setError(""); }} />
          </label>
        </Show>
        <OperationPath label={data().count === 1 ? "New link" : "Create in"} folder={data().destination} name={name()} />
        <Show when={kind() === "symlink"}>
          <label class="name-prompt__toggle"><input type="checkbox" checked={relative()} disabled={busy() || (data().count === 1 && !data().relative)}
            onChange={e => setRelative(e.currentTarget.checked)} />Store a relative target</label>
          <Show when={data().count === 1 && relative()}>
            <div class="operation-path"><span>Stored as</span><bdi>{data().relative}</bdi></div>
          </Show>
        </Show>
      </>}</Show>
      <Show when={error()}><p role="alert">{error()}</p></Show>
      <div class="name-prompt__actions">
        <button type="button" class="name-prompt__btn" disabled={busy()} onClick={cancel}>Cancel</button>
        <button class="name-prompt__btn name-prompt__btn--primary" disabled={!enabled()}>
          Create {kind() === "junction" ? "junction" : "link"}{(options()?.count ?? 0) > 1 ? "s" : ""}
        </button>
      </div>
    </form>
  </dialog>;
}
