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
  };
}

describe("shouldSuppressChords for transfer details", () => {
  it("suppresses workspace chords while only the transfer details dialog is open", () => {
    expect(shouldSuppressChords({ ...closed(), transferDetailsOpen: true })).toBe(true);
    expect(shouldSuppressChords(closed())).toBe(false);
  });

  it("does not treat an omitted transferDetailsOpen flag as open", () => {
    const state = closed();
    expect("transferDetailsOpen" in state ? state.transferDetailsOpen : undefined).toBeUndefined();
    expect(shouldSuppressChords(state)).toBe(false);
  });
});
