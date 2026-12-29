/**
 * Structural guard for the Keyboard Help dialog and its shell wiring
 * (workspace-keyboard-help-redesign).
 *
 * Node-environment vitest cannot render a `.tsx`, and behaviour cannot see a
 * `<dialog>` that was never opened or a focus call that never happened. The
 * pure decisions are tested for real in `help.test.ts`, `helpLoad.test.ts`
 * and `helpHandoff.test.ts`; what is left — the DOM shape, the ARIA, the
 * copy and the four call sites in `main.tsx` — is pinned here.
 */
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

import {
  HELP_CATEGORIES,
  HELP_CLEAR_SEARCH,
  HELP_CUSTOMIZE_ALL,
  HELP_CUSTOMIZE_ONE,
  HELP_EMPTY_DETAIL,
  HELP_EMPTY_TITLE,
  HELP_ERROR_DETAIL,
  HELP_ERROR_TITLE,
  HELP_ESC_HINT,
  HELP_LOADING_COPY,
  HELP_NO_MATCH_DETAIL,
  HELP_NO_MATCH_TITLE,
  HELP_NO_SHORTCUT,
  HELP_RELOAD,
  HELP_RESET_FILTERS,
  HELP_RETRY,
  HELP_SEARCH_LABEL,
  HELP_SEARCH_PLACEHOLDER,
  HELP_SUBTITLE,
  HELP_TITLE,
  HELP_UNASSIGNED_HINT,
  HELP_UNASSIGNED_LABEL,
} from "./help";

const here = dirname(fileURLToPath(import.meta.url));
const component = readFileSync(resolve(here, "./HelpOverlay.tsx"), "utf8");
const settings = readFileSync(resolve(here, "./SettingsOverlay.tsx"), "utf8");
const keymapSection = readFileSync(resolve(here, "./KeymapSection.tsx"), "utf8");
const main = readFileSync(resolve(here, "../main.tsx"), "utf8");
const css = readFileSync(resolve(here, "../styles/base.css"), "utf8");

function helpRules(): string {
  return css.match(/\.help-overlay[^{]*\{[^}]*\}/gs)?.join("\n") ?? "";
}

