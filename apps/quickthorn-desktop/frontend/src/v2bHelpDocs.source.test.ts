import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const readRepoDoc = (name: string) =>
  readFileSync(new URL(`../../../../docs/${name}`, import.meta.url), "utf8").replace(
    /\s+/g,
    " ",
  );

describe("V2-b Help and final input acceptance documentation", () => {
  it("explains that F1 projects the active registry and keymap", () => {
    for (const guide of [readRepoDoc("user-guide.md"), readRepoDoc("running-quickthorn.md")]) {
      expect(guide).toContain("F1 opens Keyboard Help");
      expect(guide).toContain("active command registry and keymap");
      expect(guide).toContain("alternate bindings and unbound commands");
      expect(guide).toContain("reopen Help");
    }
  });

  it("closes V2-b only with both exact packaged input workflows", () => {
    const plan = readRepoDoc("V2-PLAN.md");
    expect(plan).toContain("**V2-b: complete.**");
    expect(plan).toContain("pointer-driven and keyboard-only");
    expect(plan).toContain("exact packaged WebKit release binary");
    expect(plan).not.toContain("**Still open:** F1 live-keymap help");
  });
});
