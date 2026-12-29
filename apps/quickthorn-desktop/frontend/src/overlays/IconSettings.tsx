import { createEffect, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import type { AppearanceSectionProps } from "./AppearanceSection";
import { query } from "../api";
import { dispatch } from "../coreCommandGateway";
import type { IconSet } from "../generated/api";
import { FileArtwork } from "../icons/FileArtwork";
import { ToolbarArtwork } from "../icons/ToolbarArtwork";
import {
  applyIcons, iconDefaults, iconOptions, MAX_PACK_BYTES, parsePack, roleColors, setNames,
  type FileRole, type IconOptions,
} from "../icons/iconSets";
import { createFileTypeIcons, fileTypeKey, themedArt, type FileTypeArt } from "../panel/fileTypeIcons";
import "../styles/iconSettings.css";

const builtins: IconSet[] = ["outline", "linea", "offset", "prism", "solid", "system"];
const samples = ([
  ["folder", "Projects"], ["image", "Coast.png"], ["pdf", "Report.pdf"], ["archive", "Backup.zip"],
  ["code", "index.ts"], ["audio", "Signal.wav"], ["video", "Clip.mp4"],
] as const).map(([role, name]) => ({ role, name, is_dir: role === "folder", is_symlink: false }));
const tools = ["arrowLeft", "dir", "star", "eye", "magnifyingGlass", "wrench", "gear"] as const;

async function readIcons() {
  const result = await query("Settings");
  if (!("Settings" in result)) throw new Error("Could not read icon settings. Reopen Appearance to try again.");
  return iconOptions(result.Settings.ui);
}

async function persistIcons(changes: Partial<IconOptions>) {
  await dispatch({ UpdateSettings: changes });
  const persisted = await readIcons();
  applyIcons(persisted);
  return persisted;
}

export function IconSettings(props: Pick<AppearanceSectionProps, "trackWrite">) {
  const persist = props.trackWrite ? props.trackWrite(persistIcons) : persistIcons;
  const [saved, setSaved] = createSignal(iconDefaults);
  const [draft, setDraft] = createSignal(iconDefaults);
  const [ready, setReady] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const [notice, setNotice] = createSignal("");
  const [art, setArt] = createSignal<ReadonlyMap<string, FileTypeArt>>(new Map());
  const sampleIcons = createFileTypeIcons({ publish: setArt });
  const keys = Object.keys(iconDefaults) as (keyof IconOptions)[];
  const changed = () => keys.some(key => draft()[key] !== saved()[key]);
  const roles = () => Object.keys(draft().icon_pack) as FileRole[];
  const fail = (err: unknown) => setError(err instanceof Error ? err.message : String(err));
  const update = (patch: Partial<IconOptions>) => {
    setError(""); setNotice("");
    setDraft(old => ({ ...old, ...patch }));
  };
  onMount(() => {
    void readIcons().then(value => {
      setSaved(value); setDraft(value); setReady(true);
    }).catch(fail);
  });
  createEffect(() => sampleIcons.setWindow("preview", draft().file_icon_set === "system" ? samples : []));
  onCleanup(() => sampleIcons.dispose());

  async function save() {
    if (busy() || !changed()) return;
    setBusy(true); setError(""); setNotice("");
    try {
      const changes = Object.fromEntries(keys.filter(key => draft()[key] !== saved()[key]).map(key => [key, draft()[key]]));
      const value = await persist(changes);
      setSaved(value); setDraft(value);
      setNotice("Icons saved");
    } catch (err) { fail(err); }
    finally { setBusy(false); }
  }

  async function importPack(input: HTMLInputElement) {
    const file = input.files?.[0];
    input.value = "";
    if (!file) return;
    setBusy(true); setNotice("");
    try {
      if (file.size > MAX_PACK_BYTES) throw new Error("Choose an icon pack of 32 KB or less.");
      update({ icon_pack: parsePack(await file.text()), file_icon_set: "imported" });
    } catch (err) { fail(err); }
    finally { setBusy(false); }
  }

  let input!: HTMLInputElement;
  return (
    <section class="icon-settings" aria-label="Icon sets">
      <fieldset disabled={!ready() || busy()}>
        <legend class="appearance-choice__label">Icon sets</legend>
        <p class="appearance-choice__help">Preview your choices here. Apply icons to update both panes and the toolbar.</p>
        <div class="icon-settings__sets">
          <label>Files and folders
            <select data-setting-id="appearance.icon-sets" aria-label="Files and folders" value={draft().file_icon_set}
              onChange={e => update({ file_icon_set: e.currentTarget.value as IconSet })}>
              <For each={builtins}>{set => <option value={set}>{setNames[set]}</option>}</For>
              <Show when={roles().length}><option value="imported" selected={draft().file_icon_set === "imported"}>Imported</option></Show>
            </select>
          </label>
          <label>Toolbar
            <select aria-label="Toolbar icons" value={draft().toolbar_icon_set}
              onChange={e => update({ toolbar_icon_set: e.currentTarget.value as IconSet })}>
              <For each={builtins}>{set => <option value={set}>{setNames[set]}</option>}</For>
            </select>
          </label>
        </div>
        <div class="icon-settings__preview" aria-label="Icon preview">
          <div class="icon-settings__tools">
            <For each={tools}>{name => <ToolbarArtwork name={name} set={draft().toolbar_icon_set} />}</For>
          </div>
          <div class="icon-settings__files">
            <For each={samples}>{sample => {
              const native = () => draft().file_icon_set === "system" && !(sample.is_dir && draft().folder_color)
                ? themedArt(art().get(fileTypeKey(sample))) : undefined;
              return <span title={sample.name}>
                <Show when={native()}
                  fallback={<FileArtwork role={sample.role} options={draft()} large class="icon-settings__art" />}>
                  {src => <img src={src()} alt="" />}
                </Show>
              </span>;
            }}</For>
          </div>
        </div>
        <Show when={draft().toolbar_icon_set === "system" || draft().file_icon_set === "system"}>
          <p class="appearance-choice__help">System uses your computer's file icons and Quickthorn's original toolbar symbols.</p>
        </Show>
        <div class="icon-settings__line">
          <label for="folder-color">Folder color</label>
          <input type="color" id="folder-color" title="Choose a folder color" value={draft().folder_color || "#e9a735"}
            onInput={e => update({ folder_color: e.currentTarget.value })}/>
          <button type="button" class="shell-overlay__btn" disabled={!draft().folder_color}
            onClick={() => update({ folder_color: "" })}>Use set color</button>
        </div>
        <p class="appearance-choice__help">{draft().folder_color ? draft().folder_color.toUpperCase() + " applies to all folders, replacing native folder artwork." : "Using the set color. Pick a color to override all folder icons."}</p>
        <label class="icon-settings__line">
          <input type="checkbox" class="settings-switch" checked={draft().native_app_icons}
            onChange={e => update({ native_app_icons: e.currentTarget.checked })}/>
          Keep native application icons
        </label>
        <p class="appearance-choice__help">Show embedded icons for supported local apps and shortcuts in file lists.</p>
        <details>
          <summary>Import a file icon pack</summary>
          <p class="appearance-choice__help">Choose a JSON file up to 32 KB. Each path uses a 64 by 64 canvas. Missing icons use Outline. Applying replaces the previous pack.</p>
          <code>{'{"folder":"M 6 14 H 26 L 34 22 H 58 V 52 H 6 Z"}'}</code>
          <p class="appearance-choice__help">Supported roles include {Object.keys(roleColors).join(", ")}.</p>
          <input type="file" accept=".json,application/json" hidden ref={input} onChange={e => void importPack(e.currentTarget)} />
          <div class="icon-settings__line">
            <button type="button" class="shell-overlay__btn" onClick={() => input.click()}>Choose JSON file</button>
            <Show when={roles().length}>
              <button type="button" class="shell-overlay__btn" onClick={() => update({
                icon_pack: {}, file_icon_set: draft().file_icon_set === "imported" ? "outline" : draft().file_icon_set,
              })}>Remove pack</button>
            </Show>
          </div>
          <Show when={roles().length}>
            <div class="icon-settings__imported">
              <For each={roles()}>{role => <span title={role}>
                <FileArtwork role={role} options={{ ...draft(), file_icon_set: "imported" }} large class="icon-settings__art" />
              </span>}</For>
            </div>
          </Show>
        </details>
        <div class="icon-settings__line">
          <button type="button" class="shell-overlay__btn" onClick={() => update({ ...iconDefaults, icon_pack: draft().icon_pack })}>Reset to Outline</button>
          <span role="status">{changed() ? "Preview" : notice()}</span>
          <button type="button" class="shell-overlay__btn" disabled={!changed()} onClick={() => update(saved())}>Cancel</button>
          <button type="button" class="shell-overlay__btn shell-overlay__btn--primary" disabled={!changed()} onClick={() => void save()}>Apply icons</button>
        </div>
      </fieldset>
      <Show when={error()}><p role="alert" class="shell-overlay__error">{error()}</p></Show>
    </section>
  );
}
