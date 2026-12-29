import { describe, expect, it, vi } from "vitest";

import type { CommandInfo } from "../generated/api";
import { fnBarMenuItems, FN_BAR_MENU_COMMAND_IDS } from "../fnbar/fnBar";
import { createHelpFocusRestorer, createHelpOverlayLifecycle } from "./helpFocus";
import { shellOverlayForCommand } from "./routing";
import { shouldSuppressChords, type OverlayChordState } from "./suppress";

function closed(): OverlayChordState {
  return {
    introOpen: false,
    namePromptOpen: false,
    paletteOpen: false,
    helpOpen: false,
    hotlistOpen: false,
    historyOpen: false,
    locationsOpen: false,
    settingsOpen: false,
    confirmDeleteOpen: false,
    viewerOpen: false,
    findOpen: false,
    multiRenameOpen: false,
    connectionsOpen: false,
    contextMenuOpen: false,
  };
}

function command(id: string, title: string): CommandInfo {
  return { id, title, category: "Ui", bindings: [], args_schema: {} };
}

describe("Help shell lifecycle", () => {
  it("routes ui.help_open to Help and suppresses workspace chords while only Help is open", () => {
    expect(shellOverlayForCommand("ui.help_open")).toBe("help");
    expect(shouldSuppressChords({ ...closed(), helpOpen: true })).toBe(true);
    expect(shouldSuppressChords(closed())).toBe(false);
  });

  it("keeps chords suppressed in the Help → Keymap gap where neither modal is open", () => {
    expect(shouldSuppressChords({ ...closed(), helpHandoffActive: true })).toBe(true);
    expect(shouldSuppressChords({ ...closed(), helpHandoffActive: false })).toBe(false);
  });

  it("restores the exact captured pane list, with the active-pane helper as fallback", () => {
    const left = { isConnected: true, focus: vi.fn() };
    const right = { isConnected: true, focus: vi.fn() };
    const fallback = vi.fn();
    const restorer = createHelpFocusRestorer({
      findPaneRows: (side) => (side === "left" ? left : right),
      fallback,
    });

    restorer.capture("right");
    restorer.restore("left");
    expect(right.focus).toHaveBeenCalledOnce();
    expect(left.focus).not.toHaveBeenCalled();
    expect(fallback).not.toHaveBeenCalled();

    right.isConnected = false;
    restorer.capture("right");
    restorer.restore("left");
    expect(fallback).toHaveBeenCalledWith("left");
  });

  it("restores a menu-originated control, and falls back to the pane when it is gone", () => {
    const rows = { isConnected: true, focus: vi.fn() };
    const trigger = { isConnected: true, focus: vi.fn() };
    const fallback = vi.fn();
    const restorer = createHelpFocusRestorer({
      findPaneRows: () => rows,
      activeControl: () => trigger,
      fallback,
    });

    restorer.capture("left");
    restorer.restore("left");
    expect(trigger.focus).toHaveBeenCalledOnce();
    expect(rows.focus).not.toHaveBeenCalled();

    trigger.isConnected = false;
    restorer.capture("left");
    restorer.restore("left");
    expect(rows.focus).toHaveBeenCalledOnce();
    expect(fallback).not.toHaveBeenCalled();
  });

  it("keeps the first origin across a Keymap handoff instead of recapturing", () => {
    const trigger = { isConnected: true, focus: vi.fn() };
    let focused: { isConnected: boolean; focus: () => void } | null = trigger;
    const capture = vi.fn();
    const restore = vi.fn();
    let open = false;
    const lifecycle = createHelpOverlayLifecycle({
      getOpen: () => open,
      setOpen: (next) => {
        open = next;
      },
      capture,
      restore,
    });

    lifecycle.open();
    expect(capture).toHaveBeenCalledOnce();

    lifecycle.closeForHandoff();
    expect(open).toBe(false);
    expect(restore).not.toHaveBeenCalled();

    focused = null;
    lifecycle.reopen();
    expect(open).toBe(true);
    expect(capture).toHaveBeenCalledOnce();
    expect(focused).toBeNull();

    lifecycle.close();
    expect(restore).toHaveBeenCalledOnce();
  });
});

describe("fn-bar live menu", () => {
  it("projects the ordered Settings, Keyboard Help, and Themes titles from the live registry", () => {
    const registry = [
      command("ui.theme_cycle", "Cycle live theme"),
      command("ui.help_open", "Live keyboard reference"),
      command("ui.settings_open", "Configure Quickthorn"),
    ];
    expect(FN_BAR_MENU_COMMAND_IDS).toEqual([
      "ui.settings_open",
      "ui.help_open",
      "ui.theme_cycle",
    ]);
    expect(fnBarMenuItems(registry)).toEqual([
      { id: "ui.settings_open", label: "Configure Quickthorn" },
      { id: "ui.help_open", label: "Live keyboard reference" },
      { id: "ui.theme_cycle", label: "Cycle live theme" },
    ]);
  });

  it("uses the stable command id when a registry command is missing", () => {
    expect(fnBarMenuItems([])).toEqual(
      FN_BAR_MENU_COMMAND_IDS.map((id) => ({ id, label: id })),
    );
  });
});
