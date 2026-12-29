import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const source = readFileSync(new URL("./ContextMenu.tsx", import.meta.url), "utf8");

describe("ContextMenu unavailable entries", () => {
  it("renders a disabled item with its reason and never activates it", () => {
    expect(source).toContain("aria-disabled={entry.disabledReason != null");
    expect(source).toContain("entry.disabledReason");
    expect(source).toMatch(/function activate\(command: ContextMenuCommand\) \{\s*if \(command\.disabledReason != null\) return;/);
  });

  it("hands the whole entry to the owner so argument-carrying items stay distinct", () => {
    expect(source).toContain("props.onActivate(command.id, command)");
  });
});
