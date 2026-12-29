import { describe, expect, it } from "vitest";
import type { CommandInfo, SettingsSnapshot } from "../generated/api";
import { shellOverlayForCommand, shouldExecuteFromPalette } from "../overlays/routing";
import {
  FN_BAR_COMMAND_IDS,
  FN_BAR_MENU_COMMAND_IDS,
  fnBarButtons,
  fnBarButtonTestId,
  fnBarHiddenFromSettings,
  fnBarMenuItems,
  fnBarMenuItemTestId,
} from "./fnBar";

function command(id: string, title: string, bindings: string[]): CommandInfo {
  return { id, title, bindings, category: "File", args_schema: {} };
}

/** A default-keymap-shaped registry covering the whole roster. */
const DEFAULT_REGISTRY: CommandInfo[] = [
  command("view.open", "View", ["F3"]),
  command("file.edit", "Edit", ["F4"]),
  command("file.copy", "Copy", ["F5"]),
  command("file.move", "Move", ["F6"]),
  command("file.mkdir", "New folder", ["F7"]),
  command("file.trash", "Delete", ["F8"]),
  command("shell.open_terminal", "Terminal", ["F9"]),
  command("find.start", "Find", ["Alt+F7"]),
  command("palette.open", "Command palette", ["Ctrl+P"]),
];

describe("fnBarButtons projector", () => {
  it("carries live titles and key-caps from the registry", () => {
    const buttons = fnBarButtons(DEFAULT_REGISTRY);
    expect(buttons.map((b) => b.id)).toEqual([...FN_BAR_COMMAND_IDS]);
    const copy = buttons.find((b) => b.id === "file.copy");
    expect(copy).toMatchObject({ title: "Copy", keyCap: "F5", testId: "fnbar-file-copy" });
    const find = buttons.find((b) => b.id === "find.start");
    expect(find).toMatchObject({ title: "Find", keyCap: "Alt+F7" });
  });

  it("reflects a rebound key-cap without code change", () => {
    const rebound = DEFAULT_REGISTRY.map((c) =>
      c.id === "file.copy" ? command(c.id, c.title, ["Ctrl+C"]) : c,
    );
    expect(fnBarButtons(rebound).find((b) => b.id === "file.copy")?.keyCap).toBe("Ctrl+C");
  });

  it("renders an unbound command with an empty cap and still keeps its id", () => {
    const unbound = DEFAULT_REGISTRY.map((c) =>
      c.id === "shell.open_terminal" ? command(c.id, c.title, []) : c,
    );
    const button = fnBarButtons(unbound).find((b) => b.id === "shell.open_terminal");
    expect(button).toMatchObject({ id: "shell.open_terminal", keyCap: "" });
  });

  it("falls back to the id when a roster command is absent from the registry", () => {
    const button = fnBarButtons([]).find((b) => b.id === "view.open");
    expect(button).toMatchObject({ id: "view.open", title: "view.open", keyCap: "" });
  });
});

describe("fn-bar dispatch classification", () => {
  it("routes overlay-opening buttons through the shared routing helper", () => {
    // palette.open and the overlay F-keys resolve to a shell overlay target,
    // exactly as the palette/chord path would — not a bare execute.
    expect(shellOverlayForCommand("palette.open")).toBe("palette");
    expect(shellOverlayForCommand("view.open")).toBe("viewer");
    expect(shellOverlayForCommand("find.start")).toBe("find");
  });

  it("treats plain file commands as execute-only (no overlay)", () => {
    for (const id of ["file.copy", "file.move", "file.mkdir", "file.trash", "file.edit"]) {
      expect(shouldExecuteFromPalette(id)).toBe(true);
      expect(shellOverlayForCommand(id)).toBeNull();
    }
  });

  it("routes every menu item through the routing helper to a real target", () => {
    // Settings opens the settings overlay; Themes is a valid execute-only action.
    expect(shellOverlayForCommand("ui.settings_open")).toBe("settings");
    expect(FN_BAR_MENU_COMMAND_IDS).toEqual([
      "ui.settings_open",
      "ui.help_open",
      "ui.theme_cycle",
    ]);
    for (const item of fnBarMenuItems(DEFAULT_REGISTRY)) {
      expect(shouldExecuteFromPalette(item.id)).toBe(true);
    }
  });
});

describe("test-id hooks", () => {
  it("derives stable dotted-id hooks", () => {
    expect(fnBarButtonTestId("view.open")).toBe("fnbar-view-open");
    expect(fnBarMenuItemTestId("ui.settings_open")).toBe("fnbar-menu-ui-settings-open");
  });
});

describe("fnBarHiddenFromSettings", () => {
  function snapshot(hidden: boolean): SettingsSnapshot {
    return {
      ui: { theme: "System", first_run_seen: false, pane_split_percent: 50, fn_bar_hidden: hidden },
    } as unknown as SettingsSnapshot;
  }

  it("defaults to visible when settings are absent", () => {
    expect(fnBarHiddenFromSettings(null)).toBe(false);
  });

  it("reflects the persisted flag", () => {
    expect(fnBarHiddenFromSettings(snapshot(true))).toBe(true);
    expect(fnBarHiddenFromSettings(snapshot(false))).toBe(false);
  });
});
