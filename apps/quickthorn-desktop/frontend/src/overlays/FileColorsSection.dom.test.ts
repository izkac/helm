/** @vitest-environment jsdom */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";

import type {
  Command,
  FileColorPreviewResult,
  FileColorRule,
  FileColorRulesResult,
  FileColorSaveResult,
  Query,
  QueryResult,
  Row,
  WindowResult,
} from "../generated/api";
import { CoreError } from "../coreError";
import { registerVisibleFileWindow } from "../panel/fileSource";
import { searchSettings } from "./settingsSearch";
import { FileColorsSection } from "./FileColorsSection";
import { SettingsOverlay } from "./SettingsOverlay";

const boundary = vi.hoisted(() => ({
  query: vi.fn<(q: Query) => Promise<QueryResult>>(),
  dispatch: vi.fn<(c: Command) => Promise<QueryResult | null>>(),
}));

vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandGateway", () => ({ dispatch: boundary.dispatch }));

const LIMITS = {
  max_file_bytes: 65_536,
  max_rules: 128,
  max_name_patterns: 256,
  max_pattern_chars: 255,
  max_preview_rows: 200,
};

const ARCHIVES: FileColorRule = {
  id: "archives",
  name: "Archives",
  color: "orange",
  enabled: true,
  names: ["*.tar.gz"],
  extensions: ["zip", "7z"],
};

const LARGE: FileColorRule = {
  id: "large-files",
  name: "Large files",
  color: "purple",
  enabled: true,
  min_size: "100 MiB",
};

const PREVIEW_ROWS: Row[] = [
  { name: "..", is_dir: true, is_parent: true, is_symlink: false, is_hidden: false, selected: false, size: 0 },
  { name: "quickthorn-release.zip", is_dir: false, is_symlink: false, is_hidden: false, selected: false, size: 189 * 1024 * 1024 },
  { name: "scratch.tmp", is_dir: false, is_symlink: false, is_hidden: false, selected: true, size: 1024 },
  { name: "build.tmp", is_dir: false, is_symlink: false, is_hidden: false, selected: false, size: 2048 },
];

let dispose: (() => void) | undefined;
let unregisterWindow: (() => void) | undefined;
let currentRulesResult: FileColorRulesResult;

const settle = async () => {
  for (let i = 0; i < 40; i++) await Promise.resolve();
};

function makePreviewWindow(rules: readonly FileColorRule[]): WindowResult {
  const firstZipRule = rules.find((r) => (r.enabled ?? true) && (r.id === "large-files" || r.id === "archives"));
  return {
    source_id: 1,
    generation: 2,
    total: PREVIEW_ROWS.length - 1,
    complete: true,
    enumeration_phase: "Complete",
    has_parent_entry: true,
    cursor_index: 1,
    rows: PREVIEW_ROWS.map((row) => {
      if (row.name === "quickthorn-release.zip" && firstZipRule) {
        return { ...row, file_color: { slot: firstZipRule.color, rule_id: firstZipRule.id } };
      }
      if ((row.name === "scratch.tmp" || row.name === "build.tmp") && rules.length > 0) {
        return { ...row, file_color: { slot: rules[0]!.color, rule_id: rules[0]!.id } };
      }
      return { ...row, file_color: null };
    }),
  };
}

function registerActivePane() {
  unregisterWindow = registerVisibleFileWindow("left", () => ({
    tab: 7,
    path: "/C/Projects/Quickthorn",
    generation: 2,
    git: { state: "current", branch: "main", markers: [null, null, null, "ignored"] },
    heldOffset: 0,
    offset: 0,
    len: 20,
  }));
}