describe("Keyboard Help dialog shape", () => {
  it("uses a native dialog with one close path and a labelled search field", () => {
    expect(component).toContain("<dialog");
    expect(component).toContain('data-testid="help-dialog"');
    expect(component).toContain("closeShellDialog(dialogRef)");
    expect(component).toContain("onClose={onDialogClose}");
    expect(component).toContain('aria-labelledby="help-title"');
    expect(component).toContain('<label for="help-search"');
    expect(component).toContain('id="help-search"');
    expect(component).toContain('data-testid="help-search"');
    expect(component).toContain('data-testid="help-close"');
    expect(component).toContain('data-testid="help-done"');
    // Escape stays the dialog's own native cancel path, not a key handler.
    expect(component).not.toMatch(/onKeyDown=.*Escape/);
  });

  it("renders the reference copy from the shared model, not retyped strings", () => {
    expect(HELP_TITLE).toBe("Keyboard Help");
    expect(HELP_SUBTITLE).toBe("Find a shortcut for your next action.");
    expect(HELP_SEARCH_LABEL).toBe("Search commands or shortcuts");
    expect(HELP_SEARCH_PLACEHOLDER).toBe("Try copy, tabs, or Ctrl+U");
    expect(HELP_UNASSIGNED_LABEL).toBe("Without shortcuts");
    expect(HELP_CUSTOMIZE_ALL).toBe("Customize shortcuts...");
    expect(HELP_CUSTOMIZE_ONE).toBe("Customize this shortcut...");
    expect(HELP_ESC_HINT).toBe("Esc to close");
    for (const constant of [
      "HELP_TITLE",
      "HELP_SUBTITLE",
      "HELP_SEARCH_LABEL",
      "HELP_SEARCH_PLACEHOLDER",
      "HELP_UNASSIGNED_LABEL",
      "HELP_CUSTOMIZE_ALL",
      "HELP_ESC_HINT",
      "HELP_DONE",
    ]) {
      expect(component).toContain(constant);
    }
  });

  it("draws the fixed category navigation as buttons with aria-current, not a listbox", () => {
    expect(component).toContain("HELP_CATEGORIES");
    expect(component).toContain('aria-current={category() === entry.id ? "true" : undefined}');
    expect(component).toContain("helpCategoryTestId(entry.id)");
    expect(component).toContain('data-testid="help-category-select"');
    expect(component).not.toContain('role="listbox"');
    expect(component).not.toContain('role="option"');
    // The order is the model's, never re-sorted at render time.
    expect(component).not.toMatch(/HELP_CATEGORIES[^)]*\.(sort|reverse|filter)\(/);
    expect(HELP_CATEGORIES[0]!.id).toBe("all");
  });

  it("keeps the sidebar/selector swap on one measured breakpoint", () => {
    expect(component).toContain("HELP_NARROW_BREAKPOINT = 1000");
    expect(component).toContain("window.innerWidth < HELP_NARROW_BREAKPOINT");
    expect(component).toContain('"help-overlay--narrow": narrow()');
    expect(component).toContain('window.addEventListener("resize", onViewportResize)');
    expect(component).toContain('window.removeEventListener("resize", onViewportResize)');
  });

  it("shows every row's live bindings, plain unassigned text, and a details disclosure", () => {
    expect(component).toContain('data-testid="help-binding-cap"');
    expect(component).toContain("HELP_NO_SHORTCUT");
    expect(HELP_NO_SHORTCUT).toBe("No shortcut");
    expect(component).toContain("data-testid={entry.row.testId}");
    expect(component).toContain("data-testid={entry.row.detailsTestId}");
    expect(component).toContain("aria-expanded={open()}");
    expect(component).toContain("aria-controls={`help-panel-${entry.row.id}`}");
    expect(component).toContain("HELP_COMMAND_ID_LABEL");
    expect(component).toContain("HELP_CATEGORY_LABEL");
    expect(component).toContain("{entry.row.rawCategory}");
    expect(component).toContain("HELP_CUSTOMIZE_ONE");
    // One at a time: the open row is a single id, not a set.
    expect(component).toContain("createSignal<string | null>(null)");
    expect(component).toContain("setExpanded((current) => (current === row.id ? null : row.id))");
  });

  it("never dispatches a command — the handoff only hands over an id", () => {
    expect(component).toContain("query(helpCommandsQuery())");
    expect(component).not.toMatch(/coreCommandGateway|coreCommandBridge|\bdispatch\b|\bexecute\b/);
    expect(component).toContain("props.onCustomize(handoff.commandId, filters())");
    expect(component).toContain("requestCustomize(entry.row.id)");
    expect(component).toContain("requestCustomize(null)");
  });
});

