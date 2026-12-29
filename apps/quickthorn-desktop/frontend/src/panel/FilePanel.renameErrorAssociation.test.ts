import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import { inlineRenameTestId } from "./inlineRename";

/**
 * The inline rename error's accessibility association, as a structure that can
 * actually resolve.
 *
 * Review round 1, finding 7: the editor declared
 * `aria-describedby={inlineRenameTestId(side).error}` while the error element
 * carried only `data-testid`, so the value named no element id at all and the
 * description association resolved to nothing. The old source test asserted
 * the attribute STRING existed, which passes in both the broken and the fixed
 * shape — exactly the kind of assertion that let the defect ship.
 *
 * So this pins the real requirement: the value the input describes itself with
 * must be an `id` on the error element. `data-testid` and `aria-describedby`
 * are different namespaces, so the error element must literally carry
 * `id={inlineRenameTestId(props.side).error}`.
 */
const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");

/** The banner element's own attribute list. */
function errorElementAttributes(): string {
  const start = panel.indexOf('class="row__rename-error"');
  expect(start, "the inline error banner must exist").toBeGreaterThan(-1);
  const open = panel.lastIndexOf("<", start);
  const close = panel.indexOf(">", start);
  return panel.slice(open, close + 1);
}

describe("inline rename error association", () => {
  it("gives the error element the id the editor describes itself with", () => {
    const attributes = errorElementAttributes();
    expect(
      attributes,
      "the error element must carry a real `id`, not only a test id",
    ).toContain("id={inlineRenameTestId(props.side).error}");
  });

  it("names that id from the editor's own aria-describedby", () => {
    const input = panel.indexOf('class="row__rename row__rename-input"');
    expect(input, "the rename input must exist").toBeGreaterThan(-1);
    const describedBy = panel.slice(input, input + 900);
    expect(describedBy).toContain("aria-describedby");
    expect(describedBy).toContain("inlineRenameTestId(props.side).error");
  });

  it("keeps the test id and the element id from drifting apart", () => {
    // One source for both, so renaming the id cannot silently orphan the
    // `aria-describedby` reference or the Playwright locator.
    expect(inlineRenameTestId("left").error).toBe("pane-left-inline-rename-error");
    const attributes = errorElementAttributes();
    expect(attributes).toContain("data-testid={inlineRenameTestId(props.side).error}");
    expect(attributes).toContain("id={inlineRenameTestId(props.side).error}");
  });
});
