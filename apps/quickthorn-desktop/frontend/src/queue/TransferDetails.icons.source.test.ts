/**
 * Task 9.3 (`workspace-operations-redesign`): the Files table's Status cell
 * renders a per-row Phosphor status icon beside the existing state text —
 * text stays, because the spec requires state to be legible by text as well
 * as colour, not colour/icon alone.
 */
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const component = readFileSync(new URL("./TransferDetails.tsx", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");

describe("TransferDetails — Files table per-row status icon", () => {
  it("renders a vendored Phosphor icon per row, beside the state text", () => {
    expect(component).toContain("fileOutcomeIcon(");
    expect(component).toContain("fileOutcomeIconTone(");
    expect(component).toContain("phosphorPaths[");
    // Text stays: the existing `fileOutcomeState(` call is not replaced by
    // the icon.
    expect(component).toContain("fileOutcomeState(");
  });

  it("styles the row icon only through .transfer-details__table* rules, using existing semantic tokens", () => {
    expect(component).toContain("transfer-details__table-icon");
    expect(styles).toMatch(/\.transfer-details__table-icon\s*\{/);
    expect(styles).toContain("--danger");
    expect(styles).toContain("--action");
  });
});
