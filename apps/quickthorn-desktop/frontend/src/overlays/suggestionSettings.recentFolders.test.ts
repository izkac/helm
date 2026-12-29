// go-to-search 3.2: what turning recent folders off, or Clear recent folders,
// did to the saved list is core's typed transition, shown verbatim.
import { describe, expect, it, vi } from "vitest";

vi.mock("../api", () => ({ query: vi.fn() }));
vi.mock("../coreCommandGateway", () => ({ dispatch: vi.fn(), execute: vi.fn() }));
const { outcomeMessage, recentFoldersMessage } = await import("./suggestionSettings");

describe("recent folders outcome", () => {
  it("reports a deleted list", () => {
    expect(recentFoldersMessage({ kind: "deleted" })).toBe("Saved recent folders were deleted.");
  });

  it("names the files that stayed", () => {
    expect(recentFoldersMessage({ kind: "remaining", paths: ["C:/cfg/recent-folders.toml"] }))
      .toBe("These recent-folder files could not be deleted: C:/cfg/recent-folders.toml. Close other Quickthorn windows and try again.");
  });

  it("joins the recents and suggestions outcomes of one write", () => {
    expect(outcomeMessage({ disabled: { kind: "deleted" }, fresh: false, recent_folders: { kind: "deleted" } }))
      .toBe("Saved recent folders were deleted. Learned folders were deleted.");
    expect(outcomeMessage({ fresh: false, recent_folders: { kind: "deleted" } })).toBe("Saved recent folders were deleted.");
    expect(outcomeMessage({ fresh: false })).toBeNull();
  });
});
