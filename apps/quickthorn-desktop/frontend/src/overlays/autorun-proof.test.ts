import { describe, expect, it } from "vitest";

import type { CommandInfo, LocationInfo, ThemeChoice, WorkspaceSnapshot } from "../generated/api";
import {
  activePanePath,
  configUiAutorunSucceeded,
  locationsAutorunSucceeded,
  overlaysAutorunSucceeded,
  pickLocationDifferingFrom,
  pickRebindableCommand,
  pickThemeDifferingFrom,
  pickUnboundChord,
  findAutorunSucceeded,
  multiRenameAutorunSucceeded,
  connectionsAutorunSucceeded,
  quickViewAutorunSucceeded,
  viewerAutorunSucceeded,
  type ConfigUiObservation,
  type FindAutorunObservation,
  type MultiRenameAutorunObservation,
  type ConnectionsAutorunObservation,
  type QuickViewAutorunObservation,
  type ViewerAutorunObservation,
} from "./autorun-proof";

describe("overlaysAutorunSucceeded", () => {
  it("passes when the hotlist grew", () => {
    expect(overlaysAutorunSucceeded(0, 1)).toBe(true);
    expect(overlaysAutorunSucceeded(2, 3)).toBe(true);
  });

  it("fails when the count did not grow (dialog-only / no-op execute)", () => {
    expect(overlaysAutorunSucceeded(0, 0)).toBe(false);
    expect(overlaysAutorunSucceeded(1, 1)).toBe(false);
    expect(overlaysAutorunSucceeded(2, 1)).toBe(false);
  });
});

describe("pickLocationDifferingFrom", () => {
  // Discriminating fixture: losers share the current path; only one root
  // differs — a bug that returned the first entry would pick the loser.
  const fixture: LocationInfo[] = [
    {
      id: "stay",
      label: "Stay",
      kind: "Local",
      root: "/tmp/e2e/src",
      availability: "Available",
    },
    {
      id: "sys-root",
      label: "Root",
      kind: "System",
      root: "/",
      availability: "Available",
    },
    {
      id: "also-stay",
      label: "Also",
      kind: "Local",
      root: "/tmp/e2e/src",
      availability: "Available",
    },
  ];

  it("returns the first location whose root differs from the current path", () => {
    const picked = pickLocationDifferingFrom(fixture, "/tmp/e2e/src");
    expect(picked).not.toBeNull();
    expect(picked!.id).toBe("sys-root");
    expect(picked!.root).toBe("/");
    expect(picked!.root).not.toBe("/tmp/e2e/src");
  });

  it("returns null when every location is already the current path", () => {
    expect(
      pickLocationDifferingFrom(
        [
          {
            id: "a",
            label: "A",
            kind: "Local",
            root: "/same",
            availability: "Available",
          },
          {
            id: "b",
            label: "B",
            kind: "Local",
            root: "/same",
            availability: "Available",
          },
        ],
        "/same",
      ),
    ).toBeNull();
  });
});

describe("locationsAutorunSucceeded", () => {
  it("passes when the pane path equals the chosen root and differs from before", () => {
    expect(locationsAutorunSucceeded("/tmp/e2e/src", "/", "/")).toBe(true);
  });

  it("fails when navigate was skipped (path unchanged) — dialog-only must not pass", () => {
    // Guard: openLocation never ran / locations.open was a no-op.
    expect(locationsAutorunSucceeded("/tmp/e2e/src", "/tmp/e2e/src", "/")).toBe(
      false,
    );
  });

  it("fails when the pane landed somewhere other than the chosen root", () => {
    expect(locationsAutorunSucceeded("/tmp/e2e/src", "/home", "/")).toBe(false);
  });
});

describe("activePanePath", () => {
  const workspace: WorkspaceSnapshot = {
    active_side: "left",
    left: {
      side: "left",
      active_tab: 1,
      tabs: [
        { tab: 0, path: "/wrong", route: { kind: "file", path: "/wrong" }, sort_key: "Name", sort_direction: "Asc", total: 0 },
        { tab: 1, path: "/tmp/e2e/src", route: { kind: "file", path: "/tmp/e2e/src" }, sort_key: "Name", sort_direction: "Asc", total: 3 },
      ],
    },
    right: {
      side: "right",
      active_tab: 0,
      tabs: [
        { tab: 0, path: "/other", route: { kind: "file", path: "/other" }, sort_key: "Name", sort_direction: "Asc", total: 0 },
      ],
    },
  };

  it("reads the active tab path for the named pane", () => {
    expect(activePanePath(workspace, "left")).toBe("/tmp/e2e/src");
    expect(activePanePath(workspace, "right")).toBe("/other");
  });

  it("returns null when the active tab is missing", () => {
    expect(
      activePanePath(
        {
          ...workspace,
          left: { side: "left", active_tab: 99, tabs: workspace.left.tabs },
        },
        "left",
      ),
    ).toBeNull();
  });
});

