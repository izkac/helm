import { describe, expect, it, vi } from "vitest";

import { routeExecutedShellOverlay, shellOverlayForCommand } from "./routing";
import { shouldSuppressChords, type OverlayChordState } from "./suppress";

const CLOSED: OverlayChordState = {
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

describe("file tool shell routing", () => {
  it("routes the two UI entry commands to their own dialogs", () => {
    expect(shellOverlayForCommand("file.properties")).toBe("file-properties");
    expect(shellOverlayForCommand("file.open_with")).toBe("open-with");
    expect(shellOverlayForCommand("file.copy_path")).toBeNull();
    expect(shellOverlayForCommand("file.copy_names")).toBeNull();
  });

  it("opens exactly the routed target from the shared post-execute route", () => {
    for (const [id, target] of [
      ["file.properties", "file-properties"],
      ["file.open_with", "open-with"],
    ] as const) {
      const open = vi.fn();
      expect(routeExecutedShellOverlay(id, open)).toBe(target);
      expect(open).toHaveBeenCalledTimes(1);
      expect(open).toHaveBeenCalledWith(target);
    }
  });
});

describe("chord isolation while a file tool dialog owns focus", () => {
  it("suppresses workspace chords, and only while the dialog is open", () => {
    expect(shouldSuppressChords(CLOSED)).toBe(false);
    expect(shouldSuppressChords({ ...CLOSED, fileToolOpen: false })).toBe(false);
    expect(shouldSuppressChords({ ...CLOSED, fileToolOpen: true })).toBe(true);
  });
});
