import { beforeEach, describe, expect, it, vi } from "vitest";

import type { SettingsSnapshot, SortDirection, SortKey } from "../generated/api";

const queryMock = vi.fn();
const dispatchMock = vi.fn();
vi.mock("../api", () => ({
  query: (...args: unknown[]) => queryMock(...args),
}));
vi.mock("../coreCommandGateway", () => ({
  dispatch: (...args: unknown[]) => dispatchMock(...args),
}));

const {
  createConfirmDeleteController,
  createConfirmTrashController,
  createRecordRecentFoldersController,
  createShowHiddenController,
  createSortKeyController,
  loadGeneralSettings,
  SORT_DIRECTION_OPTIONS,
  SORT_KEY_OPTIONS,
  sortDirectionWire,
  sortKeyWire,
  writeConfirmPermanentDelete,
  writeConfirmTrash,
  writeContextMenuMode,
  writeMouseBackButton,
  writeFnBarHidden,
  writeRecordRecentFolders,
  writeShowHidden,
  writeSortDirection,
  writeSortKey,
} = await import("./general");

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

describe("the sort wire spellings differ between reading and writing", () => {
  // `Query::Settings` answers the typed `SortKey`/`SortDirection` enums,
  // whose serde form is the variant name (`"Name"`, `"Asc"`).
  // `Command::UpdateSettings` carries the same fields as plain `String`s in
  // the settings file's own lowercase vocabulary (`"name"`, `"asc"`) — see
  // `quickthorn_core::settings::parse_sort_key`. A control that echoed the value it
  // read back would send `"Name"` and earn `SettingsInvalidChoice`.
  it("maps every read-side SortKey to its lowercase settings-file spelling", () => {
    const keys: SortKey[] = ["Name", "Ext", "Size", "Mtime"];
    expect(SORT_KEY_OPTIONS.map((option) => option.id)).toEqual(keys);
    expect(keys.map(sortKeyWire)).toEqual(["name", "ext", "size", "mtime"]);
    for (const key of keys) {
      expect(sortKeyWire(key)).not.toBe(key);
    }
  });

  it("maps every read-side SortDirection to its lowercase settings-file spelling", () => {
    const directions: SortDirection[] = ["Asc", "Desc"];
    expect(SORT_DIRECTION_OPTIONS.map((option) => option.id)).toEqual(directions);
    expect(directions.map(sortDirectionWire)).toEqual(["asc", "desc"]);
    for (const direction of directions) {
      expect(sortDirectionWire(direction)).not.toBe(direction);
    }
  });

  it("gives every option a label", () => {
    for (const option of [...SORT_KEY_OPTIONS, ...SORT_DIRECTION_OPTIONS]) {
      expect(option.label.length).toBeGreaterThan(0);
    }
  });
});

describe("loadGeneralSettings", () => {
  it("reads all four fields out of the stored snapshot, not their defaults", async () => {
    // Discriminating: every value differs from its schema default
    // (false / Name / Asc / true).
    const fixture = settingsFixture({
      ui: { first_run_seen: true, theme: "system", fn_bar_hidden: true, context_menu: "system", mouse_back_button: "parent" },
      panel: { show_hidden: true, sort_key: "Size", sort_direction: "Desc" },
      safety: { confirm_permanent_delete: false, confirm_trash: true },
      navigation: { record_recent_folders: false },
    });
    queryMock.mockResolvedValueOnce({ Settings: fixture });

    const loaded = await loadGeneralSettings();

    expect(queryMock).toHaveBeenCalledWith("Settings");
    expect(loaded).toEqual({
      showHidden: true,
      sortKey: "Size",
      sortDirection: "Desc",
      confirmPermanentDelete: false,
      // `GeneralSettings` grew `confirmTrash` alongside `confirm_trash` on
      // `SafetySettingsSnapshot` (os-trash delta) — added here rather than
      // dropped from the assertion, so the fixture's `confirm_trash: true`
      // is still checked, not merely tolerated.
      confirmTrash: true,
      fnBarHidden: true,
      contextMenuMode: "system",
      mouseBackButton: "parent",
      recordRecentFolders: false,
    });
  });
});

describe("writeMouseBackButton", () => {
  it("sends only `mouse_back_button` and answers what the store holds", async () => {
    queryMock.mockResolvedValueOnce({
      Settings: settingsFixture({
        ui: { first_run_seen: true, theme: "system", mouse_back_button: "parent" },
      }),
    });

    const stored = await writeMouseBackButton("parent");

    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { mouse_back_button: "parent" } });
    expect(stored).toBe("parent");
  });
});

