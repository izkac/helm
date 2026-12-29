import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const readRepoDoc = (name: string) =>
  readFileSync(new URL(`../../../../../docs/${name}`, import.meta.url), "utf8");

describe("context-menu documentation status", () => {
  it("documents the shipped user and operator paths", () => {
    expect(readRepoDoc("user-guide.md")).toContain("Right-click a file row");
    expect(readRepoDoc("running-quickthorn.md")).toContain("### Desktop file context menu");
  });

  it("keeps the context menu accepted when V2-b closes", () => {
    const plan = readRepoDoc("V2-PLAN.md");
    expect(plan).toContain("**Context menu: implemented and accepted.**");
    expect(plan).toContain("**In-app drag and drop: implemented and accepted.**");
    expect(plan).toContain("**V2-b: complete.**");
  });
});