beforeEach(() => {
  currentRulesResult = {
    rules: [ARCHIVES, LARGE],
    revision: "rev-1",
    status: "loaded",
    limits: LIMITS,
  };
  boundary.query.mockReset();
  boundary.dispatch.mockReset();
  boundary.query.mockImplementation(async (q: Query): Promise<QueryResult> => {
    if (q === "FileColorRules") {
      return { FileColorRules: structuredClone(currentRulesResult) };
    }
    if (typeof q === "object" && "FileColorPreview" in q) {
      const { rules } = q.FileColorPreview;
      for (const [idx, rule] of rules.entries()) {
        if (rule.newer_than === "10s") {
          const preview: FileColorPreviewResult = {
            issues: [{
              path: "file-colors.toml",
              rule_index: idx + 1,
              rule_id: rule.id,
              field: "newer_than",
              message: "Invalid age or age outside the limits",
              fix: "Use a whole number with m, h, d or w, from 1 minute to 3650 days.",
            }],
            window: null,
          };
          return { FileColorPreview: preview };
        }
      }
      return {
        FileColorPreview: {
          issues: [],
          window: makePreviewWindow(rules),
        },
      };
    }
    throw new Error(`Unexpected query: ${JSON.stringify(q)}`);
  });
  boundary.dispatch.mockImplementation(async (cmd: Command): Promise<QueryResult | null> => {
    if (typeof cmd === "object" && "SetFileColorRules" in cmd) {
      const saved: FileColorSaveResult = {
        revision: "rev-2",
        rules: cmd.SetFileColorRules.rules,
      };
      return { FileColorRulesSaved: saved };
    }
    return null;
  });
});

afterEach(() => {
  dispose?.();
  dispose = undefined;
  unregisterWindow?.();
  unregisterWindow = undefined;
  document.body.replaceChildren();
});

async function mountSection(props: { activeSide?: "left" | "right"; gitDimIgnored?: boolean } = {}) {
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(
    () =>
      createComponent(FileColorsSection, {
        activeSide: props.activeSide ?? "left",
        gitDimIgnored: props.gitDimIgnored ?? true,
      }),
    host,
  );
  await settle();
  return host;
}