describe("writeContextMenuMode", () => {
  it("sends only `context_menu` and answers what the store holds", async () => {
    queryMock.mockResolvedValueOnce({
      Settings: settingsFixture({
        ui: { first_run_seen: true, theme: "system", context_menu: "system" },
      }),
    });

    const stored = await writeContextMenuMode("system");

    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { context_menu: "system" } });
    expect(stored).toBe("system");
  });
});

describe("writeShowHidden", () => {
  it("sends only `show_hidden` and answers what the store holds", async () => {
    // Store refuses the flip and keeps `false`.
    queryMock.mockResolvedValueOnce({
      Settings: settingsFixture({
        panel: { show_hidden: false, sort_key: "Name", sort_direction: "Asc" },
      }),
    });

    const stored = await writeShowHidden(true);

    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { show_hidden: true } });
    expect(stored).toBe(false);
  });
});

describe("recent folder collection", () => {
  it("defaults to enabled for an older settings snapshot", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture() });
    expect((await loadGeneralSettings()).recordRecentFolders).toBe(true);
  });

  it("shows the persisted value after a rejected disable", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture({ navigation: { record_recent_folders: true } }) });
    expect(await writeRecordRecentFolders(false)).toBe(true);
    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { record_recent_folders: false } });
  });

  it("restores the control and keeps the error visible when persistence fails", async () => {
    const value = vi.fn();
    const error = vi.fn();
    const control = createRecordRecentFoldersController({ onValueChange: value, onError: error });
    control.initialize(true);
    dispatchMock.mockRejectedValueOnce(new Error("read-only settings file"));
    await control.set(false);
    expect(value).toHaveBeenLastCalledWith(true);
    expect(error).toHaveBeenLastCalledWith("read-only settings file");
  });
});

describe("writeFnBarHidden", () => {
  it("sends only `fn_bar_hidden` and answers what the store holds", async () => {
    // Store accepts the flip and reports it back.
    queryMock.mockResolvedValueOnce({
      Settings: settingsFixture({
        ui: { first_run_seen: true, theme: "system", fn_bar_hidden: true },
      }),
    });

    const stored = await writeFnBarHidden(true);

    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { fn_bar_hidden: true } });
    expect(stored).toBe(true);
  });
});

describe("writeSortKey", () => {
  it("sends the lowercase settings-file spelling, not the read-side variant name", async () => {
    queryMock.mockResolvedValueOnce({
      Settings: settingsFixture({
        panel: { show_hidden: false, sort_key: "Mtime", sort_direction: "Asc" },
      }),
    });

    const stored = await writeSortKey("Size");

    // The whole point of this test: `"size"`, never `"Size"`.
    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { sort_key: "size" } });
    // Discriminating: the store kept Mtime, so an echo of the argument fails.
    expect(stored).toBe("Mtime");
    expect(stored).not.toBe("Size");
  });
});

describe("writeSortDirection", () => {
  it("sends the lowercase settings-file spelling and re-reads the store", async () => {
    queryMock.mockResolvedValueOnce({
      Settings: settingsFixture({
        panel: { show_hidden: false, sort_key: "Name", sort_direction: "Asc" },
      }),
    });

    const stored = await writeSortDirection("Desc");

    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { sort_direction: "desc" } });
    expect(stored).toBe("Asc");
    expect(stored).not.toBe("Desc");
  });
});

describe("writeConfirmPermanentDelete", () => {
  it("sends only `confirm_permanent_delete` and answers what the store holds", async () => {
    queryMock.mockResolvedValueOnce({
      Settings: settingsFixture({ safety: { confirm_permanent_delete: true, confirm_trash: true } }),
    });

    const stored = await writeConfirmPermanentDelete(false);

    expect(dispatchMock).toHaveBeenCalledWith({
      UpdateSettings: { confirm_permanent_delete: false },
    });
    expect(stored).toBe(true);
  });
});

/**
 * The Config UI toggles confirm-trash (os-trash delta), mirroring
 * `writeConfirmPermanentDelete` exactly: same dispatch → re-query write path,
 * governed independently of `confirm_permanent_delete`.
 */
