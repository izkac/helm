import { readFileSync } from "node:fs";
import { describe, expect, it, vi } from "vitest";

import type { CommandInfo, TrashRow, TrashWindow } from "../generated/api";
import { routeCoreEvent } from "../events";
import {
  shortcutRosterButtonsForRoute,
  TRASH_UNAVAILABLE_COMMAND_IDS,
  trashRouteUnavailableReason,
} from "../fnbar/shortcutRoster";
import {
  confirmableDeleteCommand,
  ConfirmDeleteGate,
  confirmDeleteReasonText,
  confirmDeleteWording,
  offersPermanentDelete,
} from "../keys/confirmDelete";
import { isTrashRoute, paneRouteLabel } from "../paneRoutes";
import {
  buildTrashCapture,
  formatTrashDeletedAt,
  formatTrashOriginalLocation,
  formatTrashSize,
  formatTrashSourceBadge,
  nextTrashSort,
  openOsTrashLabel,
  openTrashInPane,
  trashActionAvailability,
  trashContextMenuActions,
  trashTruncationBanner,
} from "./trashPanel";

function sampleRow(overrides: Partial<TrashRow> = {}): TrashRow {
  return {
    key: "v1:fake:1:1",
    name: "report.txt",
    original_location: "/home/u/docs/report.txt",
    deleted_at_secs: 1_700_000_000,
    size_bytes: 2048,
    kind: "file",
    can_restore_original: true,
    selected: false,
    source_id: "home",
    source_label: "Home Trash",
    ...overrides,
  };
}

function sampleWindow(overrides: Partial<TrashWindow> = {}): TrashWindow {
  return {
    pane: "left",
    tab: 7,
    generation: 3,
    selection_revision: 5,
    total: 2,
    filtered_total: 2,
    truncated: false,
    total_seen: 2,
    loading: false,
    sort: { field: "deleted_at", descending: true },
    filter: "",
    cursor: "v1:fake:1:1",
    selected_count: 0,
    sources: [
      {
        id: "home",
        label: "Home Trash",
        state: "complete",
        detail: null,
        orphan_info_count: 0,
        malformed_count: 0,
      },
    ],
    support: { state: "supported" },
    rows: [sampleRow()],
    ...overrides,
  };
}

describe("Trash route and event wiring", () => {
  it("labels Trash route as Trash and distinguishes it from File routes", () => {
    expect(paneRouteLabel({ kind: "trash" })).toBe("Trash");
    expect(isTrashRoute({ kind: "trash" })).toBe(true);
    expect(isTrashRoute({ kind: "file", path: "/work" })).toBe(false);
  });

  it("routes Event::TrashUpdated to onTrash without touching listing handlers", () => {
    const onListing = vi.fn();
    const onTrash = vi.fn();
    routeCoreEvent(
      { TrashUpdated: { pane: "left", tab: 4, generation: 9 } },
      { onListing, onJob: vi.fn(), onLocations: vi.fn(), onTrash },
    );
    expect(onListing).not.toHaveBeenCalled();
    expect(onTrash).toHaveBeenCalledWith("left", 4, 9);
  });

  it("opens Trash in the invoking pane via trash.open", async () => {
    const execute = vi.fn(async () => null);
    await openTrashInPane("right", { execute });
    expect(execute).toHaveBeenCalledWith("trash.open", { pane: "right" });
  });
});