describe("Keyboard Help load and recovery states", () => {
  it("keeps loading, failure, empty registry and no-matches distinct", () => {
    for (const constant of [
      "HELP_LOADING_COPY",
      "HELP_ERROR_TITLE",
      "HELP_ERROR_DETAIL",
      "HELP_ERROR_TECHNICAL",
      "HELP_RETRY",
      "HELP_EMPTY_TITLE",
      "HELP_EMPTY_DETAIL",
      "HELP_RELOAD",
      "HELP_NO_MATCH_TITLE",
      "HELP_NO_MATCH_DETAIL",
      "HELP_CLEAR_SEARCH",
      "HELP_RESET_FILTERS",
      "HELP_UNASSIGNED_HINT",
    ]) {
      expect(component).toContain(constant);
    }
    for (const testId of [
      "help-loading",
      "help-error",
      "help-retry",
      "help-error-technical",
      "help-error-message",
      "help-empty-registry",
      "help-reload",
      "help-no-matches",
      "help-clear-search",
      "help-reset-filters",
      "help-unassigned-hint",
    ]) {
      expect(component).toContain(`data-testid="${testId}"`);
    }
    // Distinct sentences, so a reader can tell the three apart.
    expect(new Set([HELP_ERROR_TITLE, HELP_EMPTY_TITLE, HELP_NO_MATCH_TITLE]).size).toBe(3);
    expect(new Set([HELP_ERROR_DETAIL, HELP_EMPTY_DETAIL, HELP_NO_MATCH_DETAIL]).size).toBe(3);
    expect(HELP_RETRY).not.toBe(HELP_RELOAD);
    expect(HELP_CLEAR_SEARCH).not.toBe(HELP_RESET_FILTERS);
    expect(HELP_LOADING_COPY).toContain("Loading");
    expect(HELP_UNASSIGNED_HINT).toContain("Keymap");
  });

  it("disables search, categories and customization until the registry is usable", () => {
    expect(component).toContain("const usable = () => ready() && commands().length > 0");
    expect(component.match(/disabled=\{!usable\(\)\}/g)?.length).toBeGreaterThanOrEqual(4);
  });

  it("never announces a count while the registry is still loading", () => {
    expect(component).toContain("<Show when={ready()}>");
    expect(component).toContain('data-testid="help-result-count"');
    expect(component).toContain('aria-live="polite"');
    expect(component).toContain("helpCountLabel(projection().count)");
  });

  it("focuses Done first, then search only if the user has not moved on", () => {
    expect(component).toContain("doneRef?.focus()");
    expect(component).toContain("autoFocused = doneRef ?? null");
    expect(component).toContain(
      "if (active !== autoFocused && active !== dialogRef && active !== document.body) return;",
    );
    expect(component).toContain("focusTarget ?? searchRef");
  });

  it("routes open, Retry and Reload through the one stale-safe loader", () => {
    expect(component).toContain("new HelpRegistryLoader(");
    expect(component).toContain("void loader.request()");
    expect(component).toContain("loader.dispose()");
    expect(component.match(/onClick=\{retry\}/g)).toHaveLength(2);
  });
});

describe("Help ↔ Settings/Keymap handoff wiring", () => {
  it("mounts Help from shell state with its remembered filters and focus target", () => {
    expect(main).toContain('import("./overlays/HelpOverlay")');
    expect(main).toContain("<Show when={helpOpen()}>");
    expect(main).toContain("initialFilters={helpFilters()}");
    expect(main).toContain("focusCommandId={helpFocusCommandId()}");
    expect(main).toContain("helpKeymapHandoff.customize(filters, commandId)");
    expect(main).toContain("getOpen: helpOpen");
    expect(main).toContain("setOpen: setHelpOpen");
    expect(main).toContain('else if (target === "help") helpLifecycle.open()');
    expect(main).toContain("helpLifecycle.close()");
    expect(main).not.toContain("setHelpOpen(true)");
  });

  it("keeps one shell-owned context that never leaves both dialogs open", () => {
    expect(main).toContain("new HelpKeymapHandoff({");
    expect(main).toContain("closeHelp: () => helpLifecycle.closeForHandoff()");
    expect(main).toContain('setSettingsEntrySection("keymap")');
    expect(main).toContain("setKeymapTargetCommandId(targetCommandId)");
    expect(main).toContain("helpLifecycle.reopen()");
    expect(main).toContain("helpFocus.restore(resolveActiveSide())");
    expect(main).toContain("helpHandoffActive: helpHandoffOpen()");
  });

  it("shows the contextual return only for a Help-originated visit", () => {
    expect(main).toContain(
      "helpHandoffOpen() ? () => void helpKeymapHandoff.back() : undefined",
    );
    expect(main).toContain("keymapTargetCommandId={keymapTargetCommandId()}");
    expect(main).toContain("if (contextual) helpKeymapHandoff.done()");
    expect(settings).toContain("<Show when={props.onBackToHelp}>");
    expect(settings).toContain('data-testid="settings-back-to-help"');
    expect(settings).toContain("Back to Keyboard Help");
  });

  it("waits for a pending keymap write before leaving Settings", () => {
    expect(settings).toContain("await saveTracker.settled()");
    expect(settings).toContain("returningToHelp = true");
    expect(settings).toContain("trackWrite={(write) => saveTracker.track(write)}");
  });

  it("selects the exact handed-over command and refuses to substitute another", () => {
    expect(keymapSection).toContain("keymapTargetIndex(commands(), target)");
    expect(keymapSection).toContain("if (index >= 0) controller.select(index)");
    expect(keymapSection).toContain('data-testid="keymap-missing-target"');
    expect(keymapSection).toContain("KEYMAP_MISSING_TARGET_TITLE");
    expect(keymapSection).toContain("disabled={commands().length === 0 || missingTarget()}");
    expect(keymapSection).toContain("disabled={missingTarget()}");
  });

  it("resets an independently reopened Help to its initial filters", () => {
    expect(main).toContain("setHelpFilters(helpKeymapHandoff.reset())");
    expect(main).toContain("setHelpFocusCommandId(null)");
    // Done ends the visit too — its filters must not survive into the next
    // independent opening (regression: e2e saw "swap" still in the field).
    expect(main).toMatch(
      /restoreOrigin: \(\) => \{[^}]*setHelpFilters\(initialHelpFilters\(\)\)/s,
    );
  });
});

