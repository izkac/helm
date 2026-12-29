import { describe, expect, it } from "vitest";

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
    settingsMenuOpen: false,
  };
}

describe("shouldSuppressChords for the Settings popover", () => {
  it("suppresses workspace chords while only the Settings popover is open", () => {
    expect(shouldSuppressChords({ ...closed(), settingsMenuOpen: true })).toBe(true);
    expect(shouldSuppressChords(closed())).toBe(false);
  });
});
