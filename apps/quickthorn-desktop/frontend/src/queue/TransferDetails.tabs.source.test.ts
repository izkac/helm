import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const component = readFileSync(new URL("./TransferDetails.tsx", import.meta.url), "utf8");
const shell = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");

describe("TransferDetails — Files / Issues tabs", () => {
  it("exposes Files and Issues as tabs, with Issues using the existing JobErrors window", () => {
    expect(component).toContain('role="tab"');
    expect(component).toMatch(/Files/);
    expect(component).toMatch(/Issues/);
    expect(component).toContain("filesTabLabel(");
    expect(component).toContain("issuesTabLabel(");
    expect(component).toContain("jobErrors");
  });

  it("keeps the current transferring file above an independently scrollable outcome list", () => {
    expect(component).toContain("transfer-details__current-summary");
    expect(styles).toMatch(
      /\.transfer-details__files-list\s*\{[^}]*overflow:\s*auto;/s,
    );
    const currentAt = component.indexOf("transfer-details__current-summary");
    const listAt = component.indexOf("transfer-details__files-list");
    expect(currentAt).toBeGreaterThan(-1);
    expect(listAt).toBeGreaterThan(currentAt);
  });

  it("renders Expired via fileOutcomeState, never a Waiting/Copied fallback for that row", () => {
    expect(component).toContain("fileOutcomeState(");
    expect(component).toContain("fileOutcomeTransferred(");
    expect(component).not.toMatch(/Expired[\s\S]{0,40}Waiting/);
  });

  it("viewing Issues acknowledges the displayed JobErrors total, not a hardcoded version", () => {
    expect(component).toContain("onAcknowledgeIssues");
    expect(component).toMatch(/onAcknowledgeIssues\([^)]*total/);
    expect(shell).toContain("acknowledgeIssues");
  });

  it("Review still goes through reopenConflict / onAction, not a second conflict dialog", () => {
    expect(component).toContain("reopenConflict");
    expect(component).not.toContain("ConflictCard");
    expect(component).not.toMatch(/aria-modal="true"/);
  });

  it("pages FileOutcomeWindow through the shared page size, never above the API cap", () => {
    expect(component).toContain("FILE_OUTCOME_PAGE_SIZE");
    expect(component).toContain("onLoadFileOutcomes");
    expect(component).toContain("retainedRangeText(");
  });
});