describe("Keyboard Help styles", () => {
  it("uses role tokens only, with no raw colour, shadow or z-index", () => {
    const rules = helpRules();
    expect(rules).toContain("var(--");
    expect(rules).not.toMatch(/#[0-9a-f]{3,8}|rgba?\(|hsla?\(/i);
    // `box-shadow: none` is allowed — it is the rule that REMOVES the shared
    // filter ring from a disabled field, not a new per-component shadow.
    expect(rules).not.toMatch(/\bz-index\s*:/);
    expect(rules.match(/box-shadow\s*:[^;]*/g) ?? []).toEqual(["box-shadow: none"]);
  });

  it("animates only the loading spinner, and not under reduced motion", () => {
    const rules = helpRules();
    const animated = rules.match(/\.help-overlay__[a-z-]+[^{]*\{[^}]*animation[^}]*\}/gs) ?? [];
    expect(animated.length).toBeGreaterThan(0);
    for (const rule of animated) {
      expect(rule).toMatch(/help-overlay__spinner|animation: none/);
    }
    expect(css).toContain("@media (prefers-reduced-motion: reduce) {\n  .help-overlay__spinner {");
    expect(rules).not.toMatch(/\.help-overlay__(?:row|command|details|binding)[^{]*\{[^}]*transition/s);
  });

  it("scrolls only the results, keeping header, search and footer on screen", () => {
    expect(css).toMatch(/\.help-overlay__body \{[^}]*overflow-y: auto/s);
    expect(css).toMatch(/\.shell-overlay\.help-overlay \{[^}]*grid-template-rows: auto minmax\(0, 1fr\) auto/s);
    expect(css).toMatch(/\.help-overlay--narrow \.help-overlay__layout \{[^}]*grid-template-columns: minmax\(0, 1fr\)/s);
    expect(css).toMatch(/\.help-overlay__search:disabled:focus[^{]*\{[^}]*box-shadow: none/s);
    // Long titles and alternative chords wrap instead of scrolling sideways.
    expect(css).toMatch(/\.help-overlay__command-title \{[^}]*overflow-wrap: anywhere/s);
    expect(css).toMatch(/\.help-overlay__bindings \{[^}]*flex-wrap: wrap/s);
  });
});
