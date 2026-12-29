/**
 * workspace-find-redesign task 4.2 — the shell's side of Discard search:
 * core's `find.cancel` drops every pane's fed results, so after the dialog
 * reports a discard the shell refetches the workspace instead of leaving a
 * pane on its stale Find results projection.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");

describe("main.tsx Discard search wiring", () => {
  it("refetches the workspace after the dialog reports a discard", () => {
    const from = main.indexOf("<FindOverlay");
    expect(from).toBeGreaterThan(-1);
    const overlay = main.slice(from, main.indexOf("/>", from));
    expect(overlay).toMatch(/onDiscarded=\{\(\) => void refetch\(\)\}/);
  });

  it("refreshes the panes when a Jump or Show in pane lands after the dialog was hidden", () => {
    const from = main.indexOf("<FindOverlay");
    const overlay = main.slice(from, main.indexOf("/>", from));
    expect(overlay).toMatch(/onPanesChanged=\{\(\) => void refetch\(\)\}/);
  });
});
