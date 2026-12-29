import { readFileSync } from "node:fs";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { SettingsSnapshot, ViewerDefaultMode } from "../generated/api";

const queryMock = vi.fn();
const dispatchMock = vi.fn();
vi.mock("../api", () => ({
  query: (...args: unknown[]) => queryMock(...args),
}));
vi.mock("../coreCommandGateway", () => ({
  dispatch: (...args: unknown[]) => dispatchMock(...args),
}));

const {
  createEditorController,
  createF3WrapController,
  createQuickViewWrapController,
  createViewerModeController,
  formatExtensionsList,
  loadEditorDiagnostics,
  loadToolsSettings,
  matchesDetectedEditor,
  parseExtensionsInput,
  VIEWER_MODE_OPTIONS,
  writeEditor,
  writeEditorRules,
  writeF3Wrap,
  writeQuickViewWrap,
  writeViewerMode,
} = await import("./tools");

function settingsFixture(overrides: Partial<SettingsSnapshot> = {}): SettingsSnapshot {
  return {
    ui: { first_run_seen: true, theme: "system" },
    keymap: { preset: "quickthorn-default" },
    tools: { editor: "" },
    viewer: { default_mode: "auto", maximized_f3: false, wrap_f3: false, wrap_quick_view: false },
    panel: { show_hidden: false, sort_key: "Name", sort_direction: "Asc" },
    safety: { confirm_permanent_delete: true, confirm_trash: true },
    ...overrides,
  };
}

beforeEach(() => {
  queryMock.mockReset();
  dispatchMock.mockReset();
  dispatchMock.mockResolvedValue(null);
});

describe("VIEWER_MODE_OPTIONS", () => {
  it("names exactly the vocabulary `[viewer] default_mode` accepts, in the settings file's own lowercase spelling", () => {
    // The set is `quickthorn_core::settings::ViewerDefaultMode::parse` — auto |
    // text | hex, lowercase on the wire in both directions. `image` is
    // deliberately absent (a detection outcome, not a settable default).
    expect(VIEWER_MODE_OPTIONS.map((option) => option.id)).toEqual([
      "auto",
      "text",
      "hex",
    ]);
    for (const option of VIEWER_MODE_OPTIONS) {
      expect(option.id).toBe(option.id.toLowerCase());
      expect(option.label.length).toBeGreaterThan(0);
    }
  });
});

describe("loadToolsSettings", () => {
  it("reads saved editor, terminal, and viewer preferences", async () => {
    const fixture = settingsFixture({
      tools: { editor: "nvim", terminal: "kitty" },
      viewer: { default_mode: "hex", maximized_f3: false, wrap_f3: true, wrap_quick_view: false },
    });
    queryMock.mockResolvedValueOnce({ Settings: fixture });

    const loaded = await loadToolsSettings();

    expect(queryMock).toHaveBeenCalledWith("Settings");
    expect(loaded).toEqual({
      editor: "nvim",
      terminal: "kitty",
      shell: "",
      editorRules: [],
      openCreatedFileInEditor: false,
      remoteEditSyncMode: "prompt",
      remoteEditMaxBytes: 64 * 1024 * 1024,
      viewerMode: "hex",
      wrapF3: true,
      wrapQuickView: false,
    });
  });
});

