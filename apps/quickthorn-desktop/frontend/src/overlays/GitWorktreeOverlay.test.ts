// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import type { GitWorktreeInfo } from "../generated/api";
import { filterWorktrees, worktreeStateBadges } from "./GitWorktreeOverlay";

const SAMPLE_WORKTREES: GitWorktreeInfo[] = [
  {
    id: "git-worktree:/repos/app",
    path: "/repos/app",
    branch: "main",
    head: "11111111",
    detached: false,
    bare: false,
    is_main: true,
    is_current: true,
    locked: null,
    prunable: null,
    missing: false,
    can_open: true,
  },
  {
    id: "git-worktree:/repos/app-feat",
    path: "/repos/app-feat",
    branch: "feat/worktrees",
    head: "22222222",
    detached: false,
    bare: false,
    is_main: false,
    is_current: false,
    locked: "removable drive",
    prunable: null,
    missing: false,
    can_open: true,
  },
  {
    id: "git-worktree:/repos/app-gone",
    path: "/repos/app-gone",
    branch: "old",
    head: "33333333",
    detached: false,
    bare: false,
    is_main: false,
    is_current: false,
    locked: null,
    prunable: "missing directory",
    missing: true,
    can_open: false,
  },
];

describe("GitWorktreeOverlay helpers", () => {
  it("filters worktrees by branch, path, or state", () => {
    expect(filterWorktrees(SAMPLE_WORKTREES, "")).toHaveLength(3);
    expect(filterWorktrees(SAMPLE_WORKTREES, "feat/worktrees").map((w) => w.path)).toEqual(["/repos/app-feat"]);
    expect(filterWorktrees(SAMPLE_WORKTREES, "app-gone").map((w) => w.path)).toEqual(["/repos/app-gone"]);
  });

  it("formats main, current, locked, prunable, and missing state badges", () => {
    expect(worktreeStateBadges(SAMPLE_WORKTREES[0]!)).toEqual(["Main", "Current"]);
    expect(worktreeStateBadges(SAMPLE_WORKTREES[1]!)).toEqual(["Locked"]);
    expect(worktreeStateBadges(SAMPLE_WORKTREES[2]!)).toEqual(["Prunable", "Missing"]);
  });
});
