import { readFileSync } from "node:fs";
import { describe, expect, it, vi } from "vitest";

import type { FileSource, FolderTarget, Query, QueryResult } from "../generated/api";
import {
  createShellMenuRouter,
  QUICKTHORN_MORE_MENU_ACTION_ID,
  quickthornCommandForDelegatedVerb,
  isFindResultsListingKind,
  mergedQuickthornItemsForFolder,
  mergedQuickthornItemsForSelection,
  planFindModeCommandAction,
  samePathList,
  SHELL_MENU_LOADING_DELAY_MS,
} from "./shellMenuRoute";
import type { DesktopShellMenuOutcome, DesktopShellMenuRequest } from "./systemShellMenu";

const SOURCE: FileSource = {
  source_id: 7,
  pane: "left",
  tab: 1,
  generation: 3,
  fallback_index: 2,
};

const FOLDER: FolderTarget = {
  pane: "left",
  tab: 1,
  path: "C:\\work",
  source_id: 7,
};

describe("shellMenuRoute", () => {
  it("maps all 5 standard Explorer verbs to Quickthorn commands", () => {
    expect(quickthornCommandForDelegatedVerb("cut")).toBe("file.clipboard_cut");
    expect(quickthornCommandForDelegatedVerb("copy")).toBe("file.clipboard_copy");
    expect(quickthornCommandForDelegatedVerb("paste")).toBe("file.clipboard_paste");
    expect(quickthornCommandForDelegatedVerb("delete")).toBe("file.trash");
    expect(quickthornCommandForDelegatedVerb("rename")).toBe("file.rename");
  });

  it("reports unavailable reasons without invoking the popup host", async () => {
    const showPopup = vi.fn();
    const onUnavailable = vi.fn();
    const router = createShellMenuRouter({
      query: async () => ({
        ShellMenuRoute: {
          route: "Unavailable",
          target_kind: "Items",
          reason: "Windows Explorer menu unavailable for these items: a.txt has no OS path",
          paths: [],
        },
      }),
      showPopup,
      isDarkTheme: () => true,
      onLoadingChange: vi.fn(),
      onUnavailable,
      onError: vi.fn(),
      onCancelled: vi.fn(),
      onInvoked: vi.fn(),
      onDelegateToQuickthorn: vi.fn(),
    });

    const result = await router.routeItems(SOURCE, {
      clientX: 120,
      clientY: 200,
      extendedVerbs: true,
      keyboard: false,
    });
    expect(result.kind).toBe("unavailable");
    expect(showPopup).not.toHaveBeenCalled();
    expect(onUnavailable).toHaveBeenCalledWith(
      "Windows Explorer menu unavailable for these items: a.txt has no OS path",
    );
  });

  it("delegates standard verbs back to Quickthorn and passes exact coordinates/options", async () => {
    const requests: DesktopShellMenuRequest[] = [];
    const onDelegateToQuickthorn = vi.fn();
    const router = createShellMenuRouter({
      query: async (q: Query): Promise<QueryResult> => {
        expect(typeof q === "object" && q !== null && "ShellMenuRoute" in q).toBe(true);
        return {
          ShellMenuRoute: {
            route: "System",
            target_kind: "Items",
            reason: null,
            paths: ["C:\\work\\alpha.txt"],
          },
        };
      },
      showPopup: async (req): Promise<DesktopShellMenuOutcome> => {
        requests.push(req);
        return { kind: "delegate_to_quickthorn", verb: "delete" };
      },
      isDarkTheme: () => true,
      onLoadingChange: vi.fn(),
      onUnavailable: vi.fn(),
      onError: vi.fn(),
      onCancelled: vi.fn(),
      onInvoked: vi.fn(),
      onDelegateToQuickthorn,
    });

    const result = await router.routeItems(SOURCE, {
      clientX: 40,
      clientY: 90,
      excludeRect: [10, 60, 200, 90],
      extendedVerbs: false,
      keyboard: true,
    });
    expect(result).toEqual({
      kind: "delegated",
      commandId: "file.trash",
      verb: "delete",
    });
    expect(requests).toEqual([
      {
        target_kind: "items",
        paths: ["C:\\work\\alpha.txt"],
        client_x: 40,
        client_y: 90,
        exclude_rect: [10, 60, 200, 90],
        extended_verbs: false,
        dark_mode: true,
        keyboard: true,
      },
    ]);
    expect(onDelegateToQuickthorn).toHaveBeenCalledWith("file.trash", "delete", [
      "C:\\work\\alpha.txt",
    ]);
  });

  it("shows loading feedback only after 150ms and clears it when the menu appears, not when it closes", async () => {
    vi.useFakeTimers();
    try {
      let resolvePopup!: (outcome: DesktopShellMenuOutcome) => void;
      let menuShown!: () => void;
      const loadingEvents: unknown[] = [];
      const onInvoked = vi.fn();
      const router = createShellMenuRouter({
        query: async () => ({
          ShellMenuRoute: {
            route: "System",
            target_kind: "FolderBackground",
            reason: null,
            paths: ["C:\\work"],
          },
        }),
        showPopup: (_request, onShown) =>
          new Promise<DesktopShellMenuOutcome>((resolve) => {
            menuShown = onShown;
            resolvePopup = resolve;
          }),
        isDarkTheme: () => false,
        onLoadingChange: (at) => loadingEvents.push(at),
        onUnavailable: vi.fn(),
        onError: vi.fn(),
        onCancelled: vi.fn(),
        onInvoked,
        onDelegateToQuickthorn: vi.fn(),
      });

      const pending = router.routeFolder(FOLDER, {
        clientX: 10,
        clientY: 20,
        extendedVerbs: true,
        keyboard: false,
      });
      await vi.advanceTimersByTimeAsync(SHELL_MENU_LOADING_DELAY_MS - 10);
      expect(loadingEvents).toEqual([]);

      await vi.advanceTimersByTimeAsync(20);
      expect(loadingEvents).toEqual([{ clientX: 10, clientY: 20 }]);

      menuShown();
      expect(loadingEvents).toEqual([{ clientX: 10, clientY: 20 }, null]);

      resolvePopup({ kind: "invoked", verb: "TortoiseGit" });
      const result = await pending;
      expect(result).toEqual({ kind: "invoked", verb: "TortoiseGit" });
      expect(loadingEvents).toHaveLength(2);
      expect(onInvoked).toHaveBeenCalledWith("TortoiseGit");
    } finally {
      vi.useRealTimers();
    }
  });

  it("surfaces worker crash errors cleanly without retrying and treats cancel silently", async () => {
    const onError = vi.fn();
    const onCancelled = vi.fn();
    const router = createShellMenuRouter({
      query: async () => ({
        ShellMenuRoute: {
          route: "System",
          target_kind: "Items",
          reason: null,
          paths: ["C:\\work\\a.txt"],
        },
      }),
      showPopup: async () => {
        throw {
          kind: "worker_crashed",
          after_invoke: true,
          message: "Helper stopped after starting command; outcome unknown.",
        };
      },
      isDarkTheme: () => false,
      onLoadingChange: vi.fn(),
      onUnavailable: vi.fn(),
      onError,
      onCancelled,
      onInvoked: vi.fn(),
      onDelegateToQuickthorn: vi.fn(),
    });

    const crashed = await router.routeItems(SOURCE, {
      clientX: 0,
      clientY: 0,
      extendedVerbs: false,
      keyboard: false,
    });
    expect(crashed.kind).toBe("error");
    expect(onError).toHaveBeenCalledWith(
      "Helper stopped after starting command; outcome unknown.",
    );
    expect(onCancelled).not.toHaveBeenCalled();
  });

  it("supersedes an in-flight request on a shared router and ignores stale delegate outcomes", async () => {
    const resolvers: Array<(outcome: DesktopShellMenuOutcome) => void> = [];
    const activeEvents: boolean[] = [];
    const firstDelegate = vi.fn();
    const secondDelegate = vi.fn();
    const router = createShellMenuRouter({
      query: async () => ({
        ShellMenuRoute: {
          route: "System",
          target_kind: "Items",
          reason: null,
          paths: ["C:\\work\\a.txt"],
        },
      }),
      showPopup: () =>
        new Promise<DesktopShellMenuOutcome>((resolve) => {
          resolvers.push(resolve);
        }),
      isDarkTheme: () => false,
      onActiveChange: (active) => activeEvents.push(active),
      onLoadingChange: vi.fn(),
      onUnavailable: vi.fn(),
      onError: vi.fn(),
    });

    const first = router.routeItems(
      SOURCE,
      { clientX: 10, clientY: 10, extendedVerbs: false, keyboard: false },
      { onDelegateToQuickthorn: firstDelegate },
    );
    await Promise.resolve();
    const second = router.routeItems(
      SOURCE,
      { clientX: 20, clientY: 20, extendedVerbs: true, keyboard: false },
      { onDelegateToQuickthorn: secondDelegate },
    );
    await Promise.resolve();

    expect(resolvers).toHaveLength(2);
    // First popup settles with a delegated delete AFTER being superseded.
    resolvers[0]?.({ kind: "delegate_to_quickthorn", verb: "delete" });
    expect(await first).toEqual({ kind: "superseded" });
    expect(firstDelegate).not.toHaveBeenCalled();
    // Active state must still be true until the second popup settles.
    expect(activeEvents[activeEvents.length - 1]).toBe(true);

    resolvers[1]?.({ kind: "delegate_to_quickthorn", verb: "copy" });
    expect(await second).toEqual({
      kind: "delegated",
      commandId: "file.clipboard_copy",
      verb: "copy",
    });
    expect(secondDelegate).toHaveBeenCalledWith("file.clipboard_copy", "copy", ["C:\\work\\a.txt"]);
    expect(activeEvents[activeEvents.length - 1]).toBe(false);
  });

  it("compares exact path lists for delegation re-verification", () => {
    expect(samePathList(["C:\\work\\a.txt"], ["C:\\work\\a.txt"])).toBe(true);
    expect(samePathList(["C:\\work\\a.txt"], ["C:\\work\\b.txt"])).toBe(false);
    expect(samePathList(["C:\\work\\a.txt"], ["C:\\work\\a.txt", "C:\\work\\b.txt"])).toBe(false);
  });

  it("passes merged Quickthorn menu items in Explorer-default mode and dispatches quickthorn_action", async () => {
    const requests: DesktopShellMenuRequest[] = [];
    const onQuickthornAction = vi.fn();
    const router = createShellMenuRouter({
      query: async () => ({
        ShellMenuRoute: {
          route: "System",
          target_kind: "Items",
          reason: null,
          paths: ["C:\\work\\alpha.txt"],
        },
      }),
      showPopup: async (req): Promise<DesktopShellMenuOutcome> => {
        requests.push(req);
        return { kind: "quickthorn_action", id: "file.copy" };
      },
      isDarkTheme: () => true,
      onLoadingChange: vi.fn(),
      onUnavailable: vi.fn(),
      onError: vi.fn(),
    });

    const result = await router.routeItems(
      SOURCE,
      {
        clientX: 15,
        clientY: 25,
        extendedVerbs: false,
        keyboard: false,
        quickthornItems: (paths) => mergedQuickthornItemsForSelection(paths.length, false),
      },
      { onQuickthornAction },
    );

    expect(result).toEqual({ kind: "quickthorn_action", commandId: "file.copy" });
    expect(onQuickthornAction).toHaveBeenCalledWith("file.copy", ["C:\\work\\alpha.txt"]);
    expect(requests[0]?.quickthorn_items?.map((item) => item.id)).toEqual([
      "view.open",
      "file.edit",
      "file.copy",
      "file.move",
      "file.pack",
      QUICKTHORN_MORE_MENU_ACTION_ID,
    ]);
    expect(mergedQuickthornItemsForSelection(2, false).map((item) => item.id)).toEqual([
      "file.copy",
      "file.move",
      "file.pack",
      QUICKTHORN_MORE_MENU_ACTION_ID,
    ]);
    expect(mergedQuickthornItemsForFolder().map((item) => item.id)).toEqual([
      "file.mkdir",
      "file.create",
      "terminal.open",
      QUICKTHORN_MORE_MENU_ACTION_ID,
    ]);
  });

  it("recognizes find_results listing kind and keeps Find-mode commands aligned with menu targets", () => {
    expect(isFindResultsListingKind("find_results")).toBe(true);
    expect(isFindResultsListingKind("directory")).toBe(false);
    expect(isFindResultsListingKind(null)).toBe(false);

    // Source pin: main.tsx checks the wire listing kind `"find_results"`, never `"find"`.
    const mainSrc = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
    expect(mainSrc).toContain("isFindResultsListingKind(activeListingKind())");
    expect(mainSrc).not.toContain('activeListingKind() === "find"');

    // Find mode omits "More Quickthorn Commands…" (HTML context menu requires directory scope).
    expect(mergedQuickthornItemsForSelection(1, true).map((i) => i.id)).toEqual([
      "file.copy",
      "file.move",
      "file.pack",
    ]);

    const clickedUnmarked: FileSource = { ...SOURCE, fallback_index: 2 };
    const markedSet = ["C:\\a\\one.txt", "C:\\b\\two.txt"];
    const unmarkedHit = ["C:\\c\\three.txt"];

    // Shape 1: click an unmarked Find hit while other hits are marked.
    // Delete / Copy / Move / Pack MUST refuse rather than acting on markedSet.
    for (const cmd of ["file.trash", "file.copy", "file.move", "file.pack"]) {
      const plan = planFindModeCommandAction(cmd, clickedUnmarked, unmarkedHit, markedSet);
      expect(plan.kind).toBe("refuse");
    }
    // Single-hit clipboard copy/cut preserves fallback_index so it exports that exact clicked hit.
    expect(
      planFindModeCommandAction("file.clipboard_copy", clickedUnmarked, unmarkedHit, markedSet),
    ).toEqual({ kind: "run_clipboard", source: clickedUnmarked });

    // Shape 2: click a marked hit inside a multi-mark Find set.
    // Delete / Copy / Move / Pack run on the matching chosen set.
    for (const cmd of ["file.trash", "file.copy", "file.move", "file.pack"]) {
      expect(planFindModeCommandAction(cmd, clickedUnmarked, markedSet, markedSet)).toEqual({
        kind: "run_chosen",
      });
    }
    // Clipboard copy/cut strips fallback_index so core refuses multi-mark export
    // instead of silently exporting only the one clicked row.
    expect(
      planFindModeCommandAction("file.clipboard_copy", clickedUnmarked, markedSet, markedSet),
    ).toEqual({
      kind: "run_clipboard",
      source: { ...clickedUnmarked, fallback_index: null },
    });
  });

  it("opens Shift+Right-click Explorer menu on release and handles Menu key + Ctrl+Shift+F10", () => {
    const panel = readFileSync(new URL("../panel/FilePanel.tsx", import.meta.url), "utf8");
    expect(panel).toContain('event.key === "ContextMenu"');
    expect(panel).toContain("if (isShiftF10 && event.ctrlKey && props.onSystemContextMenu != null)");
    expect(panel).toContain("if (event.shiftKey && props.onSystemContextMenu != null) return;");
    expect(panel).toContain("extendedVerbs: true");
  });
});