describe("editor rules and diagnostics helpers", () => {
  it("normalizes and deduplicates extension lists cleanly", () => {
    expect(parseExtensionsInput("*.RS, .Md ; toml rs")).toEqual(["rs", "md", "toml"]);
    expect(formatExtensionsList(["rs", "md"])).toBe(".rs, .md");
  });

  it("matches detected editor chips against either command or program path", () => {
    const chip = {
      command: '"C:\\Program Files\\Notepad++\\notepad++.exe"',
      program: "C:\\Program Files\\Notepad++\\notepad++.exe",
    };
    expect(matchesDetectedEditor(chip.command, chip)).toBe(true);
    expect(matchesDetectedEditor(chip.program.toLowerCase(), chip)).toBe(true);
    expect(matchesDetectedEditor("", chip)).toBe(false);
    expect(matchesDetectedEditor("notepad.exe", chip)).toBe(false);
  });

  it("queries EditorDiagnostics through core", async () => {
    const expected = {
      detected: [{ id: "notepad", name: "Notepad", command: "notepad.exe", program: "notepad.exe", args: [] }],
      validation: {
        source: "platform_default",
        status: "valid",
        program: "notepad.exe",
        resolved_path: "C:\\Windows\\System32\\notepad.exe",
        args: [],
        message: "Automatic (platform default): C:\\Windows\\System32\\notepad.exe",
      },
      rule_validations: [],
    };
    queryMock.mockResolvedValueOnce({ EditorDiagnostics: expected });

    const diag = await loadEditorDiagnostics("");
    expect(queryMock).toHaveBeenCalledWith({ EditorDiagnostics: { command: "" } });
    expect(diag).toEqual(expected);
  });

  it("persists editor_rules through UpdateSettings and returns stored readback", async () => {
    const rules = [{ extensions: ["rs", "toml"], editor: "code --reuse-window" }];
    queryMock.mockResolvedValueOnce({
      Settings: settingsFixture({ tools: { editor: "", editor_rules: rules } }),
    });

    const stored = await writeEditorRules(rules);
    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { editor_rules: rules } });
    expect(stored).toEqual(rules);
  });
});

describe("writeEditor", () => {
  it("sends only `editor` and answers the value the store actually holds", async () => {
    // The store keeps "vi" — different from what was written, so a version
    // that echoed its argument fails here.
    queryMock.mockResolvedValueOnce({
      Settings: settingsFixture({ tools: { editor: "vi" } }),
    });

    const stored = await writeEditor("nvim");

    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { editor: "nvim" } });
    expect(queryMock).toHaveBeenCalledWith("Settings");
    expect(stored).toBe("vi");
    expect(stored).not.toBe("nvim");
  });

  it("writes the empty string as a real value — empty uses the automatic fallback order", async () => {
    queryMock.mockResolvedValueOnce({
      Settings: settingsFixture({ tools: { editor: "" } }),
    });

    const stored = await writeEditor("");

    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { editor: "" } });
    expect(stored).toBe("");
  });

  it("explains the full automatic editor fallback order", () => {
    const source = readFileSync(new URL("./ToolsSection.tsx", import.meta.url), "utf8");
    expect(source).toContain("Automatic: VISUAL, EDITOR, then the platform default");
  });
});

describe("writeViewerMode", () => {
  it("sends the lowercase wire spelling under `default_mode` and re-reads the store", async () => {
    queryMock.mockResolvedValueOnce({
      Settings: settingsFixture({
        viewer: { default_mode: "text", maximized_f3: false, wrap_f3: false, wrap_quick_view: false },
      }),
    });

    const stored: ViewerDefaultMode = await writeViewerMode("hex");

    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { default_mode: "hex" } });
    // Discriminating: the store kept "text", not the requested "hex".
    expect(stored).toBe("text");
    expect(stored).not.toBe("hex");
  });
});

/**
 * The section's own wiring of the spec rule — "a refused value is not shown
 * as saved" — as `ToolsSection.tsx` actually builds it, not just as the
 * generic controller implements it. A future edit that hand-rolled a
 * controller here would pass `setting-controls.test.ts` and fail these.
 */
