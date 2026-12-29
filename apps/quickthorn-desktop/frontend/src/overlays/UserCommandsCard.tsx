import { createSignal, For, Show } from "solid-js";
import type {
  UserCommandCwd,
  UserCommandDefinition,
  UserCommandRunMode,
  UserCommandSnapshot,
  UserCommandsSnapshot,
} from "../generated/api";
import {
  formatArgsLines,
  parseArgsLines,
  USER_COMMAND_PIN_PREFIX,
  USER_COMMAND_PRESETS,
} from "./userCommands";

export interface UserCommandsCardProps {
  snapshot: UserCommandsSnapshot;
  pinnedCommands: readonly string[];
  onSaveCommands: (commands: UserCommandDefinition[]) => Promise<void>;
  onSetPinnedCommands: (pinnedCommands: string[]) => Promise<void>;
}

function toDefinitions(snapshot: UserCommandsSnapshot): UserCommandDefinition[] {
  return snapshot.commands.map((c) => ({
    id: c.id,
    title: c.title,
    program: c.program,
    args: [...c.args],
    cwd: c.cwd,
    run_mode: c.run_mode,
    confirm: c.confirm,
  }));
}

export function UserCommandsCard(props: UserCommandsCardProps) {
  const [editingId, setEditingId] = createSignal<string | null>(null);
  const [formOpen, setFormOpen] = createSignal(false);
  const [draftId, setDraftId] = createSignal("");
  const [draftTitle, setDraftTitle] = createSignal("");
  const [draftProgram, setDraftProgram] = createSignal("");
  const [draftArgs, setDraftArgs] = createSignal("");
  const [draftCwdKind, setDraftCwdKind] = createSignal<"active_dir" | "inactive_dir" | "explicit">("active_dir");
  const [draftCwdPath, setDraftCwdPath] = createSignal("");
  const [draftRunMode, setDraftRunMode] = createSignal<UserCommandRunMode>("capture");
  const [draftConfirm, setDraftConfirm] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  function openNewForm() {
    setEditingId(null);
    setDraftId("");
    setDraftTitle("");
    setDraftProgram("");
    setDraftArgs("");
    setDraftCwdKind("active_dir");
    setDraftCwdPath("");
    setDraftRunMode("capture");
    setDraftConfirm(false);
    setError(null);
    setFormOpen(true);
  }

  function openEditForm(cmd: UserCommandSnapshot) {
    setEditingId(cmd.id);
    setDraftId(cmd.id);
    setDraftTitle(cmd.title);
    setDraftProgram(cmd.program);
    setDraftArgs(formatArgsLines(cmd.args));
    if (cmd.cwd.kind === "explicit") {
      setDraftCwdKind("explicit");
      setDraftCwdPath(cmd.cwd.path);
    } else {
      setDraftCwdKind(cmd.cwd.kind);
      setDraftCwdPath("");
    }
    setDraftRunMode(cmd.run_mode);
    setDraftConfirm(cmd.confirm);
    setError(null);
    setFormOpen(true);
  }

  async function submitForm(event: Event) {
    event.preventDefault();
    const cwd: UserCommandCwd =
      draftCwdKind() === "explicit"
        ? { kind: "explicit", path: draftCwdPath().trim() }
        : { kind: draftCwdKind() as "active_dir" | "inactive_dir" };
    const nextDef: UserCommandDefinition = {
      id: draftId().trim(),
      title: draftTitle().trim(),
      program: draftProgram().trim(),
      args: parseArgsLines(draftArgs()),
      cwd,
      run_mode: draftRunMode(),
      confirm: draftConfirm(),
    };
    const existing = toDefinitions(props.snapshot);
    const updated =
      editingId() !== null
        ? existing.map((item) => (item.id === editingId() ? nextDef : item))
        : [...existing, nextDef];
    setBusy(true);
    setError(null);
    try {
      await props.onSaveCommands(updated);
      setFormOpen(false);
    } catch (err: unknown) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  async function removeCommand(id: string) {
    setBusy(true);
    setError(null);
    try {
      const remaining = toDefinitions(props.snapshot).filter((c) => c.id !== id);
      await props.onSaveCommands(remaining);
      const pinId = `${USER_COMMAND_PIN_PREFIX}${id}`;
      if (props.pinnedCommands.includes(pinId)) {
        await props.onSetPinnedCommands(props.pinnedCommands.filter((p) => p !== pinId));
      }
    } catch (err: unknown) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  async function togglePin(id: string) {
    const pinId = `${USER_COMMAND_PIN_PREFIX}${id}`;
    const next = props.pinnedCommands.includes(pinId)
      ? props.pinnedCommands.filter((p) => p !== pinId)
      : [...props.pinnedCommands, pinId];
    setBusy(true);
    setError(null);
    try {
      await props.onSetPinnedCommands(next);
    } catch (err: unknown) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  async function addPreset(preset: UserCommandDefinition) {
    const existing = toDefinitions(props.snapshot);
    if (existing.some((c) => c.id === preset.id)) return;
    setBusy(true);
    setError(null);
    try {
      await props.onSaveCommands([...existing, preset]);
    } catch (err: unknown) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  async function resetToDefault() {
    setBusy(true);
    setError(null);
    try {
      await props.onSaveCommands([]);
      const remainingPins = props.pinnedCommands.filter((p) => !p.startsWith(USER_COMMAND_PIN_PREFIX));
      if (remainingPins.length !== props.pinnedCommands.length) {
        await props.onSetPinnedCommands(remainingPins);
      }
      setFormOpen(false);
    } catch (err: unknown) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  const missingPresets = () => {
    const existingIds = new Set(props.snapshot.commands.map((c) => c.id));
    return USER_COMMAND_PRESETS.filter((p) => !existingIds.has(p.id));
  };

  return (
    <div
      class="settings-user-commands"
      data-testid="tools-user-commands-card"
      data-setting-id="tools.user-commands"
    >
      <div class="appearance-group__head">
        <p class="appearance-group__label">User commands</p>
      </div>
      <p class="appearance-choice__help">
        Run your own external tools and cross-platform Git/SVN presets from commands.toml without shell interpolation.
        Capture runs stream into the Command Dock drawer. Applies immediately. Reset to default clears all saved
        commands in commands.toml and removes user-command pins from the toolbar.
      </p>
      <Show when={props.snapshot.path}>
        <p class="appearance-choice__help" data-testid="user-cmd-store-path">
          Store: <code>{props.snapshot.path}</code>
        </p>
      </Show>
      <Show when={props.snapshot.load_error}>
        <p class="shell-overlay__error" role="alert" data-testid="user-cmd-load-error">
          {props.snapshot.load_error}
        </p>
      </Show>
      <Show when={error()}>
        <p class="shell-overlay__error" role="alert">
          {error()}
        </p>
      </Show>

      <Show
        when={props.snapshot.commands.length > 0}
        fallback={<p class="appearance-choice__help">No saved user commands yet. Add a preset below or create one.</p>}
      >
        <ul class="settings-user-commands__list" data-testid="user-cmd-list">
          <For each={props.snapshot.commands}>
            {(cmd) => {
              const isPinned = () => props.pinnedCommands.includes(`${USER_COMMAND_PIN_PREFIX}${cmd.id}`);
              return (
                <li class="settings-user-commands__row" data-testid={`user-cmd-row-${cmd.id}`}>
                  <div class="settings-user-commands__meta">
                    <strong>{cmd.title}</strong>
                    <span class="appearance-choice__help">
                      <code>{cmd.id}</code> · <code>{cmd.program}</code> ({cmd.run_mode}
                      {cmd.confirm ? ", confirm" : ""})
                    </span>
                  </div>
                  <div class="settings-user-commands__actions">
                    <button
                      type="button"
                      class="shell-overlay__btn"
                      aria-pressed={isPinned()}
                      disabled={busy()}
                      data-testid={`user-cmd-pin-${cmd.id}`}
                      onClick={() => void togglePin(cmd.id)}
                    >
                      {isPinned() ? "Unpin" : "Pin to toolbar"}
                    </button>
                    <button
                      type="button"
                      class="shell-overlay__btn"
                      disabled={busy()}
                      data-testid={`user-cmd-edit-${cmd.id}`}
                      onClick={() => openEditForm(cmd)}
                    >
                      Edit
                    </button>
                    <button
                      type="button"
                      class="shell-overlay__btn"
                      disabled={busy()}
                      data-testid={`user-cmd-remove-${cmd.id}`}
                      onClick={() => void removeCommand(cmd.id)}
                    >
                      Remove
                    </button>
                  </div>
                </li>
              );
            }}
          </For>
        </ul>
      </Show>

      <div class="settings-user-commands__bar">
        <button
          type="button"
          class="shell-overlay__btn shell-overlay__btn--primary"
          disabled={busy()}
          data-testid="user-cmd-add"
          onClick={openNewForm}
        >
          Add user command
        </button>
        <button
          type="button"
          class="shell-overlay__btn"
          disabled={
            busy() ||
            (props.snapshot.commands.length === 0 &&
              !props.pinnedCommands.some((p) => p.startsWith(USER_COMMAND_PIN_PREFIX)))
          }
          data-testid="user-cmd-reset"
          onClick={() => void resetToDefault()}
        >
          Reset to default
        </button>
      </div>

      <Show when={missingPresets().length > 0}>
        <div class="settings-editor__detected" data-testid="user-cmd-presets">
          <p class="appearance-choice__label">Add Git / SVN / tool presets</p>
          <div class="settings-editor__chips" role="group" aria-label="User command presets">
            <For each={missingPresets()}>
              {(preset) => (
                <button
                  type="button"
                  class="settings-editor__chip"
                  disabled={busy()}
                  data-testid={`user-cmd-preset-${preset.id}`}
                  onClick={() => void addPreset(preset)}
                >
                  + {preset.title}
                </button>
              )}
            </For>
          </div>
        </div>
      </Show>

      <Show when={formOpen()}>
        <form class="settings-user-commands__form" data-testid="user-cmd-form" onSubmit={(e) => void submitForm(e)}>
          <label class="appearance-choice__label" for="user-cmd-id">
            Command ID (lowercase, digits, `-`, `_`)
          </label>
          <input
            id="user-cmd-id"
            class="shell-overlay__filter"
            type="text"
            value={draftId()}
            disabled={editingId() !== null}
            placeholder="git-status"
            onInput={(e) => setDraftId(e.currentTarget.value)}
          />
          <label class="appearance-choice__label" for="user-cmd-title">
            Title
          </label>
          <input
            id="user-cmd-title"
            class="shell-overlay__filter"
            type="text"
            value={draftTitle()}
            placeholder="Git: Status (short)"
            onInput={(e) => setDraftTitle(e.currentTarget.value)}
          />
          <label class="appearance-choice__label" for="user-cmd-program">
            Program
          </label>
          <input
            id="user-cmd-program"
            class="shell-overlay__filter"
            type="text"
            value={draftProgram()}
            placeholder="git"
            onInput={(e) => setDraftProgram(e.currentTarget.value)}
          />
          <label class="appearance-choice__label" for="user-cmd-args">
            Arguments (one per line; placeholders: {"{active_dir}"}, {"{inactive_dir}"}, {"{cursor_path}"}, {"{cursor_name}"}, {"{cursor_stem}"}, {"{selected_paths}"}, {"{selected_list_file}"})
          </label>
          <textarea
            id="user-cmd-args"
            class="shell-overlay__filter"
            rows={3}
            value={draftArgs()}
            placeholder={"status\n-sb"}
            onInput={(e) => setDraftArgs(e.currentTarget.value)}
          />
          <label class="appearance-choice__label" for="user-cmd-cwd">
            Working folder
          </label>
          <select
            id="user-cmd-cwd"
            class="shell-overlay__filter"
            value={draftCwdKind()}
            onChange={(e) =>
              setDraftCwdKind(e.currentTarget.value as "active_dir" | "inactive_dir" | "explicit")
            }
          >
            <option value="active_dir">Active pane folder</option>
            <option value="inactive_dir">Opposite pane folder</option>
            <option value="explicit">Explicit folder path</option>
          </select>
          <Show when={draftCwdKind() === "explicit"}>
            <input
              class="shell-overlay__filter"
              type="text"
              value={draftCwdPath()}
              placeholder="S:\Projects"
              onInput={(e) => setDraftCwdPath(e.currentTarget.value)}
            />
          </Show>
          <label class="appearance-choice__label" for="user-cmd-mode">
            Run mode
          </label>
          <select
            id="user-cmd-mode"
            class="shell-overlay__filter"
            value={draftRunMode()}
            onChange={(e) => setDraftRunMode(e.currentTarget.value as UserCommandRunMode)}
          >
            <option value="capture">Capture output in Command Dock</option>
            <option value="detached">Detached (GUI app)</option>
            <option value="terminal">External terminal</option>
          </select>
          <label class="appearance-choice__label">
            <input
              type="checkbox"
              checked={draftConfirm()}
              onChange={(e) => setDraftConfirm(e.currentTarget.checked)}
            />{" "}
            Ask for confirmation before running
          </label>
          <div class="settings-user-commands__bar">
            <button type="submit" class="shell-overlay__btn shell-overlay__btn--primary" disabled={busy()}>
              Save command
            </button>
            <button type="button" class="shell-overlay__btn" onClick={() => setFormOpen(false)}>
              Cancel
            </button>
          </div>
        </form>
      </Show>
    </div>
  );
}