describe("writeConfirmTrash", () => {
  it("sends only `confirm_trash` and answers what the store holds", async () => {
    // Discriminating: the store keeps `confirm_permanent_delete` at its own
    // (differing) value, so a control that echoed the wrong field would show
    // up as a mismatch here, not just a coincidental pass.
    queryMock.mockResolvedValueOnce({
      Settings: settingsFixture({ safety: { confirm_permanent_delete: true, confirm_trash: false } }),
    });

    const stored = await writeConfirmTrash(false);

    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { confirm_trash: false } });
    expect(stored).toBe(false);
  });

  it("answers what the store actually holds, not the value that was sent", async () => {
    // The store refuses the flip and keeps `true`.
    queryMock.mockResolvedValueOnce({
      Settings: settingsFixture({ safety: { confirm_permanent_delete: true, confirm_trash: true } }),
    });

    const stored = await writeConfirmTrash(false);

    expect(stored).toBe(true);
    expect(stored).not.toBe(false);
  });
});

/**
 * The section's own wiring of the spec rule — "a refused value is not shown
 * as saved" — as `GeneralSection.tsx` actually builds it.
 */
describe("the General controls never display a value the store refused", () => {
  it("the sort-key list moves its highlight back to the stored key", async () => {
    let highlightIndex = -1;
    let errorMessage: string | null = null;
    const controller = createSortKeyController({
      onHighlightChange: (index) => {
        highlightIndex = index;
      },
      onApplied: () => {},
      onError: (message) => {
        errorMessage = message;
      },
    });
    controller.initialize("Name");
    const storedIndex = SORT_KEY_OPTIONS.findIndex((option) => option.id === "Name");
    const refusedIndex = SORT_KEY_OPTIONS.findIndex((option) => option.id === "Mtime");
    expect(refusedIndex).not.toBe(storedIndex);

    dispatchMock.mockRejectedValueOnce(
      new Error("invalid value `mtime` for key `panel.sort_key`"),
    );
    await controller.select(refusedIndex);

    expect(controller.highlightIndex()).toBe(storedIndex);
    expect(highlightIndex).toBe(storedIndex);
    expect(errorMessage).toMatch(/panel.sort_key/);
  });

  it("a refused toggle snaps the checkbox back to the stored value", async () => {
    let value: boolean | null = null;
    let errorMessage: string | null = null;
    const controller = createShowHiddenController({
      onValueChange: (next) => {
        value = next;
      },
      onError: (message) => {
        errorMessage = message;
      },
    });
    controller.initialize(false);

    dispatchMock.mockRejectedValueOnce(new Error("settings store I/O error"));
    await controller.set(true);

    // Discriminating: the refused value (true) differs from the stored one.
    expect(controller.value()).toBe(false);
    expect(value).toBe(false);
    expect(errorMessage).toMatch(/I\/O error/);
  });

  it("the permanent-delete confirmation is the setting this section owns, and reverts the same way", async () => {
    let value: boolean | null = null;
    const controller = createConfirmDeleteController({
      onValueChange: (next) => {
        value = next;
      },
      onError: () => {},
    });
    controller.initialize(true);

    dispatchMock.mockRejectedValueOnce(new Error("settings store I/O error"));
    await controller.set(false);

    // A safety prompt that appears disabled but is not would be the worst
    // version of this defect.
    expect(controller.value()).toBe(true);
    expect(value).toBe(true);
  });

  /**
   * Delta scenario "The Config UI toggles confirm-trash": the control is
   * keyboard-operable (a plain toggle, same as every other one here),
   * write-through-then-re-read, and a refused write keeps the prior
   * displayed value — the exact same contract `confirmPermanentDelete` has,
   * proven independently so the two controllers cannot be confused for one
   * another under the hood.
   */
  it("the trash confirmation is a setting this section owns too, and reverts the same way", async () => {
    let value: boolean | null = null;
    const controller = createConfirmTrashController({
      onValueChange: (next) => {
        value = next;
      },
      onError: () => {},
    });
    controller.initialize(true);

    dispatchMock.mockRejectedValueOnce(new Error("settings store I/O error"));
    await controller.set(false);

    expect(controller.value()).toBe(true);
    expect(value).toBe(true);
    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { confirm_trash: false } });
  });

  /** Round-trips through the store on a successful write — the "on" path the
   *  revert test above does not cover. */
  it("the trash confirmation round-trips through the store on a successful write", async () => {
    let value: boolean | null = null;
    const controller = createConfirmTrashController({
      onValueChange: (next) => {
        value = next;
      },
      onError: () => {},
    });
    controller.initialize(false);

    queryMock.mockResolvedValueOnce({
      Settings: settingsFixture({ safety: { confirm_permanent_delete: true, confirm_trash: true } }),
    });
    await controller.set(true);

    expect(controller.value()).toBe(true);
    expect(value).toBe(true);
  });
});