describe("Trash panel projection helpers", () => {
  it("formats columns honestly including unknown dates, folders, and orphaned locations", () => {
    expect(formatTrashDeletedAt(null)).toBe("Unknown");
    expect(formatTrashDeletedAt(1_700_000_000)).not.toBe("Unknown");
    expect(formatTrashSize(2048, "file")).toBe("2.0 KB");
    expect(formatTrashSize(null, "directory")).toBe("Folder");
    expect(formatTrashSize(null, "file")).toBe("—");
    expect(formatTrashOriginalLocation(null)).toBe("Original location unknown");
  });

  it("formats source status badges with orphan and malformed counts", () => {
    const badge = formatTrashSourceBadge({
      id: "home",
      label: "Home Trash",
      state: "partial",
      detail: "1 unreadable entry",
      orphan_info_count: 2,
      malformed_count: 1,
    });
    expect(badge.stateText).toBe("Partial");
    expect(badge.warnings).toBe("2 orphaned entries · 1 malformed entry");
  });

  it("disables Empty Trash when truncated and shows the truncation banner", () => {
    const win = sampleWindow({ total: 100_000, total_seen: 150_000, truncated: true });
    const banner = trashTruncationBanner(win);
    expect(banner).toContain("100,000");
    expect(banner).toContain("150,000");
    const avail = trashActionAvailability(win, true);
    expect(avail.canEmpty).toBe(false);
    expect(avail.canPurge).toBe(true);
  });

  it("disables Restore when the focused item cannot restore to original location", () => {
    const orphan = sampleRow({
      key: "v1:fake:orphan",
      original_location: null,
      can_restore_original: false,
    });
    const win = sampleWindow({ cursor: orphan.key, rows: [orphan] });
    const avail = trashActionAvailability(win, true);
    expect(avail.canRestore).toBe(false);
    expect(avail.canRestoreToOther).toBe(true);

    const menu = trashContextMenuActions(orphan, true);
    expect(menu.find((a) => a.id === "trash.restore")?.disabled).toBe(true);
    expect(menu.find((a) => a.id === "trash.restore_to")?.disabled).toBe(false);
    expect(menu.find((a) => a.id === "trash.purge")?.disabled).toBe(false);
  });

  it("disables every action on an unsupported platform and labels Finder button on macOS", () => {
    const win = sampleWindow({
      total: 0,
      filtered_total: 0,
      rows: [],
      cursor: null,
      support: {
        state: "unsupported",
        reason: "Listing and restoring Trash on macOS require Finder.",
        can_open_os_trash: true,
      },
    });
    const avail = trashActionAvailability(win, true);
    expect(avail.canRestore).toBe(false);
    expect(avail.canRestoreToOther).toBe(false);
    expect(avail.canPurge).toBe(false);
    expect(avail.canEmpty).toBe(false);
    expect(openOsTrashLabel("Listing and restoring Trash on macOS require Finder.")).toBe(
      "Open Trash in Finder",
    );
  });

  it("builds bounded captures and cycles column sort direction", () => {
    const win = sampleWindow();
    expect(buildTrashCapture(win)).toEqual({
      pane: "left",
      tab: 7,
      inventory_generation: 3,
      selection_revision: 5,
    });
    expect(nextTrashSort({ field: "deleted_at", descending: true }, "deleted_at")).toEqual({
      field: "deleted_at",
      descending: false,
    });
    expect(nextTrashSort({ field: "deleted_at", descending: true }, "name")).toEqual({
      field: "name",
      descending: false,
    });
    expect(nextTrashSort({ field: "name", descending: false }, "size")).toEqual({
      field: "size",
      descending: true,
    });
  });
});