describe("FileColorsSection", () => {
  it("lists rules in order, reorders with Alt+Up and updates the live preview before saving", async () => {
    registerActivePane();
    const host = await mountSection();

    const names = () =>
      Array.from(host.querySelectorAll('[data-testid="file-colors-rule-list"] .fc-rule__name')).map(
        (el) => el.textContent,
      );
    expect(names()).toEqual(["Archives", "Large files"]);
    expect(host.querySelector('[data-testid="file-colors-preview-row-1"]')?.getAttribute("data-file-color")).toBe("orange");
    expect(host.querySelector('[data-testid="file-colors-preview-row-1"] .fc-preview__rule')?.textContent).toContain("Archives");
    // Rule-column explanation lines for selection and git dimming
    expect(host.querySelector('[data-testid="file-colors-preview-row-2"] .fc-preview__explain')?.textContent).toBe("Selection text");
    expect(host.querySelector('[data-testid="file-colors-preview-row-3"] .fc-preview__explain')?.textContent).toBe("Git dimming");

    // Focus Large files and press Alt+ArrowUp
    const secondPick = host.querySelectorAll<HTMLButtonElement>(".fc-rule__pick")[1]!;
    secondPick.click();
    secondPick.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", altKey: true, bubbles: true }));
    await settle();

    expect(names()).toEqual(["Large files", "Archives"]);
    // Live preview reflects Large files winning on quickthorn-release.zip BEFORE saving
    expect(host.querySelector('[data-testid="file-colors-preview-row-1"]')?.getAttribute("data-file-color")).toBe("purple");
    expect(host.querySelector('[data-testid="file-colors-preview-row-1"] .fc-preview__rule')?.textContent).toContain("Large files");
    expect(boundary.dispatch).not.toHaveBeenCalled();

    // Save writes explicitly and shows Saving -> Saved only after core confirms
    let resolveSave!: (value: QueryResult) => void;
    boundary.dispatch.mockImplementationOnce(
      () => new Promise<QueryResult>((resolve) => { resolveSave = resolve; }),
    );
    host.querySelector<HTMLButtonElement>('[data-testid="file-colors-save"]')!.click();
    await settle();
    expect(host.querySelector('[data-testid="file-colors-status"]')?.textContent).toContain("Saving rules");

    resolveSave({ FileColorRulesSaved: { revision: "rev-2", rules: [LARGE, ARCHIVES] } });
    await settle();
    expect(host.querySelector('[data-testid="file-colors-status"]')?.textContent).toContain("Rules saved");
  });

  it("shows core validation with fix on invalid input and keeps Apply disabled until fixed", async () => {
    registerActivePane();
    const host = await mountSection();

    host.querySelector<HTMLButtonElement>('[data-testid="file-colors-action-edit"]')!.click();
    await settle();

    // Platform attribute hint explains unknown matches neither Yes nor No
    expect(host.textContent).toContain("Executable is unknown on Windows");
    expect(host.textContent).toContain("Unknown attributes match neither Yes nor No");
    // Only the 9 named palette slots are offered
    expect(host.querySelectorAll('input[name="file-color-slot"]')).toHaveLength(9);

    const withinInput = host.querySelector<HTMLInputElement>('input[name="newer_than"]')!;
    withinInput.value = "10s";
    withinInput.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();

    expect(host.querySelector('[data-testid="file-colors-error-newer_than"]')?.textContent).toContain("1 minute");
    expect(host.querySelector<HTMLButtonElement>('[data-testid="file-colors-apply"]')!.disabled).toBe(true);

    withinInput.value = "15m";
    withinInput.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();

    expect(host.querySelector('[data-testid="file-colors-error-newer_than"]')).toBeNull();
    expect(host.querySelector<HTMLButtonElement>('[data-testid="file-colors-apply"]')!.disabled).toBe(false);
  });

  it("keeps edits on conflict and requires confirmation before Reload from file drops them", async () => {
    registerActivePane();
    const host = await mountSection();

    // Toggle first rule to make draft dirty
    const toggle = host.querySelector<HTMLInputElement>('.fc-rule__switch input[type="checkbox"]')!;
    toggle.click();
    await settle();

    boundary.dispatch.mockRejectedValueOnce(
      new CoreError({
        kind: { FileColorRulesConflict: { expected: "rev-1", actual: "rev-9" } },
        target: "file-colors.toml",
        reason: "File colours changed on disk.",
        action: "Reload the rules and try again.",
      }),
    );

    host.querySelector<HTMLButtonElement>('[data-testid="file-colors-save"]')!.click();
    await settle();

    expect(host.querySelector('[data-testid="file-colors-notice"]')?.textContent).toContain("File changed on disk");
    expect(host.querySelector<HTMLInputElement>('.fc-rule__switch input[type="checkbox"]')!.checked).toBe(false);

    // Click Reload from file -> shows confirmation before dropping draft
    host.querySelector<HTMLButtonElement>('[data-testid="file-colors-notice-action"]')!.click();
    await settle();
    expect(host.querySelector('[data-testid="file-colors-confirm"]')).not.toBeNull();

    currentRulesResult = { rules: [LARGE], revision: "rev-9", status: "loaded", limits: LIMITS };
    host.querySelector<HTMLButtonElement>('[data-testid="file-colors-confirm-yes"]')!.click();
    await settle();

    expect(host.querySelector('[data-testid="file-colors-notice"]')).toBeNull();
    expect(Array.from(host.querySelectorAll(".fc-rule__name")).map((el) => el.textContent)).toEqual(["Large files"]);
  });

  it("shows broken-file banner and writes replace_unloadable only when Save rules runs", async () => {
    registerActivePane();
    currentRulesResult = {
      rules: [],
      revision: "broken-rev",
      status: { load_failed: { path: "file-colors.toml", message: "Unknown colour crimson" } },
      limits: LIMITS,
    };
    const host = await mountSection();

    expect(host.querySelector('[data-testid="file-colors-notice"]')?.textContent).toContain("Unknown colour crimson");
    expect(host.querySelector<HTMLButtonElement>('[data-testid="file-colors-add"]')!.disabled).toBe(true);
    expect(host.querySelector<HTMLButtonElement>('[data-testid="file-colors-save"]')!.disabled).toBe(true);

    host.querySelector<HTMLButtonElement>('[data-testid="file-colors-notice-action"]')!.click();
    await settle();
    expect(boundary.dispatch).not.toHaveBeenCalled();
    expect(host.querySelector<HTMLButtonElement>('[data-testid="file-colors-save"]')!.disabled).toBe(false);

    host.querySelector<HTMLButtonElement>('[data-testid="file-colors-save"]')!.click();
    await settle();
    expect(boundary.dispatch).toHaveBeenCalledWith({
      SetFileColorRules: {
        expected_revision: "broken-rev",
        rules: [],
        replace_unloadable: true,
        dry_run: false,
      },
    });
  });

  it("offers Add suggested rules on empty state as an unsaved draft and Reset to default with confirmation", async () => {
    registerActivePane();
    currentRulesResult = { rules: [], revision: "missing", status: "missing", limits: LIMITS };
    const host = await mountSection();

    expect(host.querySelector('[data-testid="file-colors-empty"]')).not.toBeNull();
    host.querySelector<HTMLButtonElement>('[data-testid="file-colors-suggest"]')!.click();
    await settle();

    expect(host.querySelectorAll(".fc-rule__name").length).toBeGreaterThan(0);
    expect(boundary.dispatch).not.toHaveBeenCalled();

    host.querySelector<HTMLButtonElement>('[data-testid="file-colors-reset"]')!.click();
    await settle();
    expect(host.querySelector('[data-testid="file-colors-confirm"]')).not.toBeNull();
    host.querySelector<HTMLButtonElement>('[data-testid="file-colors-confirm-yes"]')!.click();
    await settle();
    expect(host.querySelectorAll(".fc-rule__name")).toHaveLength(0);
    expect(boundary.dispatch).not.toHaveBeenCalled();
  });

  it("falls back to the Appearance sample listing when no active pane window is available", async () => {
    const host = await mountSection();
    expect(host.querySelector('[data-testid="file-colors-preview-fallback"]')).not.toBeNull();
    expect(host.textContent).toContain("README.md");
  });

  it("is reachable from Settings search via 'highlight' and focuses the rule list", async () => {
    expect(searchSettings("highlight").map((entry) => entry.id)).toContain("file-colors");
    expect(searchSettings("colour by file type").map((entry) => entry.id)).toContain("file-colors");
    expect(searchSettings("file-colors").map((entry) => entry.id)).toContain("file-colors");

    // jsdom lacks showModal
    HTMLDialogElement.prototype.showModal ??= function () { this.setAttribute("open", ""); };
    HTMLDialogElement.prototype.close ??= function () { this.removeAttribute("open"); };

    registerActivePane();
    const host = document.createElement("div");
    document.body.append(host);
    dispose = render(
      () =>
        createComponent(SettingsOverlay, {
          activeSide: "left",
          onDismissed: vi.fn(),
          onCommandRegistryChange: vi.fn(),
        }),
      host,
    );
    await settle();

    const searchInput = host.querySelector<HTMLInputElement>('[data-testid="settings-search-input"]')!;
    searchInput.value = "highlight";
    searchInput.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();

    host.querySelector<HTMLElement>('[data-testid="settings-search-result-file-colors"]')!.click();
    await settle();
    await new Promise((resolve) => setTimeout(resolve, 40));
    await settle();

    expect(host.querySelector('[data-testid="settings-section-file-colors"]')).not.toBeNull();
    const list = host.querySelector('[data-testid="file-colors-rule-list"]')!;
    expect(list.contains(document.activeElement) || document.activeElement === list).toBe(true);
  });

  it("shows the rule slot instead of Git dimming in Settings preview when Git is off and dim_ignored is on", async () => {
    HTMLDialogElement.prototype.showModal ??= function () { this.setAttribute("open", ""); };
    HTMLDialogElement.prototype.close ??= function () { this.removeAttribute("open"); };

    registerActivePane();
    const mountOverlay = async (gitSettings: { installed: boolean; enabled: boolean; dim_ignored: boolean }) => {
      dispose?.();
      document.body.replaceChildren();
      const host = document.createElement("div");
      document.body.append(host);
      dispose = render(
        () =>
          createComponent(SettingsOverlay, {
            activeSide: "left",
            initialSection: "file-colors",
            gitSettings,
            onDismissed: vi.fn(),
            onCommandRegistryChange: vi.fn(),
          }),
        host,
      );
      await settle();
      return host;
    };

    // Git off + dim_ignored on: ignored row keeps its colour slot and rule name, not "Git dimming".
    const gitOffHost = await mountOverlay({ installed: true, enabled: false, dim_ignored: true });
    const gitOffIgnoredRow = gitOffHost.querySelector('[data-testid="file-colors-preview-row-3"]')!;
    expect(gitOffIgnoredRow.getAttribute("data-file-color")).toBe("orange");
    expect(gitOffIgnoredRow.classList.contains("row--git-ignored")).toBe(false);
    expect(gitOffIgnoredRow.querySelector(".fc-preview__rule")?.textContent).toContain("Archives");
    expect(gitOffIgnoredRow.querySelector(".fc-preview__explain")).toBeNull();

    // Discriminating check: Git on + dim_ignored on dims the same ignored row.
    const gitOnHost = await mountOverlay({ installed: true, enabled: true, dim_ignored: true });
    const gitOnIgnoredRow = gitOnHost.querySelector('[data-testid="file-colors-preview-row-3"]')!;
    expect(gitOnIgnoredRow.classList.contains("row--git-ignored")).toBe(true);
    expect(gitOnIgnoredRow.querySelector(".fc-preview__explain")?.textContent).toBe("Git dimming");
  });
});