describe("pickThemeDifferingFrom", () => {
  // Discriminating fixture: the first two candidates are both losers for
  // different reasons — "system" resolves to *no* `data-theme` attribute
  // (ADR-0049), and "dark" is what is already stored — so a picker that
  // simply returned `options[0]`, or the first entry that is not `current`,
  // would pick a value the autorun cannot assert on.
  const options: ThemeChoice[] = ["system", "dark", "light", "night-quickthorn"];

  it("skips system and the stored theme, returning a theme with its own attribute", () => {
    const picked = pickThemeDifferingFrom(options, "dark");
    expect(picked).toBe("light");
    expect(picked).not.toBe("system");
    expect(picked).not.toBe("dark");
  });

  it("picks a different theme when the stored one sits later in the list", () => {
    expect(pickThemeDifferingFrom(options, "light")).toBe("dark");
  });

  it("returns null when no explicit theme other than the stored one exists", () => {
    expect(pickThemeDifferingFrom(["system", "dark"], "dark")).toBeNull();
  });
});

describe("pickUnboundChord", () => {
  // Discriminating fixture: the first candidate IS bound (to the second
  // command, not the first — so a lookup that only checked `commands[0]`
  // would also wrongly accept it), and only the second candidate is free.
  const commands: Pick<CommandInfo, "id" | "bindings">[] = [
    { id: "nav.parent", bindings: ["Backspace", "Ctrl+PgUp"] },
    { id: "panel.switch", bindings: ["Tab"] },
  ];

  it("returns the first candidate no command is currently bound at", () => {
    const picked = pickUnboundChord(["Tab", "Ctrl+Alt+F9"], commands);
    expect(picked).toBe("Ctrl+Alt+F9");
  });

  it("skips a chord bound anywhere in the listing, not just on the first row", () => {
    expect(pickUnboundChord(["Ctrl+PgUp", "Tab", "Alt+F9"], commands)).toBe("Alt+F9");
  });

  it("returns null when every candidate is already taken", () => {
    expect(pickUnboundChord(["Tab", "Backspace"], commands)).toBeNull();
  });
});

describe("pickRebindableCommand", () => {
  // Discriminating fixture: the two losers are the shapes core's `RebindKey`
  // arm really refuses — a chord dispatches with `args: null`, so a command
  // whose schema demands an object is rejected as `InvalidArguments`. Both
  // losers sit *before* the winner and both carry live bindings, so a picker
  // that took the first row, or the first bound row, would choose one of
  // them.
  const commands: Pick<CommandInfo, "id" | "bindings" | "args_schema">[] = [
    { id: "file.mkdir", bindings: ["F7"], args_schema: { type: "object", required: ["name"] } },
    {
      id: "panel.drive_menu",
      bindings: ["Alt+F1"],
      args_schema: { type: "object", required: ["pane"] },
    },
    { id: "cursor.down", bindings: ["Down"], args_schema: { title: "NoArgs", type: "null" } },
  ];

  it("returns the first command a bare chord can actually dispatch", () => {
    const picked = pickRebindableCommand(commands);
    expect(picked?.id).toBe("cursor.down");
  });

  it("returns null when every command needs arguments a chord cannot supply", () => {
    expect(pickRebindableCommand(commands.slice(0, 2))).toBeNull();
  });
});

