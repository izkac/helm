import { createMemo, createSignal, For, onCleanup, onMount, Show, type Accessor } from "solid-js";

import { query } from "../api";
import { dispatch } from "../coreCommandGateway";
import type { UndoInfo } from "../generated/api";
import { closeShellDialog } from "./dialog";
import {
  canUndo,
  createMultiRenameController,
  insertMaskToken,
  MULTI_RENAME_EXTRA_TOKENS,
  MULTI_RENAME_MASK_TOKENS,
  multiRenameJobLabel,
  previewApplyDisabledReason,
  defaultMultiRenameRules,
  undoDisabledReason,
  type MultiRenameCase,
  type MultiRenameController,
  type MultiRenameSnapshot,
} from "./multirename";

import { Glyph } from "./Glyph";
import { counterText, previewCounts, RenamePreview } from "./RenamePreview";

const dates = [
  ["iso", "[Y]-[M]-[D]", "2026-12-10"],
  ["local", "[D].[M].[Y]", "10.12.2026"],
  ["underscore", "[Y]_[M]_[D]", "2026_12_10"],
  ["month", "[Y]-[M]", "2026-12"],
  ["compact", "[YMD]", "20261210"],
] as const;

export interface MultiRenameOverlayProps {
  onClose: () => void;
  /** Workspace-global undo state from the shared queue store. */
  undo: Accessor<UndoInfo | undefined>;
  refreshUndo: () => Promise<UndoInfo>;
  /** Injected controller (tests / parent). When omitted, builds via factory. */
  controller?: MultiRenameController;
  /**
   * When true, mount re-queries the preview core already computed for the
   * Ctrl+M chord (null-args preview) without re-dispatching.
   */
  resumeOnMount?: boolean;
}