describe("Function-key bar and confirmation prompts on the Trash route", () => {
  const registry: CommandInfo[] = [
    { id: "view.open", title: "View", bindings: ["F3"], category: "File", args_schema: {} },
    { id: "file.edit", title: "Edit", bindings: ["F4"], category: "File", args_schema: {} },
    { id: "file.copy", title: "Copy", bindings: ["F5"], category: "File", args_schema: {} },
    { id: "file.move", title: "Move", bindings: ["F6"], category: "File", args_schema: {} },
    { id: "file.mkdir", title: "New Folder", bindings: ["F7"], category: "File", args_schema: {} },
    { id: "file.trash", title: "Delete to Trash", bindings: ["Delete", "F8"], category: "File", args_schema: {} },
    {
      id: "file.delete_permanent",
      title: "Delete Permanently",
      bindings: ["Shift+Delete"],
      category: "File",
      args_schema: {},
    },
    { id: "shell.open_terminal", title: "Terminal", bindings: ["F9"], category: "File", args_schema: {} },
    { id: "palette.open", title: "Commands", bindings: ["Ctrl+P"], category: "Navigation", args_schema: {} },
  ];

  it("shows F6 as Restore to other and F8 as trash.purge (Delete permanently)", () => {
    const buttons = shortcutRosterButtonsForRoute(registry, "trash");
    expect(buttons.find((b) => b.id === "file.move")?.fullTitle).toBe("Restore to other pane");
    expect(buttons.find((b) => b.id === "trash.purge")?.keyCap).toBe("F8");
    expect(TRASH_UNAVAILABLE_COMMAND_IDS).not.toContain("file.trash");
    expect(trashRouteUnavailableReason("file.copy")).toBe("Not available in Trash");
  });

  it("passes core confirmation text and TrashCapture through ConfirmDeleteGate", async () => {
    expect(confirmableDeleteCommand("trash.purge")).toBe(true);
    expect(confirmableDeleteCommand("trash.empty")).toBe(true);
    const emptyWording = confirmDeleteWording("trash.empty");
    expect(emptyWording.danger).toBe(true);
    expect(emptyWording.warning).toContain("hidden by any active filter");
    const trashPurgeReason = "permanently delete `report.txt` from Trash? This cannot be undone.";
    for (const cmd of ["file.trash", "file.delete_permanent"] as const) {
      const wording = confirmDeleteWording(cmd, trashPurgeReason);
      expect(wording.title).toBe("Delete permanently from Trash?");
      expect(wording.badge).toBe("Permanent · Cannot be undone");
      expect(wording.danger).toBe(true);
      expect(offersPermanentDelete(cmd, trashPurgeReason)).toBe(false);
    }
    expect(offersPermanentDelete("file.trash", "delete to trash of `/a` requires confirmation")).toBe(true);
    expect(
      confirmDeleteReasonText("trash.purge", trashPurgeReason),
    ).toBe(trashPurgeReason);

    const execute = vi.fn(async () => null);
    const onPromptChange = vi.fn();
    const onDeleted = vi.fn();
    const gate = new ConfirmDeleteGate(execute, {
      onPromptChange,
      onError: vi.fn(),
      onDeleted,
    });
    const capture = buildTrashCapture(sampleWindow());
    const mark = gate.mark(7);
    expect(
      gate.request(
        {
          commandId: "trash.purge",
          target: "report.txt",
          reason: "Permanently delete `report.txt` from Trash? This cannot be undone.",
          trashCapture: capture,
        },
        mark,
      ),
    ).toBe(true);
    await gate.accept();
    expect(execute).toHaveBeenCalledWith("trash.purge", { confirmed: true, capture });
    expect(onDeleted).toHaveBeenCalledWith("trash.purge");
  });
});

describe("Trash pane regression guards (focus, Back, Locations row, FilePanel row parity)", () => {
  it("activates the Trash tab/pane via tab.activate before nav.history_back and never calls pane.focus", () => {
    const mainSrc = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
    expect(mainSrc).not.toContain('execute("pane.focus"');
    const backIdx = mainSrc.indexOf("function backFromTrashPane");
    expect(backIdx).toBeGreaterThan(-1);
    const backBlock = mainSrc.slice(backIdx, backIdx + 260);
    expect(backBlock).toContain("await focusTrashPane(side, tab)");
    expect(backBlock).toContain('await activateShellCommand("nav.history_back")');
  });

  it("reuses FilePanel row/cursor/selection/checkbox classes and drops the outer panel focus ring", () => {
    const panelSrc = readFileSync(new URL("./TrashPanel.tsx", import.meta.url), "utf8");
    expect(panelSrc).toContain('class="row trash-panel__row"');
    expect(panelSrc).toContain('"row--cursor": isCursor()');
    expect(panelSrc).toContain('"row--selected": row.selected');
    expect(panelSrc).toContain('class="row__check"');
    expect(panelSrc).toContain('"row__check--on": row.selected');

    const css = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");
    expect(css).toMatch(/\.trash-panel:focus-visible\s*\{\s*outline:\s*none;/s);
  });

  it("draws Trash as a full-width Locations action row outside the footer", () => {
    const overlaySrc = readFileSync(new URL("../overlays/LocationsOverlay.tsx", import.meta.url), "utf8");
    const browseIdx = overlaySrc.indexOf('data-testid="switcher-browse-network"');
    const trashIdx = overlaySrc.indexOf('data-testid="switcher-open-trash"');
    const footerIdx = overlaySrc.indexOf('<div class="locations-menu__footer">');
    expect(trashIdx).toBeGreaterThan(overlaySrc.indexOf('aria-label="Known locations"'));
    expect(browseIdx).toBeGreaterThan(footerIdx);
    expect(trashIdx).toBeLessThan(footerIdx);
    expect(overlaySrc.slice(footerIdx)).not.toContain('data-testid="switcher-open-trash"');
  });
});