describe("configUiAutorunSucceeded", () => {
  /** Every field as a passing run leaves it — each test below spoils exactly
   *  one, so no assertion can pass for the wrong reason. */
  const observed: ConfigUiObservation = {
    themeBefore: "dark",
    themeAfter: "light",
    themeAttr: "light",
    chord: "Ctrl+Alt+F9",
    command: "nav.parent",
    resolvedTo: "nav.parent",
  };

  it("passes when the store changed theme, the DOM agrees, and the chord now reaches the command", () => {
    expect(configUiAutorunSucceeded(observed)).toBe(true);
  });

  it("fails when the persisted theme did not move (a write that never landed)", () => {
    expect(configUiAutorunSucceeded({ ...observed, themeAfter: "dark" })).toBe(false);
  });

  it("fails when data-theme disagrees with what the store holds (no live re-apply)", () => {
    expect(configUiAutorunSucceeded({ ...observed, themeAttr: "dark" })).toBe(false);
  });

  it("fails when the theme landed on system, whose absent attribute proves nothing", () => {
    expect(
      configUiAutorunSucceeded({ ...observed, themeAfter: "system", themeAttr: null }),
    ).toBe(false);
  });

  it("fails when the chord is still unbound after the rebind (keymap never written)", () => {
    expect(configUiAutorunSucceeded({ ...observed, resolvedTo: null })).toBe(false);
  });

  it("fails when the chord ended up reaching some other command", () => {
    expect(configUiAutorunSucceeded({ ...observed, resolvedTo: "panel.switch" })).toBe(false);
  });

  // The two cases a bare `resolvedTo === command` equality would wave
  // through: both sides empty is "nothing was attempted", not agreement.
  it("fails when no command could be chosen, even though the empty values agree", () => {
    expect(configUiAutorunSucceeded({ ...observed, command: "", resolvedTo: "" })).toBe(false);
  });

  it("fails when no chord could be chosen, even with the command still resolving", () => {
    expect(configUiAutorunSucceeded({ ...observed, chord: "" })).toBe(false);
  });
});

describe("viewerAutorunSucceeded", () => {
  /** Passing observation — each failure case spoils exactly one field. */
  const observed: ViewerAutorunObservation = {
    openedPayloadKind: "text",
    modeAfterSwitch: "hex",
    closedClearedSession: true,
    scrollFrameCount: 12,
    scrollPages: 3,
  };

  it("passes when open, mode switch, close, and scroll all re-queried from core", () => {
    expect(viewerAutorunSucceeded(observed)).toBe(true);
  });

  it("fails when the viewer never produced a View payload (dialog-open alone)", () => {
    expect(viewerAutorunSucceeded({ ...observed, openedPayloadKind: null })).toBe(false);
  });

  it("fails when mode switch did not land as hex on a fresh View query", () => {
    expect(viewerAutorunSucceeded({ ...observed, modeAfterSwitch: null })).toBe(false);
  });

  it("fails when close left a live session (View still answers)", () => {
    expect(viewerAutorunSucceeded({ ...observed, closedClearedSession: false })).toBe(false);
  });

  it("fails when the scroll segment collected no frame samples", () => {
    expect(viewerAutorunSucceeded({ ...observed, scrollFrameCount: 0 })).toBe(false);
  });

  it("fails when the scroll segment never advanced a View page", () => {
    expect(viewerAutorunSucceeded({ ...observed, scrollPages: 0 })).toBe(false);
  });
});

describe("quickViewAutorunSucceeded", () => {
  /**
   * Discriminating fixture: enable path and move path are different basenames
   * so a bug that never moved the cursor (or never re-queried) cannot pass by
   * echoing the same path twice.
   */
  const observed: QuickViewAutorunObservation = {
    pathAfterEnable: "/tmp/e2e/quickthorn-quickview-autorun-a.txt",
    pathAfterCursorMove: "/tmp/e2e/quickthorn-quickview-autorun-b.txt",
    disabledAfterToggleOff: true,
  };

  it("passes when enable, cursor sync, and disable all re-queried from core", () => {
    expect(quickViewAutorunSucceeded(observed)).toBe(true);
  });

  it("fails when enable never produced a QuickView path (toggle-only / no session)", () => {
    expect(quickViewAutorunSucceeded({ ...observed, pathAfterEnable: null })).toBe(false);
  });

  it("fails when cursor move did not sync a new QuickView path", () => {
    expect(quickViewAutorunSucceeded({ ...observed, pathAfterCursorMove: null })).toBe(false);
  });

  it("fails when cursor move left the same path (no sync / wrong file)", () => {
    // Guard: both paths equal — cursor.to never landed or QuickView was stale.
    expect(
      quickViewAutorunSucceeded({
        ...observed,
        pathAfterCursorMove: observed.pathAfterEnable,
      }),
    ).toBe(false);
  });

  it("fails when toggle-off left quick-view answering (not QuickViewDisabled)", () => {
    expect(
      quickViewAutorunSucceeded({ ...observed, disabledAfterToggleOff: false }),
    ).toBe(false);
  });
});