export function MultiRenameOverlay(props: MultiRenameOverlayProps) {
  const controller =
    props.controller ??
    createMultiRenameController({
      query,
      dispatch,
      undo: props.undo,
      refreshUndo: props.refreshUndo,
    });

  const [tick, setTick] = createSignal(0);
  const [operations, setOperations] = createSignal(0);
  const [presetName, setPresetName] = createSignal("");
  const [selectedPreset, setSelectedPreset] = createSignal("");
  const [popup, setPopup] = createSignal<"dates" | "tokens" | "presets" | null>(null);
  const [searchOpen, setSearchOpen] = createSignal(false);
  const [editing, setEditing] = createSignal<number | null>(null);
  const [filter, setFilter] = createSignal<"all" | "issues" | "changes">("all");
  const [invalid, setInvalid] = createSignal(new Set<string>());
  const [undoRequested, setUndoRequested] = createSignal(false);
  const [submittedJob, setSubmittedJob] = createSignal<number | null>(null);
  let formRef: HTMLFormElement | undefined;
  let presetRef: HTMLButtonElement | undefined;

  function reset() {
    controller.setRules(defaultMultiRenameRules());
    setPresetName("");
    setSelectedPreset("");
    resetControls();
    void run(() => controller.clearEdits());
  }

  function resetControls() {
    setFilter("all");
    setEditing(null);
    setInvalid(new Set<string>());
    setSubmittedJob(null);
    // Restore invalid numeric drafts even if the underlying rule did not change.
    const restored = controller.snapshot().rules;
    for (const key of ["start", "step", "width"] as const) {
      const field = formRef?.querySelector<HTMLInputElement>("#multi-rename-counter-" + key);
      if (field) field.value = String(restored[`counter_${key}`]);
    }
    setTick((n) => n + 1);
    setSearchOpen(!!rules().search || !!rules().replace || rules().regex);
    if (popup() !== "presets") maskInputRef?.focus();
  }

  function dismiss(event: Event) {
    if (event.target instanceof Element && !event.target.closest(".mr-picker")) setPopup(null);
  }
  const [submitting, setSubmitting] = createSignal(false);
  let dialogRef: HTMLDialogElement | undefined;
  let maskInputRef: HTMLInputElement | undefined;
  let metadataTimer: ReturnType<typeof setInterval> | undefined;
  let pollingMetadata = false;
  let closed = false;

  const snap: Accessor<MultiRenameSnapshot> = createMemo(() => {
    tick();
    return controller.snapshot();
  });

  onMount(() => {
    dialogRef?.showModal();
    document.addEventListener("pointerdown", dismiss, true);
    document.addEventListener("focusin", dismiss, true);
    if (props.resumeOnMount) {
      void run(() => controller.refresh());
    }
    void run(() => controller.refreshPresets());
    metadataTimer = setInterval(async () => {
      if (pollingMetadata || !controller.snapshot().metadataPending) return;
      pollingMetadata = true;
      try {
        await controller.pollMetadata();
        setTick((n) => n + 1);
      } finally {
        pollingMetadata = false;
      }
    }, 100);
    queueMicrotask(() => maskInputRef?.focus());
  });

  onCleanup(() => {
    document.removeEventListener("pointerdown", dismiss, true);
    document.removeEventListener("focusin", dismiss, true);
    clearInterval(metadataTimer);
    closed = true;
    controller.setOpen(false);
  });

  async function run(op: () => Promise<void>) {
    setUndoRequested(false);
    setOperations((count) => count + 1);
    try {
      const operation = op();
      setTick((n) => n + 1);
      await operation;
    } finally {
      setTick((n) => n + 1);
      setOperations((count) => count - 1);
    }
  }

  function requestClose() {
    closeShellDialog(dialogRef);
  }

  async function onDialogClose() {
    closed = true;
    clearInterval(metadataTimer);
    try {
      await controller.close();
    } catch (err) {
      console.error("file.multi_rename.cancel failed", err);
    } finally {
      props.onClose();
    }
  }

  function onRuleInput() {
    setSelectedPreset("");
    setSubmittedJob(null);
    void run(() => controller.preview());
  }

  function setMask(value: string) {
    controller.setRules({ mask: value });
    setTick((n) => n + 1);
    onRuleInput();
  }

  /** Pill click: put the token at the mask's caret, keep typing there. */
  function insertToken(token: string) {
    const input = maskInputRef;
    const next = insertMaskToken(
      rules().mask,
      token,
      input?.selectionStart ?? null,
      input?.selectionEnd ?? null,
    );
    if (input) input.value = next.value;
    setMask(next.value);
    setPopup(null);
    input?.focus();
    input?.setSelectionRange(next.caret, next.caret);
  }

  function setRegex(value: boolean) {
    controller.setRules({ regex: value });
    setTick((n) => n + 1);
    onRuleInput();
  }

  function setSearch(value: string) {
    controller.setRules({ search: value });
    setTick((n) => n + 1);
    onRuleInput();
  }

  function setReplace(value: string) {
    controller.setRules({ replace: value });
    setTick((n) => n + 1);
    onRuleInput();
  }

  function setCounter(field: "counter_start" | "counter_step" | "counter_width", raw: string) {
    const n = Number(raw);
    const errors = new Set(invalid());
    if (!raw || !Number.isSafeInteger(n) || n < 0 || (field === "counter_width" && n > 4096)) {
      setInvalid(errors.add(field));
      return;
    }
    errors.delete(field);
    setInvalid(errors);
    controller.setRules({ [field]: n });
    setTick((n) => n + 1);
    onRuleInput();
  }

  function setCase(value: string) {
    const allowed: MultiRenameCase[] = ["none", "upper", "lower", "title"];
    if (!allowed.includes(value as MultiRenameCase)) return;
    controller.setRules({ case: value as MultiRenameCase });
    setTick((n) => n + 1);
    onRuleInput();
  }

  async function onApply() {
    setUndoRequested(false);
    setSubmitting(true);
    try {
      await controller.apply();
      setSubmittedJob(controller.snapshot().applyJobId);
      // Keep polling jobs until apply settles so the footer / strip stay honest.
      const deadline = performance.now() + 60_000;
      while (!closed && performance.now() < deadline) {
        await controller.refresh();
        setTick((n) => n + 1);
        const current = controller.snapshot();
        if (
          current.applyJobCompleted ||
          current.jobs.some(
            (job) =>
              job.id === submittedJob() && ["Failed", "Cancelled", "CompletedWithErrors"].includes(job.state),
          )
        )
          break;
        await new Promise((r) => setTimeout(r, 50));
      }
    } catch (err) {
      console.error("file.multi_rename.apply failed", err);
      setTick((n) => n + 1);
    } finally {
      setSubmitting(false);
      setTick((n) => n + 1);
    }
  }

  async function onUndo() {
    setSubmitting(true);
    try {
      await controller.undo();
      setUndoRequested(true);
      const deadline = performance.now() + 60_000;
      while (!closed && performance.now() < deadline) {
        await controller.refresh();
        setTick((n) => n + 1);
        const current = controller.snapshot();
        if (!canUndo(controller.undoInfo(), current.applyJobId, current.applyJobCompleted)) {
          break;
        }
        await new Promise((r) => setTimeout(r, 50));
      }
    } catch (err) {
      console.error("file.undo failed from multi-rename", err);
      setTick((n) => n + 1);
    } finally {
      setSubmitting(false);
      setTick((n) => n + 1);
    }
  }

  function onKeyDown(event: KeyboardEvent) {
    if (event.key === "m" && event.ctrlKey) {
      event.preventDefault();
      event.stopPropagation();
      requestClose();
      return;
    }
    if (event.key === "Escape" && popup()) {
      event.preventDefault();
      event.stopPropagation();
      const target = popup() === "presets" ? presetRef : maskInputRef;
      setPopup(null);
      target?.focus();
    }
  }

  const rules = () => snap().rules;
  const busy = () => operations() > 0 || submitting();
  const counts = createMemo(() => previewCounts(snap().rows));
  const date = () => dates.find(([, mask]) => rules().mask.includes(mask));
  const applyReason = () =>
    invalid().size
      ? "Enter whole numbers from zero. Digits can be at most 4096."
      : editing() !== null
        ? "Finish editing the name first."
        : previewApplyDisabledReason(snap());
  const undoReason = () =>
    undoDisabledReason(controller.undoInfo(), snap().applyJobId, snap().applyJobCompleted);
  const applyEnabled = () => submittedJob() === null && applyReason() === null && !busy();
  const undoEnabled = () =>
    canUndo(controller.undoInfo(), snap().applyJobId, snap().applyJobCompleted) && !busy();
  const jobLabel = () => multiRenameJobLabel(snap().jobs.filter((job) => job.id === submittedJob()));

  return (
    <dialog
      ref={dialogRef}
      class="shell-overlay multi-rename-overlay"
      data-testid="multi-rename-overlay"
      aria-label="Multi-rename"
      onClose={onDialogClose}
      onKeyDown={onKeyDown}
    >
      <header class="mr-bar">
        <Glyph name="copy" class="mr-icon" />
        <h2 class="shell-overlay__title">Multi-rename</h2>
        <span class="mr-count">
          {counts().all} {counts().all === 1 ? "item" : "items"}
        </span>
        <button
          class="mr-quiet mr-reset"
          data-testid="multi-rename-reset"
          disabled={submitting()}
          onClick={reset}
        >
          <Glyph name="arrowCounterClockwise" class="mr-icon" /> Reset
        </button>
        <div class="mr-picker">
          <button
            ref={presetRef}
            class="shell-overlay__btn"
            aria-expanded={popup() === "presets"}
            disabled={submitting()}
            onClick={() => setPopup((p) => (p === "presets" ? null : "presets"))}
          >
            Presets <Glyph name="caretDown" class="mr-icon" />
          </button>
          <div hidden={popup() !== "presets"} class="mr-menu">
            <div class="mr-presets" role="group" aria-label="Saved presets">
              <label for="multi-rename-presets">Preset</label>
              <select
                id="multi-rename-presets"
                class="shell-overlay__filter"
                data-testid="multi-rename-presets"
                value={selectedPreset()}
                disabled={busy() || Boolean(snap().presetError && snap().presets.length === 0)}
                onChange={(e) => {
                  const name = e.currentTarget.value;
                  setSelectedPreset(name);
                  if (!name) return;
                  setPresetName(name);
                  void run(async () => {
                    await controller.loadPreset(name);
                    if (!controller.snapshot().presetError) resetControls();
                  });
                }}
              >
                <option value="">Choose a preset</option>
                <For each={snap().presets}>
                  {(preset) => <option value={preset.name}>{preset.name}</option>}
                </For>
              </select>
              <button
                class="shell-overlay__btn"
                type="button"
                data-testid="multi-rename-preset-delete"
                disabled={busy() || !selectedPreset()}
                onClick={() =>
                  void run(async () => {
                    await controller.deletePreset(selectedPreset());
                    if (!controller.snapshot().presetError) {
                      setSelectedPreset("");
                      setPresetName("");
                    }
                  })
                }
              >
                Delete preset
              </button>
              <input
                class="shell-overlay__filter"
                type="text"
                aria-label="Preset name"
                data-testid="multi-rename-preset-name"
                placeholder="Preset name"
                value={presetName()}
                onInput={(e) => setPresetName(e.currentTarget.value)}
              />
              <button
                class="shell-overlay__btn"
                type="button"
                data-testid="multi-rename-preset-save"
                disabled={busy() || !!invalid().size || !presetName().trim()}
                onClick={() => void run(() => controller.savePreset(presetName().trim()))}
              >
                Save preset
              </button>
            </div>
            <Show when={snap().presetError}>
              <p class="shell-overlay__error" role="alert">
                {snap().presetError}
              </p>
            </Show>
          </div>
        </div>
        <button class="mr-quiet" aria-label="Close" onClick={requestClose}>
          <Glyph name="close" class="mr-icon" />
        </button>
      </header>
      <div class="mr-body">
        <form
          ref={formRef}
          class="multi-rename-form"
          data-testid="multi-rename-form"
          autocomplete="off"
          onSubmit={(e) => {
            e.preventDefault();
            if (applyEnabled()) void onApply();
          }}
        >
          <fieldset class="multi-rename-fields" disabled={submitting()}>
            <section class="mr-pattern">
              <div class="mr-line">
                <label for="multi-rename-mask">Name pattern</label>
                <Show when={date()}>
                  {(current) => (
                    <div class="mr-picker">
                      <button
                        type="button"
                        class="mr-quiet mr-link"
                        data-testid="multi-rename-dates"
                        aria-expanded={popup() === "dates"}
                        onClick={() => setPopup((p) => (p === "dates" ? null : "dates"))}
                      >
                        Date format <Glyph name="caretDown" class="mr-icon" />
                      </button>
                      <div
                        class="mr-menu"
                        hidden={popup() !== "dates"}
                        role="group"
                        aria-label="Modified date format"
                      >
                        <For each={dates}>
                          {([id, mask, example]) => (
                            <button
                              type="button"
                              class="mr-quiet"
                              data-testid={"multi-rename-date-" + id}
                              aria-pressed={current()[1] === mask}
                              onClick={() => {
                                const at = rules().mask.indexOf(current()[1]);
                                maskInputRef?.setSelectionRange(at, at + current()[1].length);
                                insertToken(mask);
                              }}
                            >
                              {example}
                            </button>
                          )}
                        </For>
                      </div>
                    </div>
                  )}
                </Show>
              </div>
              <input
                id="multi-rename-mask"
                ref={maskInputRef}
                class="shell-overlay__filter"
                type="text"
                placeholder="[N].[E]"
                value={rules().mask}
                data-testid="multi-rename-mask"
                spellcheck={false}
                autocomplete="off"
                onInput={(e) => setMask(e.currentTarget.value)}
              />
              <div class="mr-tokens" role="group" aria-label="Insert into name pattern">
                <For each={MULTI_RENAME_MASK_TOKENS}>
                  {(entry) => (
                    <button
                      type="button"
                      data-testid={"multi-rename-token-" + entry.token.slice(1, -1)}
                      title={entry.token === "[YMD]" ? "Modified date" : entry.label}
                      onClick={() => insertToken(entry.token)}
                    >
                      <code>{entry.token}</code> {entry.label}
                    </button>
                  )}
                </For>
                <button
                  type="button"
                  aria-expanded={popup() === "tokens"}
                  class="mr-picker"
                  data-testid="multi-rename-more-tokens"
                  onClick={() => setPopup((p) => (p === "tokens" ? null : "tokens"))}
                >
                  More <Glyph name="caretDown" class="mr-icon" />
                </button>
              </div>
              <div
                class="mr-more mr-picker"
                hidden={popup() !== "tokens"}
                role="group"
                aria-label="More mask tokens"
              >
                <For each={MULTI_RENAME_EXTRA_TOKENS}>
                  {(entry) => (
                    <button
                      type="button"
                      class="mr-quiet"
                      data-testid={"multi-rename-token-" + entry.token.slice(1, -1)}
                      onClick={() => insertToken(entry.token)}
                    >
                      <code>{entry.token}</code> {entry.label}
                    </button>
                  )}
                </For>
              </div>
              <p>Insert a token at the cursor. Keep .[E] to preserve extensions.</p>
            </section>
            <section class="mr-counter">
              <div class="mr-line">
                <strong>Counter</strong>
                <Show
                  when={rules().mask.includes("[C]") || rules().replace.includes("[C]")}
                  fallback={
                    <button type="button" class="mr-quiet mr-link" onClick={() => insertToken("[C]")}>
                      Insert [C]
                    </button>
                  }
                >
                  <code data-testid="multi-rename-sample">
                    {[0, 1, 2].map((n) => counterText(rules(), n)).join(", ")}, …
                  </code>
                </Show>
              </div>
              <div class="mr-numbers">
                <For each={["start", "step", "width"] as const}>
                  {(part) => {
                    const key = ("counter_" + part) as "counter_start" | "counter_step" | "counter_width";
                    return (
                      <label>
                        {{ start: "Start", step: "Step", width: "Digits" }[part]}
                        <input
                          id={"multi-rename-counter-" + part}
                          class="shell-overlay__filter"
                          type="number"
                          min="0"
                          aria-invalid={invalid().has(key)}
                          max={part === "width" ? 4096 : undefined}
                          data-testid={"multi-rename-counter-" + part}
                          value={rules()[key]}
                          onInput={(e) => setCounter(key, e.currentTarget.value)}
                        />
                      </label>
                    );
                  }}
                </For>
              </div>
            </section>
            <section class="mr-case">
              <label for="multi-rename-case">Letter case</label>
              <select
                id="multi-rename-case"
                class="shell-overlay__filter"
                value={rules().case}
                data-testid="multi-rename-case"
                onChange={(e) => setCase(e.currentTarget.value)}
              >
                <option value="none">Keep original</option>
                <option value="upper">UPPERCASE</option>
                <option value="lower">lowercase</option>
                <option value="title">Capitalize</option>
              </select>
            </section>
            <section class="mr-find">
              <button
                type="button"
                class="mr-quiet"
                data-testid="multi-rename-toggle-search"
                aria-expanded={searchOpen()}
                onClick={() => setSearchOpen((v) => !v)}
              >
                <Glyph name={searchOpen() ? "caretDown" : "caretRight"} class="mr-icon" />
                Find and replace
                <Show when={!searchOpen() && rules().search}> · On</Show>
              </button>
              <div class="multi-rename-search" hidden={!searchOpen()}>
                <label class="shell-overlay__hint" for="multi-rename-search">
                  Search
                </label>
                <input
                  id="multi-rename-search"
                  class="shell-overlay__filter"
                  type="text"
                  value={rules().search}
                  data-testid="multi-rename-search"
                  spellcheck={false}
                  autocomplete="off"
                  onInput={(e) => setSearch(e.currentTarget.value)}
                />
                <label class="multi-rename-regex">
                  <input
                    type="checkbox"
                    checked={rules().regex}
                    data-testid="multi-rename-regex"
                    onChange={(e) => setRegex(e.currentTarget.checked)}
                  />
                  Regex
                </label>
                <label class="shell-overlay__hint" for="multi-rename-replace">
                  Replace
                </label>
                <input
                  id="multi-rename-replace"
                  class="shell-overlay__filter"
                  type="text"
                  value={rules().replace}
                  data-testid="multi-rename-replace"
                  spellcheck={false}
                  autocomplete="off"
                  placeholder={rules().regex ? "$1, ${name}, [C]" : "[C] for the counter"}
                  onInput={(e) => setReplace(e.currentTarget.value)}
                />
              </div>
            </section>
          </fieldset>
          <button hidden type="submit" disabled={!applyEnabled()}>
            Rename
          </button>
        </form>
        <RenamePreview
          state={snap()}
          counts={counts()}
          filter={filter()}
          select={setFilter}
          busy={busy() || submittedJob() !== null}
          editing={editing()}
          setEditing={setEditing}
          commit={(index, name) => void run(() => controller.editRow(index, name))}
          editNames={() => void run(() => controller.editNames())}
          reload={() => void run(() => controller.reloadNames())}
          clear={() => void run(() => controller.clearEdits())}
        />
      </div>
      <footer class="mr-bar">
        <div class="mr-summary" role="status" data-testid="multi-rename-footer">
          <Show
            when={snap().error}
            fallback={
              <Show
                when={submittedJob() !== null || undoRequested()}
                fallback={
                  <Show
                    when={applyReason()}
                    fallback={
                      <>
                        <Glyph name="checkCircle" class="mr-icon" />
                        {counts().changes} ready · No conflicts
                      </>
                    }
                  >
                    <span data-testid="multi-rename-apply-reason">{applyReason()}</span>
                    <Show when={counts().issues && filter() !== "issues"}>
                      <button class="mr-quiet mr-link" onClick={() => setFilter("issues")}>
                        Show issues
                      </button>
                    </Show>
                  </Show>
                }
              >
                <Show when={!undoRequested()}>{jobLabel() ?? "Rename submitted"}</Show>
                <Show when={undoReason()}>
                  <span data-testid="multi-rename-undo-reason">{undoReason()}</span>
                </Show>
              </Show>
            }
          >
            <span class="shell-overlay__error" role="alert" data-testid="multi-rename-error">
              {snap().error}
            </span>
          </Show>
        </div>
        <button class="shell-overlay__btn" data-testid="multi-rename-close" onClick={requestClose}>
          {submittedJob() === null ? "Cancel" : "Close"}
        </button>
        <button
          class="shell-overlay__btn"
          data-testid="multi-rename-undo"
          hidden={snap().applyJobId === null}
          disabled={!undoEnabled()}
          title={undoReason() ?? undefined}
          onClick={() => void onUndo()}
        >
          Undo
        </button>
        <button
          class="shell-overlay__btn shell-overlay__btn--primary"
          data-testid="multi-rename-apply"
          disabled={!applyEnabled()}
          title={applyReason() ?? undefined}
          onClick={() => void onApply()}
        >
          {counts().changes
            ? "Rename " + counts().changes + (counts().changes === 1 ? " item" : " items")
            : "Rename"}
        </button>
      </footer>
    </dialog>
  );
}
