/**
 * Settings -> File colours section (frames C03-C09 of FILE-COLORS.md).
 *
 * Ordered rule manager + in-place rule editor + live preview over the active
 * pane's visible window through `Query::FileColorPreview` (falling back to the
 * Appearance sample when no pane window is available). All validation and rule
 * matching come from core; saving is explicit through `Command::SetFileColorRules`.
 */
import { createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js";

import type {
  FileColorKind,
  FileColorLimits,
  FileColorRule,
  FileColorRulesResult,
  FileColorSlot,
  FileColorValidationIssue,
  PaneSide,
  Row,
  WindowResult,
} from "../generated/api";
import { PHOSPHOR_VIEWBOX, phosphorPaths } from "../icons/phosphor";
import { displayPathText } from "../nativePath";
import { visibleFileWindow, type VisibleFileWindow } from "../panel/fileSource";
import { lookup } from "../panel/fileTypeIconCatalog";
import { gitMarkerAt } from "../panel/gitMarkers";
import { Glyph } from "./Glyph";
import { SampleListing } from "./SampleListing.tsx";
import {
  classifyFileColorError,
  FILE_COLOR_SLOTS,
  generateRuleId,
  joinCommaItems,
  loadFileColorRules,
  mapValidationIssues,
  PLATFORM_ATTRIBUTES_HINT,
  previewExplanationForRow,
  previewFileColorRules,
  ruleHasConditions,
  rulesEqual,
  saveFileColorRules,
  slotLabel,
  splitCommaItems,
  SUGGESTED_FILE_COLOR_RULES,
  summarizeRuleConditions,
  validateFileColorRulesDryRun,
} from "./fileColors";

export interface FileColorsCloseGuard {
  isSaving: () => boolean;
  isEditing: () => boolean;
  isDirty: () => boolean;
  cancelEdit: () => void;
  promptDiscard: (onConfirmDiscard: () => void) => void;
}

export interface FileColorsSectionProps {
  activeSide?: PaneSide;
  gitDimIgnored?: boolean;
  onGuardChange?: (guard: FileColorsCloseGuard | null) => void;
}

type TriState = "" | "yes" | "no";

interface EditorForm {
  mode: "add" | "edit";
  index: number;
  id: string;
  name: string;
  enabled: boolean;
  color: FileColorSlot;
  names: string;
  extensions: string;
  kind: "" | FileColorKind;
  hidden: TriState;
  readonly: TriState;
  system: TriState;
  executable: TriState;
  min_size: string;
  max_size: string;
  newer_than: string;
  older_than: string;
}

interface PendingConfirm {
  message: string;
  confirmLabel: string;
  onConfirm: () => void;
}

type SaveStatus = "idle" | "saving" | "saved" | "failed" | "conflict";

const DEFAULT_LIMITS: FileColorLimits = {
  max_file_bytes: 65_536,
  max_rules: 128,
  max_name_patterns: 256,
  max_pattern_chars: 255,
  max_preview_rows: 200,
};

const ATTRIBUTE_FIELDS: ReadonlyArray<{ key: "hidden" | "readonly" | "system" | "executable"; label: string }> = [
  { key: "hidden", label: "Hidden" },
  { key: "readonly", label: "Read-only" },
  { key: "system", label: "System" },
  { key: "executable", label: "Executable" },
];

function boolToTri(value: boolean | null | undefined): TriState {
  if (value === true) return "yes";
  if (value === false) return "no";
  return "";
}

function triToBool(value: TriState): boolean | null {
  if (value === "yes") return true;
  if (value === "no") return false;
  return null;
}

function optionalText(value: string): string | null {
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

function extensionOfName(name: string): string {
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(dot + 1).toLowerCase() : "";
}

function rowIconPath(row: Row): string {
  if (row.is_parent) return phosphorPaths.arrowUp;
  if (row.is_symlink) return phosphorPaths.symlink;
  if (row.is_dir) return phosphorPaths.dir;
  return lookup(extensionOfName(row.name)) ?? phosphorPaths.file;
}

export function FileColorsSection(props: FileColorsSectionProps) {
  const [loading, setLoading] = createSignal(true);
  const [loadError, setLoadError] = createSignal<string | null>(null);
  const [saved, setSaved] = createSignal<FileColorRulesResult | null>(null);
  const [draft, setDraft] = createSignal<FileColorRule[]>([]);
  const [selectedId, setSelectedId] = createSignal<string | null>(null);
  const [replacing, setReplacing] = createSignal(false);
  const [saveStatus, setSaveStatus] = createSignal<SaveStatus>("idle");
  const [saveError, setSaveError] = createSignal<string | null>(null);
  const [editor, setEditor] = createSignal<EditorForm | null>(null);
  const [nameTouched, setNameTouched] = createSignal(false);
  const [issues, setIssues] = createSignal<FileColorValidationIssue[]>([]);
  const [validating, setValidating] = createSignal(false);
  const [previewWindow, setPreviewWindow] = createSignal<WindowResult | null>(null);
  const [previewRules, setPreviewRules] = createSignal<FileColorRule[]>([]);
  const [confirm, setConfirm] = createSignal<PendingConfirm | null>(null);
  const [activeWindow, setActiveWindow] = createSignal<VisibleFileWindow | null>(null);

  let ruleListRef: HTMLOListElement | undefined;
  let addButtonRef: HTMLButtonElement | undefined;
  let editorNameRef: HTMLInputElement | undefined;
  let previewSeq = 0;

  const brokenInfo = createMemo(() => {
    const current = saved();
    if (current && typeof current.status === "object" && "load_failed" in current.status) {
      return current.status.load_failed;
    }
    return null;
  });

  const isBrokenBlocked = createMemo(() => brokenInfo() !== null && !replacing());
  const isDirty = createMemo(() => {
    const current = saved();
    if (!current) return false;
    return replacing() || !rulesEqual(draft(), current.rules);
  });
  const mappedErrors = createMemo(() => mapValidationIssues(issues()));
  const selectedIndex = createMemo(() => {
    const id = selectedId();
    if (!id) return -1;
    return draft().findIndex((rule) => rule.id === id);
  });
  const limits = () => saved()?.limits ?? DEFAULT_LIMITS;
  const isSaving = () => saveStatus() === "saving";

  const canSave = createMemo(() => {
    if (loading() || editor() !== null || isSaving()) return false;
    if (isBrokenBlocked() || saveStatus() === "conflict") return false;
    if (!isDirty()) return false;
    if (validating() || issues().length > 0) return false;
    return true;
  });

  function readActiveWindow(): VisibleFileWindow | null {
    const side = props.activeSide ?? "left";
    return visibleFileWindow(side);
  }

  function focusRuleButton(id: string | null, focusSwitch = false) {
    queueMicrotask(() => {
      if (id && ruleListRef) {
        const items = Array.from(ruleListRef.querySelectorAll<HTMLElement>("li[data-rule-id]"));
        const item = items.find((el) => el.dataset.ruleId === id);
        const target = item?.querySelector<HTMLElement>(
          focusSwitch ? 'input[role="switch"]' : ".fc-rule__pick",
        );
        if (target) {
          target.focus();
          return;
        }
      }
      if (draft().length === 0) {
        ruleListRef?.focus();
      } else {
        addButtonRef?.focus();
      }
    });
  }

  function buildRuleFromForm(form: EditorForm): FileColorRule {
    const existingIds = new Set(
      draft()
        .filter((_, idx) => form.mode === "add" || idx !== form.index)
        .map((rule) => rule.id),
    );
    const id = form.mode === "add" ? generateRuleId(form.name || "rule", existingIds) : form.id;
    return {
      id,
      name: form.name.trim(),
      color: form.color,
      enabled: form.enabled,
      names: splitCommaItems(form.names),
      extensions: splitCommaItems(form.extensions),
      kind: form.kind || null,
      hidden: triToBool(form.hidden),
      readonly: triToBool(form.readonly),
      system: triToBool(form.system),
      executable: triToBool(form.executable),
      min_size: optionalText(form.min_size),
      max_size: optionalText(form.max_size),
      newer_than: optionalText(form.newer_than),
      older_than: optionalText(form.older_than),
    };
  }

  function candidateRulesFor(form: EditorForm): FileColorRule[] {
    const next = [...draft()];
    const rule = buildRuleFromForm(form);
    if (form.mode === "add") {
      next.splice(form.index, 0, rule);
    } else {
      next[form.index] = rule;
    }
    return next;
  }

  async function refreshPreviewAndValidation(rules: FileColorRule[]) {
    const seq = ++previewSeq;
    const win = readActiveWindow();
    setActiveWindow(win);

    if (isBrokenBlocked()) {
      setValidating(false);
      return;
    }

    setValidating(true);
    try {
      if (win) {
        const result = await previewFileColorRules(rules, win, limits().max_preview_rows);
        if (seq !== previewSeq) return;
        setIssues(result.issues);
        if (result.issues.length === 0 && result.window) {
          setPreviewWindow(result.window);
          setPreviewRules(rules);
        }
      } else {
        const rev = saved()?.revision ?? "missing";
        const dryIssues = await validateFileColorRulesDryRun(rev, rules, replacing());
        if (seq !== previewSeq) return;
        setIssues(dryIssues);
        setPreviewWindow(null);
        if (dryIssues.length === 0) {
          setPreviewRules(rules);
        }
      }
    } catch (err) {
      if (seq !== previewSeq) return;
      const classified = classifyFileColorError(err);
      if (classified.kind === "invalid") {
        setIssues([classified.issue]);
      } else {
        setIssues([
          {
            path: "file-colors.toml",
            field: "file",
            message: classified.message,
            fix: "Check the rules and try again.",
          },
        ]);
      }
    } finally {
      if (seq === previewSeq) setValidating(false);
    }
  }

  async function loadFromCore() {
    setLoading(true);
    setLoadError(null);
    setConfirm(null);
    setEditor(null);
    setSaveError(null);
    setSaveStatus("idle");
    setReplacing(false);
    setIssues([]);
    try {
      const result = await loadFileColorRules();
      setSaved(result);
      const copy = structuredClone(result.rules);
      setDraft(copy);
      setSelectedId(copy[0]?.id ?? null);
      setPreviewRules(copy);
      setLoading(false);
      await refreshPreviewAndValidation(copy);
    } catch (err) {
      setLoadError(err instanceof Error ? err.message : String(err));
      setLoading(false);
    }
  }

  function applyDraftChange(next: FileColorRule[], nextSelectedId: string | null) {
    setDraft(next);
    setSelectedId(nextSelectedId);
    if (saveStatus() === "saved" || saveStatus() === "failed") {
      setSaveStatus("idle");
      setSaveError(null);
    }
    void refreshPreviewAndValidation(next);
  }

  function moveRule(id: string, delta: -1 | 1) {
    if (isSaving()) return;
    const list = draft();
    const index = list.findIndex((rule) => rule.id === id);
    const nextIndex = index + delta;
    if (index < 0 || nextIndex < 0 || nextIndex >= list.length) return;
    const updated = [...list];
    const [moved] = updated.splice(index, 1);
    updated.splice(nextIndex, 0, moved!);
    applyDraftChange(updated, id);
    focusRuleButton(id);
  }

  function toggleRule(id: string, enabled: boolean) {
    if (isSaving()) return;
    const updated = draft().map((rule) => (rule.id === id ? { ...rule, enabled } : rule));
    applyDraftChange(updated, id);
    focusRuleButton(id, true);
  }

  function openAddEditor() {
    if (isSaving() || isBrokenBlocked()) return;
    const list = draft();
    const catchAll = list.findIndex((rule) => !ruleHasConditions(rule));
    const index = catchAll < 0 ? list.length : catchAll;
    const existingIds = new Set(list.map((rule) => rule.id));
    const form: EditorForm = {
      mode: "add",
      index,
      id: generateRuleId("rule", existingIds),
      name: "",
      enabled: true,
      color: "blue",
      names: "",
      extensions: "",
      kind: "",
      hidden: "",
      readonly: "",
      system: "",
      executable: "",
      min_size: "",
      max_size: "",
      newer_than: "",
      older_than: "",
    };
    setConfirm(null);
    setNameTouched(false);
    setEditor(form);
    void refreshPreviewAndValidation(candidateRulesFor(form));
    queueMicrotask(() => editorNameRef?.focus());
  }

  function openEditEditor(id: string) {
    if (isSaving() || isBrokenBlocked()) return;
    const list = draft();
    const index = list.findIndex((rule) => rule.id === id);
    if (index < 0) return;
    const rule = list[index]!;
    const form: EditorForm = {
      mode: "edit",
      index,
      id: rule.id,
      name: rule.name,
      enabled: rule.enabled ?? true,
      color: rule.color,
      names: joinCommaItems(rule.names),
      extensions: joinCommaItems(rule.extensions),
      kind: rule.kind ?? "",
      hidden: boolToTri(rule.hidden),
      readonly: boolToTri(rule.readonly),
      system: boolToTri(rule.system),
      executable: boolToTri(rule.executable),
      min_size: rule.min_size ?? "",
      max_size: rule.max_size ?? "",
      newer_than: rule.newer_than ?? "",
      older_than: rule.older_than ?? "",
    };
    setConfirm(null);
    setNameTouched(true);
    setEditor(form);
    void refreshPreviewAndValidation(candidateRulesFor(form));
    queueMicrotask(() => editorNameRef?.focus());
  }

  function updateEditorField<K extends keyof EditorForm>(key: K, value: EditorForm[K]) {
    const current = editor();
    if (!current) return;
    const next = { ...current, [key]: value };
    setEditor(next);
    void refreshPreviewAndValidation(candidateRulesFor(next));
  }

  function cancelEdit() {
    const current = editor();
    if (!current) return;
    const focusId = current.mode === "edit" ? current.id : selectedId();
    setEditor(null);
    setIssues([]);
    void refreshPreviewAndValidation(draft());
    focusRuleButton(focusId);
  }

  function applyEdit(event: SubmitEvent) {
    event.preventDefault();
    const current = editor();
    if (!current || validating() || issues().length > 0) return;
    const rule = buildRuleFromForm(current);
    const next = [...draft()];
    if (current.mode === "add") {
      next.splice(current.index, 0, rule);
    } else {
      next[current.index] = rule;
    }
    setEditor(null);
    applyDraftChange(next, rule.id);
    focusRuleButton(rule.id);
  }

  function duplicateSelected() {
    const index = selectedIndex();
    if (index < 0 || isSaving()) return;
    const list = draft();
    const source = list[index]!;
    const existingIds = new Set(list.map((rule) => rule.id));
    const copyName = `${source.name} copy`;
    const copyId = generateRuleId(copyName, existingIds);
    const copy: FileColorRule = {
      ...structuredClone(source),
      id: copyId,
      name: copyName,
    };
    if (!ruleHasConditions(copy)) {
      const form: EditorForm = {
        mode: "add",
        index,
        id: copyId,
        name: copy.name,
        enabled: copy.enabled ?? true,
        color: copy.color,
        names: "",
        extensions: "",
        kind: "",
        hidden: "",
        readonly: "",
        system: "",
        executable: "",
        min_size: "",
        max_size: "",
        newer_than: "",
        older_than: "",
      };
      setEditor(form);
      void refreshPreviewAndValidation(candidateRulesFor(form));
      queueMicrotask(() => editorNameRef?.focus());
      return;
    }
    const next = [...list];
    next.splice(index + 1, 0, copy);
    applyDraftChange(next, copy.id);
    focusRuleButton(copy.id);
  }

  function requestDeleteSelected() {
    const index = selectedIndex();
    if (index < 0 || isSaving()) return;
    const rule = draft()[index]!;
    setConfirm({
      message: `Delete "${rule.name}" from the draft?`,
      confirmLabel: "Delete rule",
      onConfirm: () => {
        setConfirm(null);
        const next = [...draft()];
        next.splice(index, 1);
        const nextSelected = next[Math.min(index, next.length - 1)]?.id ?? null;
        applyDraftChange(next, nextSelected);
        focusRuleButton(nextSelected);
      },
    });
  }

  function requestResetToDefault() {
    if (isSaving() || draft().length === 0) return;
    setConfirm({
      message: "Remove all rules from the draft? Save rules to apply the reset.",
      confirmLabel: "Remove all",
      onConfirm: () => {
        setConfirm(null);
        applyDraftChange([], null);
        focusRuleButton(null);
      },
    });
  }

  function addSuggestedRules() {
    if (isSaving() || isBrokenBlocked()) return;
    const starter = structuredClone(SUGGESTED_FILE_COLOR_RULES) as FileColorRule[];
    applyDraftChange(starter, starter[0]?.id ?? null);
    focusRuleButton(starter[0]?.id ?? null);
  }

  function handleNoticeAction() {
    if (isBrokenBlocked()) {
      setReplacing(true);
      setSaveStatus("idle");
      setSaveError(null);
      void refreshPreviewAndValidation(draft());
      queueMicrotask(() => addButtonRef?.focus());
      return;
    }
    if (saveStatus() === "conflict") {
      setConfirm({
        message: "Reload from file and discard the unsaved changes?",
        confirmLabel: "Reload from file",
        onConfirm: () => {
          setConfirm(null);
          void loadFromCore();
        },
      });
    }
  }

  async function handleSave() {
    const current = saved();
    if (!current || !canSave()) return;
    setConfirm(null);
    setSaveStatus("saving");
    setSaveError(null);
    try {
      const result = await saveFileColorRules(current.revision, draft(), replacing());
      setSaved({
        ...current,
        revision: result.revision,
        rules: structuredClone(result.rules),
        status: "loaded",
      });
      setDraft(structuredClone(result.rules));
      setReplacing(false);
      setSaveStatus("saved");
      setSaveError(null);
    } catch (err) {
      const classified = classifyFileColorError(err);
      if (classified.kind === "conflict") {
        setSaveStatus("conflict");
        setSaveError(classified.message);
      } else if (classified.kind === "invalid") {
        setIssues([classified.issue]);
        setSaveStatus("failed");
        setSaveError(classified.message);
      } else {
        setSaveStatus("failed");
        setSaveError(classified.message);
      }
    }
  }

  function onRuleListKeyDown(event: KeyboardEvent) {
    if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
    const item = (event.target as HTMLElement | null)?.closest<HTMLElement>("li[data-rule-id]");
    const id = item?.dataset.ruleId ?? selectedId();
    if (!id) return;
    const list = draft();
    const index = list.findIndex((rule) => rule.id === id);
    if (index < 0) return;
    event.preventDefault();
    const delta = event.key === "ArrowUp" ? -1 : 1;
    if (event.altKey) {
      moveRule(id, delta);
    } else {
      const next = list[index + delta];
      if (next) {
        setSelectedId(next.id);
        focusRuleButton(next.id);
      }
    }
  }

  function statusSummary(): { state: string; text: string; icon: "checkCircle" | "warning" | null } {
    const currentEditor = editor();
    if (currentEditor) {
      if (issues().length > 0) {
        return { state: "invalid", text: "Fix the highlighted fields before applying.", icon: "warning" };
      }
      return { state: "editing", text: "Apply this edit to the draft before saving rules.", icon: null };
    }
    if (saveStatus() === "saving") return { state: "saving", text: "Saving rules…", icon: null };
    if (saveStatus() === "saved") return { state: "saved", text: "Rules saved", icon: "checkCircle" };
    if (saveStatus() === "conflict") {
      return { state: "conflict", text: "Unsaved changes · File changed on disk", icon: "warning" };
    }
    if (saveStatus() === "failed") {
      return {
        state: "failed",
        text: `Could not save. ${saveError() ?? "Write failed."} Your edits are still here.`,
        icon: "warning",
      };
    }
    if (isBrokenBlocked()) {
      return { state: "broken", text: "Saving blocked · File could not be read", icon: "warning" };
    }
    if (replacing()) {
      return { state: "replacing", text: "Unsaved changes · Saving will replace the file", icon: null };
    }
    if (isDirty()) return { state: "unsaved", text: "Unsaved changes", icon: null };
    return { state: "clean", text: "No changes", icon: null };
  }

  function ruleNameFor(ruleId: string): string {
    const found = previewRules().find((rule) => rule.id === ruleId);
    return found?.name ?? ruleId;
  }

  onMount(() => {
    props.onGuardChange?.({
      isSaving,
      isEditing: () => editor() !== null,
      isDirty,
      cancelEdit,
      promptDiscard: (onConfirmDiscard) => {
        setConfirm({
          message: "Discard the unsaved rule changes?",
          confirmLabel: "Discard changes",
          onConfirm: () => {
            setConfirm(null);
            onConfirmDiscard();
          },
        });
      },
    });
    void loadFromCore();
  });

  onCleanup(() => {
    props.onGuardChange?.(null);
  });

  return (
    <div class="fc-section" data-testid="file-colors-section">
      <div class="fc-scroll">
        <h3 class="settings-overlay__panel-title">File colours</h3>
        <p class="settings-overlay__panel-copy">
          Colour file names and extensions. The first enabled rule that matches wins.
        </p>

        <Show when={loadError()}>
          {(text) => (
            <div class="fc-notice" role="alert" data-testid="file-colors-load-error">
              <Glyph name="warning" class="fc-notice__icon" />
              <div class="fc-notice__copy">
                <h4>Could not load file colours</h4>
                <p>{text()}</p>
              </div>
              <button type="button" class="shell-overlay__btn" onClick={() => void loadFromCore()}>
                Retry
              </button>
            </div>
          )}
        </Show>

        <Show when={isBrokenBlocked() || saveStatus() === "conflict"}>
          <div class="fc-notice" role="alert" data-testid="file-colors-notice">
            <Glyph name="warning" class="fc-notice__icon" />
            <div class="fc-notice__copy">
              <h4>
                {isBrokenBlocked() ? "Could not read file-colors.toml" : "File changed on disk"}
              </h4>
              <p>
                {isBrokenBlocked()
                  ? `${brokenInfo()!.message} Choose Replace with my edits to start a new draft. The file is replaced only when you save.`
                  : "Your edits are still here. Reload the latest rules to continue from the file on disk."}
              </p>
            </div>
            <button
              type="button"
              class="shell-overlay__btn"
              data-testid="file-colors-notice-action"
              onClick={handleNoticeAction}
            >
              {isBrokenBlocked() ? "Replace with my edits" : "Reload from file"}
            </button>
          </div>
        </Show>

        <Show when={confirm()}>
          {(pending) => (
            <div class="fc-confirm" role="alertdialog" aria-label="Confirm change" data-testid="file-colors-confirm">
              <p class="fc-confirm__message">{pending().message}</p>
              <div class="fc-confirm__actions">
                <button
                  type="button"
                  class="shell-overlay__btn"
                  data-testid="file-colors-confirm-no"
                  onClick={() => setConfirm(null)}
                >
                  Cancel
                </button>
                <button
                  type="button"
                  class="shell-overlay__btn shell-overlay__btn--primary"
                  data-testid="file-colors-confirm-yes"
                  onClick={() => pending().onConfirm()}
                >
                  {pending().confirmLabel}
                </button>
              </div>
            </div>
          )}
        </Show>

        <Show when={!loading()} fallback={<p class="shell-overlay__loading">Loading…</p>}>
          <div class="fc-body">
            <Show
              when={editor()}
              fallback={
                <section class="fc-manager" aria-labelledby="fc-rules-heading">
                  <div class="fc-section-heading">
                    <h4 id="fc-rules-heading">Rules</h4>
                    <button
                      ref={addButtonRef}
                      type="button"
                      class="shell-overlay__btn fc-add-btn"
                      data-testid="file-colors-add"
                      disabled={isSaving() || isBrokenBlocked() || draft().length >= limits().max_rules}
                      onClick={openAddEditor}
                    >
                      <Glyph name="plus" class="fc-btn-icon" />
                      <span>Add rule</span>
                    </button>
                  </div>

                  <ol
                    ref={ruleListRef}
                    class="fc-rule-list"
                    classList={{ "fc-rule-list--empty": draft().length === 0 }}
                    data-testid="file-colors-rule-list"
                    data-setting-id="file-colors"
                    aria-label="Rules in match order"
                    tabIndex={0}
                    onFocus={(event) => {
                      if (event.target === event.currentTarget && draft().length > 0) {
                        focusRuleButton(selectedId() ?? draft()[0]!.id);
                      }
                    }}
                    onKeyDown={onRuleListKeyDown}
                  >
                    <For each={draft()}>
                      {(rule) => {
                        const isSelected = () => selectedId() === rule.id;
                        const isEnabled = () => rule.enabled ?? true;
                        return (
                          <li
                            class="fc-rule"
                            classList={{ "fc-rule--active": isSelected() }}
                            data-rule-id={rule.id}
                          >
                            <button
                              type="button"
                              class="fc-rule__pick"
                              aria-pressed={isSelected()}
                              onClick={() => setSelectedId(rule.id)}
                            >
                              <span
                                class="fc-swatch"
                                data-file-color={rule.color}
                                role="img"
                                aria-label={slotLabel(rule.color)}
                              />
                              <span class="fc-rule__copy">
                                <span class="fc-rule__name">{rule.name}</span>
                                <span class="fc-rule__summary">{summarizeRuleConditions(rule)}</span>
                              </span>
                            </button>
                            <label class="fc-rule__switch">
                              <input
                                type="checkbox"
                                role="switch"
                                class="settings-switch"
                                aria-label={`Enable ${rule.name}`}
                                checked={isEnabled()}
                                disabled={isSaving()}
                                onChange={(event) => toggleRule(rule.id, event.currentTarget.checked)}
                              />
                              <span aria-hidden="true">{isEnabled() ? "On" : "Off"}</span>
                            </label>
                          </li>
                        );
                      }}
                    </For>
                  </ol>

                  <Show when={draft().length > 0}>
                    <div class="fc-rule-actions" data-testid="file-colors-actions">
                      <button
                        type="button"
                        class="shell-overlay__btn"
                        data-testid="file-colors-action-edit"
                        disabled={isSaving() || selectedIndex() < 0}
                        onClick={() => selectedId() && openEditEditor(selectedId()!)}
                      >
                        Edit
                      </button>
                      <button
                        type="button"
                        class="shell-overlay__btn"
                        data-testid="file-colors-action-duplicate"
                        disabled={isSaving() || selectedIndex() < 0 || draft().length >= limits().max_rules}
                        onClick={duplicateSelected}
                      >
                        Duplicate
                      </button>
                      <button
                        type="button"
                        class="shell-overlay__btn"
                        data-testid="file-colors-action-delete"
                        disabled={isSaving() || selectedIndex() < 0}
                        onClick={requestDeleteSelected}
                      >
                        Delete
                      </button>
                      <div class="fc-move-actions">
                        <button
                          type="button"
                          class="shell-overlay__btn fc-icon-btn"
                          data-testid="file-colors-action-up"
                          aria-label="Move selected rule up"
                          title="Move up (Alt+Up)"
                          disabled={isSaving() || selectedIndex() <= 0}
                          onClick={() => selectedId() && moveRule(selectedId()!, -1)}
                        >
                          <Glyph name="caretUp" class="fc-btn-icon" />
                        </button>
                        <button
                          type="button"
                          class="shell-overlay__btn fc-icon-btn"
                          data-testid="file-colors-action-down"
                          aria-label="Move selected rule down"
                          title="Move down (Alt+Down)"
                          disabled={isSaving() || selectedIndex() < 0 || selectedIndex() >= draft().length - 1}
                          onClick={() => selectedId() && moveRule(selectedId()!, 1)}
                        >
                          <Glyph name="caretDown" class="fc-btn-icon" />
                        </button>
                      </div>
                    </div>
                    <p class="fc-hint">
                      <kbd>Alt</kbd> + <kbd>↑</kbd> / <kbd>↓</kbd> to move the focused rule
                    </p>
                    <button
                      type="button"
                      class="fc-text-btn"
                      data-testid="file-colors-reset"
                      disabled={isSaving()}
                      onClick={requestResetToDefault}
                    >
                      Reset to default
                    </button>
                  </Show>

                  <Show when={draft().length === 0 && !isBrokenBlocked()}>
                    <div class="fc-empty" data-testid="file-colors-empty">
                      <h4>No rules</h4>
                      <p>Add rules to spot types of files by colour.</p>
                      <button
                        type="button"
                        class="shell-overlay__btn"
                        data-testid="file-colors-suggest"
                        disabled={isSaving()}
                        onClick={addSuggestedRules}
                      >
                        Add suggested rules
                      </button>
                    </div>
                  </Show>

                  <Show when={mappedErrors().fields.conditions || mappedErrors().general}>
                    {(text) => (
                      <p class="fc-field__error" role="alert" data-testid="file-colors-list-error">
                        {text()}
                      </p>
                    )}
                  </Show>
                </section>
              }
            >
              {(form) => (
                <form
                  id="file-colors-editor-form"
                  class="fc-editor"
                  data-testid="file-colors-editor"
                  novalidate
                  onSubmit={applyEdit}
                >
                  <div class="fc-section-heading">
                    <h4>{form().mode === "add" ? "Add rule" : "Edit rule"}</h4>
                    <label class="fc-enabled-check">
                      <input
                        type="checkbox"
                        name="enabled"
                        checked={form().enabled}
                        onChange={(event) => updateEditorField("enabled", event.currentTarget.checked)}
                      />
                      <span>Enabled</span>
                    </label>
                  </div>

                  <label class="fc-field">
                    <span>Rule name</span>
                    <input
                      ref={editorNameRef}
                      type="text"
                      name="name"
                      value={form().name}
                      aria-invalid={Boolean(nameTouched() && mappedErrors().fields.name)}
                      aria-describedby={nameTouched() && mappedErrors().fields.name ? "fc-error-name" : undefined}
                      onBlur={() => setNameTouched(true)}
                      onInput={(event) => {
                        if (event.currentTarget.value.trim().length > 0) setNameTouched(true);
                        updateEditorField("name", event.currentTarget.value);
                      }}
                    />
                    <Show when={nameTouched() && mappedErrors().fields.name}>
                      {(msg) => (
                        <small id="fc-error-name" class="fc-field__error" data-testid="file-colors-error-name">
                          {msg()}
                        </small>
                      )}
                    </Show>
                  </label>

                  <fieldset class="fc-fieldset">
                    <legend>Colour</legend>
                    <div class="fc-slot-options" role="radiogroup" aria-label="Colour">
                      <For each={FILE_COLOR_SLOTS}>
                        {(slot) => (
                          <label class="fc-slot-choice">
                            <input
                              type="radio"
                              name="file-color-slot"
                              value={slot}
                              checked={form().color === slot}
                              onChange={() => updateEditorField("color", slot)}
                            />
                            <span class="fc-slot-choice__pill">
                              <span class="fc-swatch" data-file-color={slot} aria-hidden="true" />
                              <span>{slotLabel(slot)}</span>
                            </span>
                          </label>
                        )}
                      </For>
                    </div>
                  </fieldset>

                  <fieldset class="fc-fieldset fc-conditions">
                    <legend>Conditions</legend>
                    <p class="fc-field__hint">All conditions you set must match. Leave a field blank to skip it.</p>

                    <div class="fc-field-grid">
                      <label class="fc-field">
                        <span>Names or patterns</span>
                        <input
                          type="text"
                          name="names"
                          placeholder="*.tar.gz, README.md"
                          value={form().names}
                          aria-invalid={Boolean(mappedErrors().fields.names)}
                          aria-describedby={mappedErrors().fields.names ? "fc-pattern-hint fc-error-names" : "fc-pattern-hint"}
                          onInput={(event) => updateEditorField("names", event.currentTarget.value)}
                        />
                        <Show when={mappedErrors().fields.names}>
                          {(msg) => (
                            <small id="fc-error-names" class="fc-field__error" data-testid="file-colors-error-names">
                              {msg()}
                            </small>
                          )}
                        </Show>
                      </label>

                      <label class="fc-field">
                        <span>Extensions</span>
                        <input
                          type="text"
                          name="extensions"
                          placeholder="zip, 7z"
                          value={form().extensions}
                          aria-invalid={Boolean(mappedErrors().fields.extensions)}
                          aria-describedby={mappedErrors().fields.extensions ? "fc-error-extensions" : undefined}
                          onInput={(event) => updateEditorField("extensions", event.currentTarget.value)}
                        />
                        <Show when={mappedErrors().fields.extensions}>
                          {(msg) => (
                            <small id="fc-error-extensions" class="fc-field__error" data-testid="file-colors-error-extensions">
                              {msg()}
                            </small>
                          )}
                        </Show>
                      </label>
                    </div>
                    <p id="fc-pattern-hint" class="fc-field__hint">
                      Use commas between entries. A name pattern or an extension can match.
                    </p>

                    <label class="fc-field fc-kind-field">
                      <span>Entry kind</span>
                      <select
                        name="kind"
                        value={form().kind}
                        onChange={(event) => updateEditorField("kind", event.currentTarget.value as "" | FileColorKind)}
                      >
                        <option value="">Any kind</option>
                        <option value="file">File</option>
                        <option value="dir">Folder</option>
                        <option value="symlink">Symbolic link</option>
                      </select>
                    </label>

                    <div class="fc-attributes">
                      <For each={ATTRIBUTE_FIELDS}>
                        {(attr) => (
                          <label class="fc-field">
                            <span>{attr.label}</span>
                            <select
                              name={attr.key}
                              value={form()[attr.key]}
                              aria-describedby="fc-platform-hint"
                              onChange={(event) => updateEditorField(attr.key, event.currentTarget.value as TriState)}
                            >
                              <option value="">Any</option>
                              <option value="yes">Yes</option>
                              <option value="no">No</option>
                            </select>
                          </label>
                        )}
                      </For>
                    </div>
                    <p id="fc-platform-hint" class="fc-field__hint">
                      {PLATFORM_ATTRIBUTES_HINT}
                    </p>

                    <div class="fc-field-grid">
                      <label class="fc-field">
                        <span>Size at least</span>
                        <input
                          type="text"
                          name="min_size"
                          placeholder="100 MB"
                          value={form().min_size}
                          aria-invalid={Boolean(mappedErrors().fields.min_size)}
                          aria-describedby={mappedErrors().fields.min_size ? "fc-error-min_size" : undefined}
                          onInput={(event) => updateEditorField("min_size", event.currentTarget.value)}
                        />
                        <Show when={mappedErrors().fields.min_size}>
                          {(msg) => (
                            <small id="fc-error-min_size" class="fc-field__error" data-testid="file-colors-error-min_size">
                              {msg()}
                            </small>
                          )}
                        </Show>
                      </label>

                      <label class="fc-field">
                        <span>Size below</span>
                        <input
                          type="text"
                          name="max_size"
                          placeholder="1 GB"
                          value={form().max_size}
                          aria-invalid={Boolean(mappedErrors().fields.max_size)}
                          aria-describedby={mappedErrors().fields.max_size ? "fc-error-max_size" : undefined}
                          onInput={(event) => updateEditorField("max_size", event.currentTarget.value)}
                        />
                        <Show when={mappedErrors().fields.max_size}>
                          {(msg) => (
                            <small id="fc-error-max_size" class="fc-field__error" data-testid="file-colors-error-max_size">
                              {msg()}
                            </small>
                          )}
                        </Show>
                      </label>

                      <label class="fc-field">
                        <span>Modified within</span>
                        <input
                          type="text"
                          name="newer_than"
                          placeholder="1h"
                          value={form().newer_than}
                          aria-invalid={Boolean(mappedErrors().fields.newer_than)}
                          aria-describedby={mappedErrors().fields.newer_than ? "fc-error-newer_than" : undefined}
                          onInput={(event) => updateEditorField("newer_than", event.currentTarget.value)}
                        />
                        <Show when={mappedErrors().fields.newer_than}>
                          {(msg) => (
                            <small id="fc-error-newer_than" class="fc-field__error" data-testid="file-colors-error-newer_than">
                              {msg()}
                            </small>
                          )}
                        </Show>
                      </label>

                      <label class="fc-field">
                        <span>Modified at least this long ago</span>
                        <input
                          type="text"
                          name="older_than"
                          placeholder="30d"
                          value={form().older_than}
                          aria-invalid={Boolean(mappedErrors().fields.older_than)}
                          aria-describedby={mappedErrors().fields.older_than ? "fc-error-older_than" : undefined}
                          onInput={(event) => updateEditorField("older_than", event.currentTarget.value)}
                        />
                        <Show when={mappedErrors().fields.older_than}>
                          {(msg) => (
                            <small id="fc-error-older_than" class="fc-field__error" data-testid="file-colors-error-older_than">
                              {msg()}
                            </small>
                          )}
                        </Show>
                      </label>
                    </div>
                    <p class="fc-field__hint">Size applies to files. Use m, h, d or w for age.</p>

                    <Show when={mappedErrors().fields.conditions || mappedErrors().general}>
                      {(msg) => (
                        <p class="fc-field__error" role="alert" data-testid="file-colors-error-conditions">
                          {msg()}
                        </p>
                      )}
                    </Show>
                  </fieldset>
                </form>
              )}
            </Show>

            <section class="fc-preview" aria-labelledby="fc-preview-heading" data-testid="file-colors-preview">
              <h4 id="fc-preview-heading">Live preview</h4>
              <Show
                when={activeWindow() && previewWindow()}
                fallback={
                  <div data-testid="file-colors-preview-fallback">
                    <p class="fc-preview__path">Sample listing · No active folder</p>
                    <SampleListing />
                  </div>
                }
              >
                <p class="fc-preview__path" data-testid="file-colors-preview-path">
                  Active pane · {displayPathText(activeWindow()!.path)}
                </p>
                <div class="fc-preview__frame">
                  <table class="fc-preview__table" aria-label="Visible rows and deciding rules">
                    <thead>
                      <tr>
                        <th>Name</th>
                        <th>Rule</th>
                      </tr>
                    </thead>
                    <tbody>
                      <For each={previewWindow()!.rows}>
                        {(row, index) => {
                          const win = activeWindow()!;
                          const pv = previewWindow()!;
                          const listingIndex = () => win.offset + index();
                          const isCursor = () => pv.cursor_index === listingIndex();
                          const gitIdx = () =>
                            pv.generation === win.generation ? listingIndex() - win.heldOffset : -1;
                          const gitMarker = () => (gitIdx() >= 0 ? gitMarkerAt(win.git, gitIdx()) : null);
                          const gitDimmed = () => props.gitDimIgnored === true && gitMarker() === "ignored";
                          const explanation = () =>
                            previewExplanationForRow(row, { isCursor: isCursor(), gitDimmed: gitDimmed() });
                          return (
                            <tr
                              class="row fc-preview__row"
                              classList={{
                                "row--parent": row.is_parent === true,
                                "row--dir": row.is_dir && !row.is_symlink,
                                "row--file": !row.is_dir && !row.is_symlink,
                                "row--symlink": row.is_symlink,
                                "row--selected": row.selected,
                                "row--cursor": isCursor(),
                                "row--hidden": row.is_hidden,
                                "row--pending-cut": row.pending_cut === true,
                                "row--git-ignored": gitDimmed(),
                              }}
                              data-file-color={row.is_parent ? undefined : row.file_color?.slot}
                              data-testid={`file-colors-preview-row-${index()}`}
                            >
                              <td class="fc-preview__name-cell" title={row.name}>
                                <span class="fc-preview__name-wrap">
                                  <svg
                                    class="row__icon"
                                    viewBox={PHOSPHOR_VIEWBOX}
                                    fill="currentColor"
                                    aria-hidden="true"
                                  >
                                    <path d={rowIconPath(row)} />
                                  </svg>
                                  <span class="row__name">{row.name}</span>
                                  <Show when={row.pending_cut}>
                                    <span class="row__cut">Cut</span>
                                  </Show>
                                </span>
                              </td>
                              <td class="fc-preview__decision">
                                <span class="fc-preview__rule">
                                  {row.file_color ? ruleNameFor(row.file_color.rule_id) : "—"}
                                </span>
                                <Show when={explanation()}>
                                  {(line) => <small class="fc-preview__explain">{line()}</small>}
                                </Show>
                              </td>
                            </tr>
                          );
                        }}
                      </For>
                    </tbody>
                  </table>
                </div>
                <p class="fc-preview__note">
                  {issues().length > 0
                    ? "Fix the highlighted fields to preview this edit. Showing the current draft."
                    : "The workspace uses your saved rules until you save this draft."}
                </p>
              </Show>
            </section>
          </div>
        </Show>
      </div>

      <div class="fc-footer" data-testid="file-colors-footer">
        <p
          class="fc-status"
          data-testid="file-colors-status"
          data-state={statusSummary().state}
          role="status"
          aria-live="polite"
        >
          <Show when={statusSummary().icon}>
            {(name) => <Glyph name={name()} class="fc-status__icon" />}
          </Show>
          <span>{statusSummary().text}</span>
        </p>

        <div class="fc-footer__actions">
          <Show
            when={editor()}
            fallback={
              <button
                type="button"
                class="shell-overlay__btn shell-overlay__btn--primary"
                data-testid="file-colors-save"
                disabled={!canSave()}
                onClick={() => void handleSave()}
              >
                Save rules
              </button>
            }
          >
            <button
              type="button"
              class="shell-overlay__btn"
              data-testid="file-colors-cancel-edit"
              onClick={cancelEdit}
            >
              Cancel
            </button>
            <button
              type="submit"
              form="file-colors-editor-form"
              class="shell-overlay__btn shell-overlay__btn--primary"
              data-testid="file-colors-apply"
              disabled={validating() || issues().length > 0}
            >
              Apply to draft
            </button>
          </Show>
        </div>
      </div>
    </div>
  );
}