describe("findAutorunSucceeded", () => {
  const observed: FindAutorunObservation = {
    hitCountAfterComplete: 2,
    jumpedHitPath: "/tmp/quickthorn-find-autorun/alpha.txt",
    cursorNameAfterJump: "alpha.txt",
    cancelledClearedSession: true,
  };

  it("passes when complete hits, jump cursor, and cancel all re-queried from core", () => {
    expect(findAutorunSucceeded(observed)).toBe(true);
  });

  it("fails when find never produced hits (dialog-open alone)", () => {
    expect(findAutorunSucceeded({ ...observed, hitCountAfterComplete: null })).toBe(false);
    expect(findAutorunSucceeded({ ...observed, hitCountAfterComplete: 0 })).toBe(false);
  });

  it("fails when jump did not land the cursor on the hit leaf", () => {
    // Discriminating loser: different basename so a sticky cursor cannot pass.
    expect(
      findAutorunSucceeded({
        ...observed,
        cursorNameAfterJump: "other.txt",
      }),
    ).toBe(false);
    expect(findAutorunSucceeded({ ...observed, cursorNameAfterJump: null })).toBe(false);
  });

  it("fails when cancel left a live find session", () => {
    expect(
      findAutorunSucceeded({ ...observed, cancelledClearedSession: false }),
    ).toBe(false);
  });
});

describe("multiRenameAutorunSucceeded", () => {
  const originals = ["quickthorn-multirename-a.txt", "quickthorn-multirename-b.txt"] as const;
  const renamed = [
    "quickthorn-multirename-a.renamed",
    "quickthorn-multirename-b.renamed",
  ] as const;

  const observed: MultiRenameAutorunObservation = {
    namesAfterApply: [...renamed, "unrelated.log"],
    namesAfterUndo: [...originals, "unrelated.log"],
    applyJobCompleted: true,
    globalUndoOwnedApply: true,
    undoJobCompleted: true,
    globalUndoSpent: true,
    expectedRenamed: renamed,
    expectedOriginals: originals,
  };

  it("passes when apply renamed and undo restored via fresh listings", () => {
    // Discriminating: A ≠ B so a collapse-to-one-name bug cannot pass.
    expect(renamed[0]).not.toBe(renamed[1]);
    expect(originals[0]).not.toBe(renamed[0]);
    expect(multiRenameAutorunSucceeded(observed)).toBe(true);
  });

  it("fails when apply never completed (dialog-open alone)", () => {
    expect(
      multiRenameAutorunSucceeded({ ...observed, applyJobCompleted: false }),
    ).toBe(false);
  });

  it("fails when listing after apply still has originals", () => {
    expect(
      multiRenameAutorunSucceeded({
        ...observed,
        namesAfterApply: [...originals],
      }),
    ).toBe(false);
  });

  it("fails when undo did not restore originals", () => {
    expect(
      multiRenameAutorunSucceeded({
        ...observed,
        namesAfterUndo: [...renamed],
      }),
    ).toBe(false);
  });

  it("fails when global undo did not belong to the apply job", () => {
    expect(
      multiRenameAutorunSucceeded({ ...observed, globalUndoOwnedApply: false }),
    ).toBe(false);
  });

  it("fails when the shared reverse job did not complete", () => {
    expect(
      multiRenameAutorunSucceeded({ ...observed, undoJobCompleted: false }),
    ).toBe(false);
  });

  it("fails when the global undo slot was not spent", () => {
    expect(
      multiRenameAutorunSucceeded({ ...observed, globalUndoSpent: false }),
    ).toBe(false);
  });
});

describe("connectionsAutorunSucceeded", () => {
  const good: ConnectionsAutorunObservation = {
    saved: true,
    tofuAccepted: true,
    connected: true,
    credentialPresent: true,
    remoteListingOk: true,
    paneKind: "Sftp",
    paneLabel: "autorun-fixture",
    expectedPaneLabel: "autorun-fixture",
    disconnected: true,
    deleted: true,
    mismatchRefused: true,
  };

  it("passes only when every loop flag is true", () => {
    expect(connectionsAutorunSucceeded(good)).toBe(true);
  });

  it.each([
    ["saved", { saved: false }],
    ["tofuAccepted", { tofuAccepted: false }],
    ["connected", { connected: false }],
    ["credentialPresent", { credentialPresent: false }],
    ["remoteListingOk", { remoteListingOk: false }],
    ["disconnected", { disconnected: false }],
    ["deleted", { deleted: false }],
    ["mismatchRefused", { mismatchRefused: false }],
  ] as const)("fails when %s is false", (_label, patch) => {
    expect(connectionsAutorunSucceeded({ ...good, ...patch })).toBe(false);
  });
});
