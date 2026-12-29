import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const readRepoDoc = (name: string) =>
  readFileSync(new URL(`../../../../docs/${name}`, import.meta.url), "utf8").replace(
    /\s+/g,
    " ",
  );

describe("global undo documentation contract", () => {
  it("documents global ownership, placement, and the shared entry points", () => {
    const userGuide = readRepoDoc("user-guide.md");
    const runningGuide = readRepoDoc("running-quickthorn.md");

    for (const guide of [userGuide, runningGuide]) {
      expect(guide).toContain("Ctrl+Z");
      expect(guide).toContain("global activity row");
      expect(guide).toContain("above the function-key bar");
      expect(guide).toContain("outside both panes");
      expect(guide).toMatch(/workspace.global|workspace's global/);
    }

    expect(runningGuide).toContain("quickthorn-cli undo --queue DIR");
    expect(runningGuide).toContain("`file.undo` | `Ctrl+Z`");
  });

  it("lists safe effects and fail-closed refusal classes", () => {
    for (const guide of [readRepoDoc("user-guide.md"), readRepoDoc("running-quickthorn.md")]) {
      for (const operation of [
        "copy",
        "move",
        "rename",
        "multi-rename",
        "create",
        "mkdir",
        "pack",
        "trash",
      ]) {
        expect(guide.toLowerCase()).toContain(operation);
      }
      expect(guide).toContain("Permanent delete");
      expect(guide.toLowerCase()).toContain("changed");
      expect(guide.toLowerCase()).toContain("occupied");
      expect(guide.toLowerCase()).toContain("unsupported");
      expect(guide.toLowerCase()).toContain("busy");
    }
  });

  it("records the Total Commander deviation and canonical architecture boundary", () => {
    const migration = readRepoDoc("tc-migration.md");
    const conceptual = readRepoDoc("architecture-map.md");
    const founding = readRepoDoc("ARCHITECTURE.md");

    expect(migration).toContain("Ctrl+Z");
    expect(migration).toContain("Edit file comment");
    expect(migration).toContain("Undo latest safe file job");

    for (const architecture of [conceptual, founding]) {
      expect(architecture).toContain("workspace-global undo list");
      expect(architecture).toContain("submission sequence");
      expect(architecture).toContain("ordinary reverse job");
    }
  });

  it("shows reset restoring the shipped Ctrl+Z binding", () => {
    const runningGuide = readRepoDoc("running-quickthorn.md");
    expect(runningGuide).toContain("reset restored the shipped Ctrl+Z");
    expect(runningGuide).toContain("file.undo Ctrl+Z");
    expect(runningGuide).not.toContain("Ctrl+Z is gone");
  });
});
