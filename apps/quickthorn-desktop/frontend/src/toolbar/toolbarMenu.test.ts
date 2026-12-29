import { describe, expect, it } from "vitest";

import type { CommandInfo } from "../generated/api";
import {
  MORE_APPEARANCE_ACTION_ID,
  THEME_CYCLE_COMMAND_ID,
  TOOLBAR_MENU_ACTION_IDS,
  toolbarMenuActions,
} from "./toolbarMenu";

function command(id: string, title: string, bindings: string[]): CommandInfo {
  return { id, title, bindings, category: "Ui", args_schema: {} };
}

const REGISTRY: CommandInfo[] = [
  command("ui.settings_open", "Open Settings", ["Ctrl+,"]),
  command("ui.help_open", "Show Keyboard Shortcuts", ["F1"]),
  command("ui.theme_cycle", "Switch Theme", ["Ctrl+T"]),
];

describe("toolbar Settings popover actions", () => {
  it("keeps Open Settings and Keyboard Help in that order and drops theme-cycle from the roster", () => {
    expect(TOOLBAR_MENU_ACTION_IDS).toEqual(["ui.settings_open", "ui.help_open"]);
    expect(TOOLBAR_MENU_ACTION_IDS).not.toContain(THEME_CYCLE_COMMAND_ID);
    expect(THEME_CYCLE_COMMAND_ID).toBe("ui.theme_cycle");
    expect(MORE_APPEARANCE_ACTION_ID).toBe("settings.appearance");
  });

  it("derives titles and shortcut hints from the live registry, never a hardcoded label", () => {
    const actions = toolbarMenuActions(REGISTRY);
    expect(actions.map((item) => item.id)).toEqual([...TOOLBAR_MENU_ACTION_IDS]);
    expect(actions.map((item) => item.title)).toEqual([
      "Open Settings",
      "Show Keyboard Shortcuts",
    ]);
    expect(actions.map((item) => item.binding)).toEqual(["Ctrl+,", "F1"]);
    expect(actions.map((item) => item.icon)).toEqual(["gear", "keyboard"]);
  });

  it("omits a missing command instead of showing its raw id", () => {
    const withoutHelp = REGISTRY.filter((c) => c.id !== "ui.help_open");
    const actions = toolbarMenuActions(withoutHelp);
    expect(actions.map((item) => item.id)).toEqual(["ui.settings_open"]);
    expect(actions.some((item) => item.title === "ui.help_open")).toBe(false);
    expect(actions.some((item) => (item.id as string) === THEME_CYCLE_COMMAND_ID)).toBe(false);
  });

  it("omits the shortcut hint when the command is unbound, and never falls back to the id", () => {
    const unbound = [
      command("ui.settings_open", "Configure Quickthorn", []),
      command("ui.help_open", "Keyboard Help", []),
    ];
    const actions = toolbarMenuActions(unbound);
    expect(actions.map((item) => item.title)).toEqual(["Configure Quickthorn", "Keyboard Help"]);
    expect(actions.map((item) => item.binding)).toEqual([null, null]);
  });

  it("omits a registered command whose title is blank rather than showing the id", () => {
    const blank = [
      command("ui.settings_open", "   ", ["Ctrl+,"]),
      command("ui.help_open", "Keyboard Help", ["F1"]),
    ];
    expect(toolbarMenuActions(blank).map((item) => item.id)).toEqual(["ui.help_open"]);
  });

  it("does not project theme-cycle even when the registry still carries it", () => {
    const actions = toolbarMenuActions(REGISTRY);
    expect(actions.find((item) => (item.id as string) === THEME_CYCLE_COMMAND_ID)).toBeUndefined();
    expect(REGISTRY.some((c) => c.id === THEME_CYCLE_COMMAND_ID)).toBe(true);
  });
});
