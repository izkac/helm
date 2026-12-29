import { readFileSync } from "node:fs";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { ChordResolution, CommandInfo } from "../generated/api";

/**
 * workspace-find-redesign 5.3 finding 11 — core's `nav.refresh` re-opens the
 * tab at its folder, which drops a fed pane's find results. Its Refresh
 * button, Ctrl+R and the Commands entry used to do exactly that with no
 * word. Like sort, filter and selection (FIND.md: "Disable or explain those
 * controls while in results mode"), Refresh is refused in a fed pane with
 * the reason and the way on: Edit search to search again, or Close results
 * to refresh the folder. Unlike those, core does not treat it as a no-op, so
 * the shell refuses it BEFORE dispatch.
 */

const queryMock = vi.fn();
const executeMock = vi.fn();
vi.mock("../api", () => ({ query: (...args: unknown[]) => queryMock(...args) }));
vi.mock("../coreCommandGateway", () => ({ execute: (...args: unknown[]) => executeMock(...args) }));

const { ChordResolver } = await import("../keys/resolver");
const { FED_PANE_NOTE, FED_REFRESH_REASON, fedPaneRestrictionFor, guardFedPaneDispatch } = await import(
  "./fedPaneRestrictions"
);
const { projectFolderContextMenu } = await import("../context-menu/folderContextMenu");

function resolves(resolution: ChordResolution) {
  queryMock.mockResolvedValueOnce({ ChordResolution: resolution });
}
const ctrlR = { key: "r", ctrlKey: true, altKey: false, shiftKey: false };

beforeEach(() => {
  queryMock.mockReset();
  executeMock.mockReset();
  executeMock.mockResolvedValue(undefined);
});

describe("5.3 finding 11: Refresh in a fed pane", () => {
  function resolverFor(listingKind: string) {
    const said: string[] = [];
    const next = vi.fn(async () => false);
    const resolver = new ChordResolver({
      captureShellAction: () => guardFedPaneDispatch(() => listingKind, (text) => said.push(text), next),
    });
    return { resolver, said, next };
  }

  it("Ctrl+R never reaches core while fed, and says why", async () => {
    const { resolver, said, next } = resolverFor("find_results");
    resolves({ Command: { id: "nav.refresh", args: {} } });
    const outcome = await resolver.feed(ctrlR);
    expect(executeMock, "the fed view is not dropped").not.toHaveBeenCalled();
    expect(next, "nothing else acts on it either").not.toHaveBeenCalled();
    expect(said).toEqual([FED_REFRESH_REASON]);
    expect(outcome).toEqual({ kind: "executed", id: "nav.refresh" });
    expect(fedPaneRestrictionFor("nav.refresh", "find_results")).toBe(FED_REFRESH_REASON);
  });

  it("refreshes a folder as before, and leaves core's no-op restrictions to core", async () => {
    const folder = resolverFor("directory");
    resolves({ Command: { id: "nav.refresh", args: {} } });
    await folder.resolver.feed(ctrlR);
    expect(executeMock).toHaveBeenCalledWith("nav.refresh", {}, "Ctrl+R");
    expect(folder.said).toEqual([]);
    expect(fedPaneRestrictionFor("nav.refresh", "directory")).toBeNull();

    // Sort is a core no-op over the overlay: dispatched, then explained.
    executeMock.mockClear();
    const fed = resolverFor("find_results");
    resolves({ Command: { id: "view.sort", args: { key: "Size" } } });
    await fed.resolver.feed({ ...ctrlR, key: "F6" });
    expect(executeMock).toHaveBeenCalledWith("view.sort", { key: "Size" }, "Ctrl+F6");
    expect(fed.next, "other shell actions still get their turn").toHaveBeenCalledWith("view.sort");
  });

  it("disables the folder menu's Refresh with the reason while fed", () => {
    const commands = [{ id: "nav.refresh", title: "Refresh", bindings: [] }] as unknown as CommandInfo[];
    const refresh = (fed: boolean) =>
      projectFolderContextMenu(commands, { fed }).find((entry) => entry.kind === "command" && entry.id === "nav.refresh");
    expect(refresh(true)).toMatchObject({ disabledReason: FED_REFRESH_REASON });
    expect(refresh(false)).not.toHaveProperty("disabledReason");
  });

  it("wires the production paths: the pane button, the resolver, Commands and the folder menu", () => {
    const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
    const button = panel.slice(panel.indexOf('class="panel__refresh"'), panel.indexOf("onClick=", panel.indexOf('class="panel__refresh"')));
    expect(button).toMatch(/disabled=\{fedPane\(\)\}/);
    // The disabled button is explained by the strip's note, beside it.
    expect(FED_PANE_NOTE).toMatch(/Refresh/);

    const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
    expect(main).toMatch(/new ChordResolver\(\{\s*captureShellAction: captureShellAction,/);
    const activate = main.slice(main.indexOf("async function activateShellCommand("), main.indexOf("await activateAtResolvedPane(id);"));
    expect(activate).toMatch(/await captureShellAction\(\)\(id\)/);
    const shell = main.slice(main.indexOf("function captureShellAction("), main.indexOf("function captureShellAction(") + 400);
    expect(shell).toMatch(/guardFedPaneDispatch\(\s*activeListingKind,/);
    expect(main).toMatch(/projectFolderContextMenu\(fnBarCommands\(\) \?\? \[\], \{[^}]*fed: activeListingKind\(\) === "find_results"/);
  });
});
