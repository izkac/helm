import { beforeEach, expect, it, vi } from "vitest";
import type { FolderOpenContext, FolderSearchRow, FolderSearchWindow } from "../generated/api";

const read = vi.fn();
vi.mock("../api", () => ({ query: (...args: unknown[]) => read(...args) }));
vi.mock("../coreCommandGateway", () => ({ execute: vi.fn() }));
vi.mock("./hotlist", () => ({ openFolder: vi.fn() }));
const { FolderPickerController } = await import("./folderPicker");

const context: FolderOpenContext = {
  source: { pane: "left", tab: 2, route_generation: 4 },
  other: { pane: "right", tab: 3, route_generation: 1 },
};
function row(id: string, name = id): FolderSearchRow {
  return { id, name, path: `/${id}`, target: { kind: "local", segments: [] }, availability: { kind: "ready" }, existing_tabs: [], recent: false };
}
function page(rows: FolderSearchRow[]): { FolderSearch: FolderSearchWindow } {
  return { FolderSearch: { rows, revision: "r", store_revision: "store", text: "Project extra", source: "project", offset: 0, more: false, total: rows.length, quick_keys: [] } };
}
beforeEach(() => { read.mockReset(); });

it("restores the same opaque id after a pending refresh drops it and the watched edit brings it back", async () => {
  read.mockResolvedValueOnce(page([row("project:extra-1", "Project extra 1"), row("project:extra-2", "Project extra 2")]))
    .mockResolvedValueOnce(page([]))
    .mockResolvedValueOnce(page([row("project:extra-2", "Project extra 2"), row("project:extra-1", "Project extra retained after edit")]));
  const controller = new FolderPickerController(context, () => {});
  await controller.search("Project extra", "project");
  expect(controller.selected()?.id).toBe("project:extra-1");
  await controller.refresh();
  expect(controller.snapshot()).toMatchObject({ selectedId: null, selectionMissing: true });
  await controller.refresh();
  expect(controller.snapshot()).toMatchObject({ selectedId: "project:extra-1", selectionMissing: false });
  expect(controller.selected()?.name).toBe("Project extra retained after edit");
});
