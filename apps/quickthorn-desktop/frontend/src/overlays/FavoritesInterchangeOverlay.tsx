import { createSignal, For, onCleanup, onMount, Show } from "solid-js";
import type { FavoritesManagerController } from "./favoritesManager";
import type { FavoritePlaceTarget, FavoritesExportFormat, FavoritesImportPlace, FavoritesImportSource, FavoritesImportStatus } from "../generated/api";
import { trapTabFocus } from "./focusTrap";
import { closeShellDialog } from "./dialog";

export function FavoritesInterchangeOverlay(props: { mode: "import" | "export"; manager: FavoritesManagerController; onClose: () => void }) {
  const [tick, setTick] = createSignal(0);
  const controller = props.manager.interchange(props.mode, () => setTick(n => n + 1));
  const state = () => { tick(); return controller.snapshot(); };
  let dialog: HTMLDialogElement | undefined, first: HTMLSelectElement | undefined;
  onMount(() => { dialog?.showModal(); first?.focus(); void controller.initialize(); });
  onCleanup(() => controller.dispose());
  const close = () => { controller.dispose(); closeShellDialog(dialog); };
  function keys(event: KeyboardEvent) {
    event.stopPropagation();
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "Escape") { event.preventDefault(); close(); } else trapTabFocus(dialog, event);
  }
  return <dialog ref={dialog} class="shell-overlay favorites-interchange" data-testid="favorites-interchange" aria-labelledby="favorites-interchange-title"
    onKeyDown={keys} onClose={props.onClose} onCancel={event => { event.preventDefault(); close(); }}>
    <header class="shell-overlay__header"><h2 class="shell-overlay__title" id="favorites-interchange-title">{props.mode === "import" ? "Import favorites" : "Export favorites"}</h2>
      <p class="shell-overlay__hint">{props.mode === "import" ? "Review a source before adding any favorites." : "Save a portable copy or share folders as GTK bookmarks."}</p></header>
    <div class="favorites-interchange__body">
      <Show when={props.mode === "import"}>
      <form onSubmit={event => { event.preventDefault(); void controller.preview(); }}>
        <fieldset class="favorites-manager__fields" disabled={state().busy}>
          <label>Source<select ref={first} aria-label="Import source" value={state().source} onChange={event => controller.source(event.currentTarget.value as FavoritesImportSource)}>
            <For each={state().sources}>{source => <option value={source.id}>{source.label}</option>}</For>
          </select></label>
          <Show when={state().source !== "explorer"}>
            <label>Source file<input aria-label="Source file" value={state().path} aria-invalid={state().errorField === "path"} aria-describedby={state().errorField === "path" ? "favorites-interchange-error" : "favorites-source-help"}
              onInput={event => controller.path(event.currentTarget.value)} /></label>
            <p class="favorites-manager__help" id="favorites-source-help">Enter the full native file path. Completion lists local parent folders.</p>
            <div class="favorites-interchange__actions"><button type="button" class="shell-overlay__btn" onClick={() => void controller.useSelected()}>Use selected file</button>
              <button type="button" class="shell-overlay__btn" disabled={!state().path} onClick={() => void controller.complete()}>Complete parent folder</button></div>
            <Show when={state().completion}><ul class="favorites-interchange__completions" aria-label="Local parent folders">
              <For each={state().completion?.rows ?? []}>{(row, index) => <li><button type="button" class="favorites-picker__link" onClick={() => void controller.useCompletion(index())}>{row.destination.path}</button></li>}</For>
              <Show when={!state().completion?.rows.length}><li class="favorites-manager__help">{state().completion?.status === "pending" ? "Finding folders…" : "No matching parent folders. Enter the full file path."}</li></Show>
              <Show when={state().completion?.incomplete}><li class="favorites-manager__help">More folders exist. Type more of the path to narrow the list.</li></Show>
            </ul></Show>
          </Show>
          <Show when={state().needsEncoding}><label>Source encoding<input aria-label="Source encoding" value={state().encoding} placeholder="utf-8 or codepage:1250"
            aria-invalid={state().errorField === "encoding"} onInput={event => controller.encoding(event.currentTarget.value)} /></label></Show>
          <For each={state().variableNames}>{name => <label>Value for {name}<input aria-label={"Value for " + name} value={state().variables[name] ?? ""} onInput={event => controller.variable(name, event.currentTarget.value)} /></label>}</For>
          <button type="submit" class="shell-overlay__btn shell-overlay__btn--primary" disabled={state().source !== "explorer" && !state().path}>Preview import</button>
        </fieldset>
      </form>
      <Show when={state().busy}><p role="status">Working…</p></Show>
      <Show when={state().page?.state === "ready" && !state().imported}>
        <section class="favorites-interchange__preview" aria-label="Import preview">
          <h3>Review candidates</h3>
          <p class="favorites-manager__help">Only available candidates can be selected. Choices are kept across pages.</p>
          <dl class="favorites-interchange__counts"><For each={Object.entries(state().page?.counts ?? {})}>{([status, count]) => <div><dt>{statusLabel(status)}</dt><dd>{count}</dd></div>}</For></dl>
          <Show when={Object.keys(state().page?.note_counts ?? {}).length}><details><summary>Source notes</summary><ul>
            <For each={Object.entries(state().page?.note_counts ?? {})}>{([note, count]) => <li>{words(note)}: {count}</li>}</For>
          </ul></details></Show>
          <Show when={state().page?.limits_exceeded}><p class="shell-overlay__error">Some candidates exceed import limits. Review the unavailable rows before continuing.</p></Show>
          <label class="favorites-interchange__status">Show status<select aria-label="Candidate status" value={state().status ?? ""} disabled={state().busy} onChange={event => void controller.page(0, event.currentTarget.value as FavoritesImportStatus || null)}>
            <option value="">All statuses</option><For each={Object.keys(state().page?.counts ?? {})}>{status => <option value={status}>{statusLabel(status)}</option>}</For>
          </select></label>
          <div class="favorites-interchange__candidates">
            <For each={Object.keys(state().page?.counts ?? {}).filter(status => state().page?.candidates.some(row => row.status === status))}>{status => <section aria-label={statusLabel(status)}>
              <h4>{statusLabel(status)}</h4><ul><For each={state().page?.candidates.filter(row => row.status === status) ?? []}>{row => <li data-candidate-id={row.id}>
                <div class="favorites-interchange__identity"><Show when={row.selectable} fallback={<strong>{row.label}</strong>}>
                  <label><input type="checkbox" aria-label={"Import " + row.label} checked={(tick(), controller.selected(row))} disabled={state().busy} onChange={event => controller.select(row.id, event.currentTarget.checked)} /><strong>{row.label}</strong></label>
                </Show><span>{row.group || "Ungrouped"}</span><Show when={row.quick_key}><span>Alt+{row.quick_key}</span></Show></div>
                <p class="favorites-interchange__target">{placeText(row.place)}</p>
                <Show when={row.reason}><p class="favorites-manager__help">{words(row.reason!)}</p></Show>
                <Show when={row.matching_connection_count}><p class="favorites-manager__help">{row.matching_connection_count} matching connections. Choose an unambiguous saved connection before importing this target.</p></Show>
                <For each={row.notes}>{note => <p class="favorites-manager__help">{words(note.kind)}{note.detail ? ": " + note.detail : ""}</p>}</For>
              </li>}</For></ul>
            </section>}</For>
            <Show when={!state().page?.total}><p class="favorites-manager__help">No candidates in this status.</p></Show>
          </div>
          <div class="favorites-interchange__actions favorites-interchange__paging"><button type="button" class="shell-overlay__btn" disabled={state().busy || !state().page?.offset} onClick={() => void controller.page(Math.max(0, state().page!.offset - 50))}>Previous candidates</button>
            <span>{state().page?.total ? state().page!.offset + 1 : 0}–{(state().page?.offset ?? 0) + (state().page?.candidates.length ?? 0)} of {state().page?.total}</span>
            <button type="button" class="shell-overlay__btn" disabled={state().busy || state().page!.offset + state().page!.candidates.length >= state().page!.total} onClick={() => void controller.page(state().page!.offset + 50)}>Next candidates</button></div>
        </section>
      </Show>
      <Show when={state().notice}><p class="favorites-picker__feedback" role="status">{state().notice}</p></Show>
      <Show when={state().imported?.undo_token}><button type="button" class="favorites-picker__link" disabled={state().busy} onClick={() => void controller.undo()}>Undo import</button></Show>
      </Show>
      <Show when={props.mode === "export"}>
        <form onSubmit={event => { event.preventDefault(); void controller.export(); }}>
          <fieldset class="favorites-manager__fields" disabled={state().busy || state().overwrite}>
            <label>Format<select ref={first} aria-label="Export format" value={state().format} onChange={event => controller.format(event.currentTarget.value as FavoritesExportFormat)}>
              <option value="quickthorn">Quickthorn portable favorites</option><option value="gtk">GTK bookmarks</option>
            </select></label>
            <label>Destination file<input aria-label="Export destination" value={state().path} aria-invalid={state().errorField === "path"} aria-describedby={state().error ? "favorites-interchange-error" : undefined} onInput={event => controller.path(event.currentTarget.value)} /></label>
            <button type="submit" class="shell-overlay__btn shell-overlay__btn--primary" disabled={!state().path}>Export favorites</button>
          </fieldset>
        </form>
        <Show when={state().overwrite}><div class="favorites-manager__discard" role="group" aria-label="Confirm export overwrite">
          <p>Replace existing file?</p><p class="favorites-interchange__target">{state().path}</p>
          <div class="favorites-interchange__actions"><button type="button" class="shell-overlay__btn shell-overlay__btn--primary" disabled={state().busy} onClick={() => void controller.export(true)}>Replace file</button>
            <button type="button" class="shell-overlay__btn" onClick={() => controller.cancelOverwrite()}>Keep existing file</button></div>
        </div></Show>
        <Show when={state().busy}><p role="status">Exporting…</p></Show>
        <Show when={state().notice}><p class="favorites-picker__feedback" role="status">{state().notice}</p></Show>
        <Show when={state().exported}><div aria-label="Export dropped details"><h3>Not included</h3>
          <Show when={Object.values(state().exported!.dropped).some(n => n > 0)} fallback={<p class="favorites-manager__help">Nothing was dropped.</p>}>
            <ul><For each={Object.entries(state().exported!.dropped).filter(([, n]) => n > 0)}>{([key, count]) => <li>{DROP_LABELS[key]}: {count}</li>}</For></ul>
          </Show>
        </div></Show>
      </Show>
    </div>
    <footer class="shell-overlay__actions">
      <Show when={state().error}><p id="favorites-interchange-error" class="shell-overlay__error" role="alert">{state().error}</p></Show>
      <button type="button" class="shell-overlay__btn" onClick={close}>Close</button>
      <Show when={props.mode === "import" && state().page?.state === "ready" && !state().imported}>
        <button type="button" class="shell-overlay__btn shell-overlay__btn--primary" disabled={state().busy} aria-describedby={state().error ? "favorites-interchange-error" : undefined} onClick={() => void controller.apply()}>Import selected</button>
      </Show>
    </footer>
  </dialog>;
}

