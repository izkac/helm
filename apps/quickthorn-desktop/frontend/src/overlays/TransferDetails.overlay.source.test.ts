import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const details = readFileSync(new URL("../queue/TransferDetails.tsx", import.meta.url), "utf8");
const conflict = readFileSync(new URL("../queue/ConflictCard.tsx", import.meta.url), "utf8");
const shell = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
const suppress = readFileSync(new URL("./suppress.ts", import.meta.url), "utf8");
const store = readFileSync(new URL("../queue/store.ts", import.meta.url), "utf8");

describe("transfer details — overlay coordination", () => {
  it("is a native modal dialog dismissed only through closeShellDialog", () => {
    expect(details).toContain("<dialog");
    expect(details).toContain("dialogRef?.showModal()");
    expect(details).toContain("closeShellDialog(dialogRef)");
    expect(details).toMatch(/function requestClose[\s\S]*closeShellDialog/);
  });

  it("Close and Escape do not send pause or cancel", () => {
    const closeFn = details.slice(
      details.indexOf("function requestClose"),
      details.indexOf("function requestClose") + 220,
    );
    expect(closeFn).toContain("closeShellDialog");
    expect(closeFn).not.toMatch(/onAction|pause|cancel/i);
    expect(store).toMatch(/function closeDetails[\s\S]*?setDetailsJobId\(undefined\)/);
    expect(store).not.toMatch(/function closeDetails[\s\S]{0,250}(PauseJob|CancelJob)/);
  });

  it("completion does not clear detailsJobId — only closeDetails does", () => {
    const updated = store.slice(
      store.indexOf("async function onJobUpdated"),
      store.indexOf("async function runJobAction"),
    );
    expect(updated).toContain("async function onJobUpdated");
    expect(updated).not.toContain("setDetailsJobId(undefined)");
  });

  it("wires transferDetailsOpen into OverlayChordState and main.tsx overlays", () => {
    expect(suppress).toContain("transferDetailsOpen");
    expect(suppress).toContain("state.transferDetailsOpen === true");
    expect(shell).toMatch(/transferDetailsOpen:\s*queue\.detailsJobId\(\)/);
  });

  it("keeps a single modal trap: Details is the native dialog, ConflictCard stays aria-modal false", () => {
    expect(conflict).toContain('aria-modal="false"');
    expect(conflict).not.toContain('aria-modal="true"');
    expect(details).not.toContain("ConflictCard");
  });

  it("reopenConflict closes Details before conflict.reopen so the card is not under a native dialog", () => {
    const reopen = store.slice(
      store.indexOf('if (action === "reopenConflict")'),
      store.indexOf("const command = commandForAction"),
    );
    expect(reopen).toContain("closeDetails(");
    expect(reopen).toContain("conflict.reopen");
    expect(reopen.indexOf("closeDetails(")).toBeLessThan(reopen.indexOf("conflict.reopen"));
  });

  it("on dismiss, focus returns to the Queue toggle when the invoker is gone", () => {
    expect(details).toContain('aria-controls="job-panel"');
    expect(details).toMatch(/\.focus\(/);
  });

  it("footer actions are real buttons so Tab reaches them and Enter activates", () => {
    expect(details).toMatch(/type="button"[\s\S]*Cancel operation/);
    expect(details).toMatch(/type="button"[^>]*onClick=\{\(\) => requestClose\(\)\}>\{isTerminal\(\) \? "Close" : "Hide"\}/);
    expect(details).toContain('data-action="cancel"');
  });
});
