import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");

// UX-02: every route that reports `needsName` (chords, palette, fn-bar,
// context menu Pack…) must open the dialog matching the command.
describe("argument prompt wiring", () => {
  it("opens the prompt through one function from the chord and shell routes", () => {
    expect(main).toContain("onNeedsName: (id) => void openArgumentPrompt(id),");
    expect(main).toMatch(/onNeedsName: \(id\) => \{\s*setMessage\(null\);\s*void openArgumentPrompt\(id\);/);
    expect(main).not.toContain("onNeedsName: setNamePromptId");
  });

  it("passes the archive password gate to the shared shell activation route", () => {
    const start = main.indexOf("const routeShellActivation = createShellCommandActivator({");
    expect(start).toBeGreaterThanOrEqual(0);
    const end = main.indexOf("\n  });", start);
    expect(end).toBeGreaterThan(start);
    expect(main.slice(start, end)).toContain("withArchivePassword: archivePasswords.run");
  });

  it("renders the Pack and pattern dialogs by prompt kind and submits through one path", () => {
    expect(main).toMatch(/argumentPromptKind\(id\(\)\) === "pack"[\s\S]*?<PackPrompt[\s\S]*?onConfirm=\{submitPackCommand\}/);
    expect(main).toMatch(/argumentPromptKind\(id\(\)\) === "pattern"[\s\S]*?<PatternPrompt[\s\S]*?submitNamedCommand\(id\(\), pattern\)/);
    expect(main).toContain('if ("pattern" in args) recordPattern(args.pattern);');
  });
});