describe("the Tools controls never display a value the store refused", () => {
  it("the viewer-mode list moves its highlight back to the stored mode", async () => {
    let highlightIndex = -1;
    let applied: string | null = null;
    let errorMessage: string | null = null;
    const controller = createViewerModeController({
      onHighlightChange: (index) => {
        highlightIndex = index;
      },
      onApplied: (mode) => {
        applied = mode;
      },
      onError: (message) => {
        errorMessage = message;
      },
    });
    controller.initialize("auto");
    const storedIndex = VIEWER_MODE_OPTIONS.findIndex((option) => option.id === "auto");
    const refusedIndex = VIEWER_MODE_OPTIONS.findIndex((option) => option.id === "hex");
    // Discriminating: the refused row is a different row from the stored one.
    expect(refusedIndex).not.toBe(storedIndex);

    dispatchMock.mockRejectedValueOnce(
      new Error("invalid value `hex` for key `viewer.default_mode`"),
    );
    await controller.select(refusedIndex);

    expect(controller.highlightIndex()).toBe(storedIndex);
    expect(highlightIndex).toBe(storedIndex);
    expect(errorMessage).toMatch(/viewer.default_mode/);
    expect(applied).toBeNull();
  });

  it("the editor field falls back to the stored command when the write is refused", async () => {
    let draft = "";
    let errorMessage: string | null = null;
    const controller = createEditorController({
      onDraftChange: (value) => {
        draft = value;
      },
      onStoredChange: () => {},
      onError: (message) => {
        errorMessage = message;
      },
    });
    controller.initialize("vi");

    controller.setDraft("nvim");
    expect(controller.draft()).toBe("nvim"); // typing is never blocked
    dispatchMock.mockRejectedValueOnce(new Error("settings store I/O error"));
    await controller.submit();

    // Discriminating: the refused draft differs from the stored value.
    expect(controller.draft()).toBe("vi");
    expect(draft).toBe("vi");
    expect(errorMessage).toMatch(/I\/O error/);
  });
});

describe("viewer wrap settings", () => {
  it("writes each typed patch independently and returns stored readback", async () => {
    queryMock
      .mockResolvedValueOnce({
        Settings: settingsFixture({
          viewer: { default_mode: "auto", maximized_f3: false, wrap_f3: false, wrap_quick_view: true },
        }),
      })
      .mockResolvedValueOnce({
        Settings: settingsFixture({
          viewer: { default_mode: "auto", maximized_f3: false, wrap_f3: true, wrap_quick_view: false },
        }),
      });

    await expect(writeF3Wrap(true)).resolves.toBe(false);
    await expect(writeQuickViewWrap(true)).resolves.toBe(false);
    expect(dispatchMock.mock.calls).toEqual([
      [{ UpdateSettings: { wrap_f3: true } }],
      [{ UpdateSettings: { wrap_quick_view: true } }],
    ]);
  });

  it("restores each stored value and reports the exact core refusal", async () => {
    let f3Value = false;
    let quickValue = true;
    const errors: Array<string | null> = [];
    const f3 = createF3WrapController({
      onValueChange: (value) => {
        f3Value = value;
      },
      onError: (message) => errors.push(message),
    });
    const quick = createQuickViewWrapController({
      onValueChange: (value) => {
        quickValue = value;
      },
      onError: (message) => errors.push(message),
    });
    f3.initialize(false);
    quick.initialize(true);

    const f3Reason = "settings store I/O error at `settings.toml`: read-only file system";
    const quickReason = "settings store I/O error at `settings.toml`: permission denied";
    dispatchMock
      .mockRejectedValueOnce(new Error(f3Reason))
      .mockRejectedValueOnce(new Error(quickReason));

    await f3.toggle();
    await quick.toggle();

    expect(f3.value()).toBe(false);
    expect(f3Value).toBe(false);
    expect(quick.value()).toBe(true);
    expect(quickValue).toBe(true);
    expect(errors).toContain(f3Reason);
    expect(errors).toContain(quickReason);
  });

  it("renders two distinct labeled native checkboxes in the Tools tab order", () => {
    const source = readFileSync(new URL("./ToolsSection.tsx", import.meta.url), "utf8");
    expect(source).toContain('for="tools-wrap-f3"');
    expect(source).toContain('id="tools-wrap-f3"');
    expect(source).toContain('data-testid="tools-wrap-f3"');
    expect(source).toContain('for="tools-wrap-quick-view"');
    expect(source).toContain('id="tools-wrap-quick-view"');
    expect(source).toContain('data-testid="tools-wrap-quick-view"');
    expect(source).toContain('id="tools-open-created-file-in-editor"');
    expect(source.match(/type="checkbox"/g)).toHaveLength(3);
    expect(source.indexOf('id="tools-wrap-f3"')).toBeLessThan(
      source.indexOf('id="tools-wrap-quick-view"'),
    );
  });
});
