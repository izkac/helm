import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { auditFilePanelQuickFilterWiring } from "./filePanelQuickFilterWiringAudit";
const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
const orchestrator = readFileSync(new URL("./filePanelSortOrchestrator.ts", import.meta.url), "utf8");
const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");

describe("live quick-filter structural wiring", () => {
  it("pins the production input, Escape, status, publication, and Ctrl+F routes", () => expect(auditFilePanelQuickFilterWiring(panel, orchestrator, main)).toEqual([]));
  it.each([
    ["constant draft", (s: string) => s.replace("projectionState.editDraft(event.currentTarget.value)", "projectionState.editDraft(\"constant\")")],
    ["no filter call", (s: string) => s.replace("void applyFilter(event.currentTarget.value)", "void Promise.resolve()")],
    ["escape no stop", (s: string) => s.replace("event.stopPropagation();", "")],
    ["escape unconditional focus", (s: string) => s.replace('if (outcome === "published") scroller?.focus();', "scroller?.focus();")],
    ["status wrong total", (s: string) => s.replace("filterMatchStatus(chrome()?.filter ?? null, window_())", "filterMatchStatus(chrome()?.filter ?? null, { ...window_()!, total: props.total })")],
  ])("rejects %s", (_name, mutate) => expect(auditFilePanelQuickFilterWiring(mutate(panel), orchestrator, main)).not.toEqual([]));
  it("rejects missing successful quick-filter focus route", () => expect(auditFilePanelQuickFilterWiring(panel, orchestrator, main.replace('if (id === "ui.quick_filter_open")', 'if (id === "ui.quick_filter_missing")'))).not.toEqual([]));
  it("rejects constant SetFilter typing mutation", () => expect(auditFilePanelQuickFilterWiring(panel, orchestrator.replace("{ SetFilter: { pattern } }", '{ SetFilter: { pattern: "" } }'), main)).not.toEqual([]));
});
