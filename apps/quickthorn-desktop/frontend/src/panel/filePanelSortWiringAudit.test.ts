import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { auditFilePanelSortWiring } from "./filePanelSortWiringAudit";

const filePanel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
const orchestrator = readFileSync(new URL("./filePanelSortOrchestrator.ts", import.meta.url), "utf8");
const audit = (panelSource: string, unitSource = orchestrator) => auditFilePanelSortWiring(panelSource, unitSource);

describe("FilePanel sort wiring AST audit", () => {
  it("pins the real native click through the handler into the production unit", () => {
    expect(audit(filePanel)).toEqual([]);
  });

  it("rejects realistic FilePanel no-op, constant-key, and early-return mutations", () => {
    expect(audit(filePanel.replace("onClick={() => void sortByHeader(header.key)}", "onClick={() => undefined}"))).not.toEqual([]);
    expect(audit(filePanel.replace("sortByHeader(header.key)", 'sortByHeader("Name")'))).not.toEqual([]);
    expect(audit(filePanel.replace("    const request = held()", `    return;
    const request = held()`))).not.toEqual([]);
  });

  it("rejects production-unit constant-key and no-op mutations", () => {
    expect(audit(filePanel, orchestrator.replace("}, key);", '}, "Name");'))).not.toEqual([]);
    expect(audit(filePanel, orchestrator.replace(`    async activate(key: SortKey, request: WindowRequest): Promise<void> {
      const seq = ++sequence;`, `    async activate(key: SortKey, request: WindowRequest): Promise<void> {
      return;
      const seq = ++sequence;`))).not.toEqual([]);
  });

  it("rejects a dead activate decoy inside the clicked FilePanel handler", () => {
    const deadActivateDecoy = filePanel.replace(
      "    await sortOrchestrator.activate(key, request);",
      `    if (false) void sortOrchestrator.activate(key, request);
    return;`,
    );
    expect(audit(deadActivateDecoy)).not.toEqual([]);
  });

  it("rejects a dead sortPaneByHeader decoy inside production activate", () => {
    const deadSortDecoy = orchestrator.replace(
      "        await sortPaneByHeader(options.commandGateway, {",
      `        if (false) await sortPaneByHeader(options.commandGateway, {`,
    ).replace(
      "        }, key);",
      `        }, key);
        return;`,
    );
    expect(audit(filePanel, deadSortDecoy)).not.toEqual([]);
  });

  it("is not fooled by aliases or unrelated valid-looking delegation", () => {
    const aliasedConstant = filePanel.replace(
      "onClick={() => void sortByHeader(header.key)}",
      'onClick={() => { const key = "Name"; void sortByHeader(key); }}',
    );
    expect(audit(aliasedConstant)).not.toEqual([]);
    const noOpWithDecoy = filePanel.replace(
      "onClick={() => void sortByHeader(header.key)}",
      "onClick={() => undefined}",
    ) + "\nfunction decoy(header: { key: \"Name\" }) { void sortByHeader(header.key); }";
    expect(audit(noOpWithDecoy)).not.toEqual([]);
    const legitimateDecoyElsewhere = filePanel
      + "\nfunction decoy(header: { key: \"Name\" }) { void sortByHeader(header.key); }";
    expect(audit(legitimateDecoyElsewhere)).toEqual([]);
  });

});
