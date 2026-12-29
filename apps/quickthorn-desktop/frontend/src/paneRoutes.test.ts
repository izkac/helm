import { expect, it } from "vitest";
import type { TabSnapshot } from "./generated/api";
import { fileTabSnapshot, paneRouteLabel } from "./paneRoutes";
it("catalogue routes never project into a file panel", () => {
  const tab: TabSnapshot = { tab: 1, route: { kind: "network", view: "nearby", filter: "" }, path: "/hidden", total: 9 };
  expect(fileTabSnapshot(tab)).toBeNull();
  expect(paneRouteLabel(tab.route)).toBe("Network");
});
it("file routes keep their real path and bounded count", () => {
  const tab: TabSnapshot = { tab: 2, route: { kind: "file", path: "/real" }, path: "/real", total: 3 };
  expect(fileTabSnapshot(tab)).toBe(tab);
  expect(paneRouteLabel(tab.route)).toBe("/real");
});
it("git revision routes project into a file panel and show ref + short commit label", () => {
  const tab: TabSnapshot = {
    tab: 3,
    route: {
      kind: "git_revision",
      path: "/git-revision/1",
      repo_root: "/repo",
      commit_oid: "1234567890abcdef1234567890abcdef12345678",
      short_oid: "12345678",
      requested_ref: "v1",
      relative_path: "",
    },
    path: "/git-revision/1",
    total: 5,
  };
  expect(fileTabSnapshot(tab)).toBe(tab);
  expect(paneRouteLabel(tab.route)).toBe("v1 (12345678)");
});
