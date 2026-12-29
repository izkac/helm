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
    addNetworkLocationOpen: false,
    settingsOpen: false,
    confirmDeleteOpen: false,
    viewerOpen: false,
    findOpen: false,
    multiRenameOpen: false,
    connectionsOpen: false,
    contextMenuOpen: false,
  };
}

describe("shouldSuppressChords", () => {
  it("lets chords through when nothing owns focus", () => {
    expect(shouldSuppressChords(closed())).toBe(false);
  });

  it.each([
    ["intro", { introOpen: true }],
    ["name prompt", { namePromptOpen: true }],
    ["palette", { paletteOpen: true }],
    ["hotlist", { hotlistOpen: true }],
    ["history", { historyOpen: true }],
    ["locations", { locationsOpen: true }],
    ["add network location", { addNetworkLocationOpen: true }],
    ["settings", { settingsOpen: true }],
    ["permanent-delete confirmation", { confirmDeleteOpen: true }],
    ["viewer", { viewerOpen: true }],
    ["find", { findOpen: true }],
    ["multi-rename", { multiRenameOpen: true }],
    ["connections", { connectionsOpen: true }],
    ["context menu", { contextMenuOpen: true }],
  ] as const)("suppresses chords while the %s owns focus", (_label, patch) => {
    expect(shouldSuppressChords({ ...closed(), ...patch })).toBe(true);
  });

  /**
   * Discriminating fixture: only one flag is true at a time in the cases
   * above; this one proves any single open overlay is enough — a regression
   * that ORs only intro+name-prompt would still pass those rows.
   */
  it("suppresses when only the palette is open among overlays", () => {
    const state = closed();
    state.paletteOpen = true;
    expect(shouldSuppressChords(state)).toBe(true);
    expect(
      state.introOpen ||
        state.namePromptOpen ||
        state.hotlistOpen ||
        state.historyOpen ||
        state.locationsOpen ||
        state.settingsOpen ||
        state.viewerOpen ||
        state.findOpen ||
        state.multiRenameOpen ||
        state.connectionsOpen,
    ).toBe(false);
  });

  it("suppresses when only the locations overlay is open", () => {
    const state = closed();
    state.locationsOpen = true;
    expect(shouldSuppressChords(state)).toBe(true);
    expect(
      state.introOpen ||
        state.namePromptOpen ||
        state.paletteOpen ||
        state.hotlistOpen ||
        state.historyOpen ||
        state.settingsOpen ||
        state.viewerOpen ||
        state.findOpen ||
        state.multiRenameOpen ||
        state.connectionsOpen,
    ).toBe(false);
  });

  it("suppresses when only the add-network-location dialog is open", () => {
    const state = closed();
    state.addNetworkLocationOpen = true;
    expect(shouldSuppressChords(state)).toBe(true);
    expect(
      state.introOpen ||
        state.namePromptOpen ||
        state.paletteOpen ||
        state.hotlistOpen ||
        state.historyOpen ||
        state.locationsOpen ||
        state.settingsOpen ||
        state.confirmDeleteOpen ||
        state.viewerOpen ||
        state.findOpen ||
        state.multiRenameOpen ||
        state.connectionsOpen ||
        state.contextMenuOpen,
    ).toBe(false);
  });

  /** Config UI overlay (group 3) — same discriminating shape as the
   *  locations case above: proves settingsOpen alone is sufficient, not
   *  merely along for the ride with some other flag. */
  it("suppresses when only the settings overlay is open", () => {
    const state = closed();
    state.settingsOpen = true;
    expect(shouldSuppressChords(state)).toBe(true);
    expect(
      state.introOpen ||
        state.namePromptOpen ||
        state.paletteOpen ||
        state.hotlistOpen ||
        state.historyOpen ||
        state.locationsOpen ||
        state.viewerOpen ||
        state.findOpen ||
        state.multiRenameOpen ||
        state.connectionsOpen,
    ).toBe(false);
  });

  /**
   * The permanent-delete prompt (group 7) is the one overlay that is raised
   * *by* a workspace chord, which makes the leak concrete rather than
   * theoretical: a second press of the same chord while the prompt is open
   * would queue a second refusal behind the first, and any cursor/selection
   * chord would move what a confirmed delete then resolves to. Same
   * discriminating shape as the settings case — this one flag alone must be
   * enough.
   */
  it("suppresses when only the permanent-delete confirmation is open", () => {
    const state = closed();
    state.confirmDeleteOpen = true;
    expect(shouldSuppressChords(state)).toBe(true);
    expect(
      state.introOpen ||
        state.namePromptOpen ||
        state.paletteOpen ||
        state.hotlistOpen ||
        state.historyOpen ||
        state.locationsOpen ||
        state.settingsOpen ||
        state.viewerOpen ||
        state.findOpen ||
        state.multiRenameOpen ||
        state.connectionsOpen,
    ).toBe(false);
  });

  /**
   * F3 viewer (group 2) — workspace chords must not leak while the modal
   * owns focus. Same discriminating shape: viewerOpen alone is enough.
   * Quick-view (Ctrl+Q) is a different surface and must NOT set this flag.
   */
  it("suppresses when only the viewer overlay is open", () => {
    const state = closed();
    state.viewerOpen = true;
    expect(shouldSuppressChords(state)).toBe(true);
    expect(
      state.introOpen ||
        state.namePromptOpen ||
        state.paletteOpen ||
        state.hotlistOpen ||
        state.historyOpen ||
        state.locationsOpen ||
        state.settingsOpen ||
        state.confirmDeleteOpen ||
        state.findOpen ||
        state.multiRenameOpen ||
        state.connectionsOpen,
    ).toBe(false);
  });

  /**
   * Alt+F7 find panel — workspace chords must not leak while the form /
   * results own focus. Same discriminating shape: findOpen alone is enough.
   */
  it("suppresses when only the find overlay is open", () => {
    const state = closed();
    state.findOpen = true;
    expect(shouldSuppressChords(state)).toBe(true);
    expect(
      state.introOpen ||
        state.namePromptOpen ||
        state.paletteOpen ||
        state.hotlistOpen ||
        state.historyOpen ||
        state.locationsOpen ||
        state.settingsOpen ||
        state.confirmDeleteOpen ||
        state.viewerOpen ||
        state.multiRenameOpen ||
        state.connectionsOpen,
    ).toBe(false);
  });

  /**
   * Ctrl+M multi-rename — workspace chords must not leak while rule inputs
   * / preview own focus. Same discriminating shape: multiRenameOpen alone
   * is enough.
   */
  it("suppresses when only the multi-rename overlay is open", () => {
    const state = closed();
    state.multiRenameOpen = true;
    expect(shouldSuppressChords(state)).toBe(true);
    expect(
      state.introOpen ||
        state.namePromptOpen ||
        state.paletteOpen ||
        state.hotlistOpen ||
        state.historyOpen ||
        state.locationsOpen ||
        state.settingsOpen ||
        state.confirmDeleteOpen ||
        state.viewerOpen ||
        state.findOpen ||
        state.connectionsOpen,
    ).toBe(false);
  });

  /**
   * Connection manager — workspace chords must not leak while the form /
   * list / TOFU prompt own focus. Same discriminating shape:
   * connectionsOpen alone is enough.
   */
  it("suppresses when only the connections overlay is open", () => {
    const state = closed();
    state.connectionsOpen = true;
    expect(shouldSuppressChords(state)).toBe(true);
    expect(
      state.introOpen ||
        state.namePromptOpen ||
        state.paletteOpen ||
        state.hotlistOpen ||
        state.historyOpen ||
        state.locationsOpen ||
        state.settingsOpen ||
        state.confirmDeleteOpen ||
        state.viewerOpen ||
        state.findOpen ||
        state.multiRenameOpen,
    ).toBe(false);
  });
});