const words = (text: string) => text.replaceAll("_", " ");
const DROP_LABELS: Record<string, string> = { aliases: "Aliases", dynamic_targets: "Dynamic targets", groups: "Groups", pairs: "Pairs", quick_keys: "Quick keys", unresolved: "Unresolved targets" };
const STATUS_LABELS: Record<FavoritesImportStatus, string> = { new: "New", already_saved: "Already saved", duplicate_in_source: "Duplicate in source", unsupported: "Unsupported", remote_without_connection: "Needs saved connection", ambiguous_connection: "Ambiguous connection", unresolved_variable: "Unresolved variables", skipped_command: "Skipped command", over_limit: "Over limit" };
function statusLabel(status: string): string { return STATUS_LABELS[status as FavoritesImportStatus] ?? words(status); }
function targetText(target: FavoritePlaceTarget): string {
  switch (target.kind) {
    case "local": return "/" + target.segments.map(s => s.kind === "text" ? s.value : "[native " + s.encoding + "]").join("/");
    case "saved_connection": return "Saved connection /" + target.relative_path;
    case "template": case "remote_template": return target.template;
    case "unresolved_legacy": return target.path;
  }
}
function placeText(place: FavoritesImportPlace | null | undefined): string {
  return !place ? "No importable target" : place.kind === "pair" ? "Left: " + targetText(place.left) + " · Right: " + targetText(place.right) : targetText(place.target);
}
