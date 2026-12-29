import { expect, it, vi } from "vitest";
import type { PaneRoute } from "../generated/api";
const dispatch = vi.fn().mockResolvedValue(null);
vi.mock("../coreCommandGateway", () => ({ dispatch: (...args: unknown[]) => dispatch(...args) }));
vi.mock("../api", () => ({ query: vi.fn() }));
const { flattenHistoryRows, navigateToHistoryPath } = await import("./history");
it("keeps remote identity and catalogue cursors in picker targets", async () => {
  const remote: PaneRoute = { kind: "file", path: "/mnt/team", remote: { protocol: "smb", host: "nas.example", share: "Team", relative_path: "" } };
  const server: PaneRoute = { kind: "server", host: "nas.example", filter: "team", cursor: "share:team" };
  const rows = flattenHistoryRows({ back: [remote], forward: [server] });
  expect(rows[0]).toEqual({ section: "back", label: remote.path, route: remote });
  expect(rows[1]).toEqual({ section: "forward", label: "nas.example", route: server });
  await navigateToHistoryPath(server, "right");
  expect(dispatch).toHaveBeenCalledWith({ NavigateRoute: { pane: "right", route: server } });
});
