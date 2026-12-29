import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { parentRenameRefusal, type RenameTarget } from "./inlineRename";

// pane-parent-entry final review: Shift+F6 / file.rename with the cursor on
// the `..` row must not open (and then park) an inline editor; the user is
// told there is nothing to act on, exactly as core's NothingChosen says it.
function target(overrides: Partial<RenameTarget>): RenameTarget {
  return {
    index: 0,
    generation: 3,
    source_id: 7,
    pane: "left",
    tab: 1,
    name: "..",
    is_dir: true,
    ...overrides,
  };
}

describe("inline rename and the parent entry", () => {
  it("refuses the parent row with core's nothing-chosen wording", () => {
    expect(parentRenameRefusal(target({ is_parent: true }))).toBe(
      "nothing is selected and no entry is under the cursor — select an entry, or move the cursor onto one",
    );
  });

  it("lets every content row through, including one literally named ..", () => {
    expect(parentRenameRefusal(target({ index: 1, name: "notes.txt", is_dir: false }))).toBeNull();
    expect(parentRenameRefusal(target({ name: "..", is_parent: false, entry_token: "t" }))).toBeNull();
  });

  const main = readFileSync(fileURLToPath(new URL("../main.tsx", import.meta.url)), "utf8").replace(/\s+/g, "");
  const panel = readFileSync(fileURLToPath(new URL("./FilePanel.tsx", import.meta.url)), "utf8").replace(/\s+/g, "");

  it("checks the refusal in the one gateway before any draft opens", () => {
    const gateway = main.slice(main.indexOf("functionopenInlineRename(target:RenameTarget|null){"));
    const refusal = gateway.indexOf("constrefusal=parentRenameRefusal(target);if(refusal!=null){setMessage(refusal);return;}");
    expect(refusal).toBeGreaterThan(-1);
    expect(refusal).toBeLessThan(gateway.indexOf("beginPaneRename("));
  });

  it("carries the row's parent flag into the captured rename target", () => {
    expect(panel).toContain("...(row.is_parent===true?{is_parent:true}:{}),");
  });
});
