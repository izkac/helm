import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { auditFilePanelChromeWiring } from "./filePanelChromeWiringAudit";
const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
const unit = readFileSync(new URL("./filePanelSortOrchestrator.ts", import.meta.url), "utf8");
const controller = readFileSync(new URL("./paneChromeController.ts", import.meta.url), "utf8");
const audit = (p = panel, u = unit, c = controller) => auditFilePanelChromeWiring(p, u, c);

describe("FilePanel breadcrumb/location production AST audit", () => {
  it("pins the actual shipped path", () => expect(audit()).toEqual([]));
  it("retains no-op and constant-target mutations", () => {
    expect(audit(panel.replace("navigateBreadcrumb(crumb.target)", "Promise.resolve()"))).not.toEqual([]);
    expect(audit(panel.replace("navigateBreadcrumb(crumb.target)", 'navigateBreadcrumb("/")'))).not.toEqual([]);
  });
  it("retains exact navigation target mutations", () => {
    expect(audit(panel, unit, controller.replace("path: target", 'path: target.split("/")[0]'))).not.toEqual([]);
  });
  it("retains named Location breadcrumb separator mutations", () => {
    expect(audit(panel.replace("index() > 0", "false"))).not.toEqual([]);
  });
  it("retains visual glyph, exact live aria-current, and production action wiring mutations", () => {
    expect(audit(panel.replace('providerGlyph(snapshot().provider_kind).paths', 'providerGlyph("Unknown").paths'))).not.toEqual([]);
    expect(audit(panel.replace('aria-current={index() === snapshot().breadcrumbs.length - 1 ? "location" : undefined}', 'aria-current="location"'))).not.toEqual([]);
    const liveCurrentRemovedWithTopLevelDecoy = panel
      .replace('aria-current={index() === snapshot().breadcrumbs.length - 1 ? "location" : undefined}', "")
      .replace("export function FilePanel", 'const deadBreadcrumb = <button aria-current={index() === snapshot().breadcrumbs.length - 1 ? "location" : undefined} />;\nexport function FilePanel');
    expect(audit(liveCurrentRemovedWithTopLevelDecoy)).not.toEqual([]);
  });
  it("pins the drive-menu button to the shell-routed onDriveMenu prop", () => {
    expect(audit(panel.replace("onClick={() => props.onDriveMenu()}", "onClick={() => undefined}"))).not.toEqual([]);
    expect(audit(panel.replace("data-testid={paneDriveMenuTestId(props.side)}", 'data-testid="pane-left-drive-menu"'))).not.toEqual([]);
    const liveDriveMenuGuttedWithTopLevelDecoy = panel
      .replace("onClick={() => props.onDriveMenu()}", "onClick={() => undefined}")
      .replace("export function FilePanel", 'const deadDriveMenu = <button data-testid={paneDriveMenuTestId(props.side)} onClick={() => props.onDriveMenu()} />;\nexport function FilePanel');
    expect(audit(liveDriveMenuGuttedWithTopLevelDecoy)).not.toEqual([]);
  });
  it("retains hot-path window query mutations", () => {
    expect(audit(panel, unit.replace('fetchPanelWindow(options.queryCore, tab, request)', 'fetchPanelProjection(options.queryCore, tab, request)'))).not.toEqual([]);
  });
  it("allows a full projection only at a source transition", () => {
    expect(audit(panel, unit.replace("!matchingPanelSource(chrome, result.window)", "true"))).not.toEqual([]);
  });
  it("pins every live FilePanel window trigger to the local window-only route", () => {
    expect(audit(panel.replace("await sortOrchestrator.fetchWindow(request);", "await sortOrchestrator.initial(request);"))).not.toEqual([]);
    expect(audit(panel.replace('onScroll={() => void fetchWindow()}', 'onScroll={() => void sortOrchestrator.initial(windowFor(currentViewport(), props.total))}'))).not.toEqual([]);
    expect(audit(panel.replace("void fetchWindow();", "void sortOrchestrator.fetch(windowFor(currentViewport(), props.total));"))).not.toEqual([]);
    expect(audit(panel.replace("() => void fetchWindow(true)", "() => void sortOrchestrator.initial(windowFor(currentViewport(), props.total))"))).not.toEqual([]);
    expect(audit(panel.replace("void sortOrchestrator.initial(firstScreenFor(currentViewport(), props.total))", "void fetchWindow(true)"))).not.toEqual([]);
  });
  it("does not accept dead descendant decoys for a mutated live route", () => {
    const mutated = panel.replace("await sortOrchestrator.fetchWindow(request);", "await sortOrchestrator.initial(request);")
      .replace("// A tab load owns", "if (false) { async function fetchWindow() { await sortOrchestrator.fetchWindow(request); } }\n  // A tab load owns");
    expect(audit(mutated)).not.toEqual([]);
  });
  it("rejects dead and ambiguous breadcrumb subtrees in the live return", () => {
    const start = panel.indexOf('            <nav class="panel__breadcrumbs"');
    const end = panel.indexOf("            </nav>", start) + "            </nav>".length;
    const exactBreadcrumb = panel.slice(start, end);
    const withoutLiveCurrent = panel.replace(
      'aria-current={index() === snapshot().breadcrumbs.length - 1 ? "location" : undefined}',
      "",
    );
    const deadBeforeChrome = withoutLiveCurrent.replace(
      "      <Show when={chrome()}>",
      `      <Show when={false}>${exactBreadcrumb}</Show>
      <Show when={chrome()}>`,
    );
    const deadInsideChrome = withoutLiveCurrent.replace(
      '          return <div class="panel__chrome">',
      `          return <div class="panel__chrome"><Show when={false}>${exactBreadcrumb}</Show>`,
    );
    const duplicateDirectBreadcrumb = panel.replace(
      exactBreadcrumb,
      `${exactBreadcrumb}
${exactBreadcrumb}`,
    );

    expect(audit(deadBeforeChrome)).not.toEqual([]);
    expect(audit(deadInsideChrome)).not.toEqual([]);
    expect(audit(duplicateDirectBreadcrumb)).not.toEqual([]);
  });
  it("retains revision plus total effect dependencies", () => {
    expect(audit(panel.replace(
      "() => props.total, () => void fetchWindow(true)",
      "() => 0, () => void fetchWindow(true)",
    ))).not.toEqual([]);
  });
  it("pins memoized revision and total refresh to the live forced window route", () => {
    expect(audit(panel.replace(
      "createFilePanelForcedRefreshEffect(() => props.revision, () => props.total, () => void fetchWindow(true));",
      "",
    ))).not.toEqual([]);
    expect(audit(panel.replace("() => void fetchWindow(true)", "() => void fetchWindow()"))).not.toEqual([]);
  });
});
