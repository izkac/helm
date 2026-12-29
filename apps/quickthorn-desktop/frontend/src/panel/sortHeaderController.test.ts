import { describe, expect, it } from "vitest";
import { CoreCommandGateway } from "../coreCommandGateway";
import type { PaneChromeSnapshot, WindowResult, WorkspaceSnapshot } from "../generated/api";
import { sortPaneByHeader } from "./paneChromeController";

const workspace = { active_side: "left", left: { side: "left", active_tab: 7, tabs: [] }, right: { side: "right", active_tab: 9, tabs: [] } } as WorkspaceSnapshot;

describe("sort header controller", () => {
  it("captures the addressed key-only gateway sequence and publishes its exact projection", async () => {
    const sent: unknown[] = [];
    const published: unknown[] = [];
    const chrome = { sort_key: "Size", sort_direction: "Asc" } as PaneChromeSnapshot;
    const window = { rows: [{ name: "small" }] } as WindowResult;
    const gateway = new CoreCommandGateway(async (command) => { sent.push(command); return null; });
    await expect(sortPaneByHeader(gateway, {
      pane: "left", tab: 7,
      refreshWorkspace: async () => workspace,
      refetch: async () => ({ tab: 7, chrome, window }),
      publish: (projection) => published.push(projection),
    }, "Size")).resolves.toBe("published");
    expect(sent).toEqual([
      { Execute: { id: "tab.activate", args: { tab: 7 } } },
      { Execute: { id: "view.sort", args: { key: "Size" } } },
    ]);
    expect(published).toEqual([{ tab: 7, chrome, window }]);
  });
});
