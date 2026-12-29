import { readFileSync } from "node:fs";
import ts from "typescript";
import { describe, expect, it } from "vitest";

const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
const api = readFileSync(new URL("../api.ts", import.meta.url), "utf8");
const overlay = readFileSync(new URL("../overlays/LocationsOverlay.tsx", import.meta.url), "utf8");
const switcher = readFileSync(new URL("../overlays/locationsSwitcher.ts", import.meta.url), "utf8");
const orchestrator = readFileSync(new URL("./filePanelSortOrchestrator.ts", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");
const webkit = readFileSync(new URL("../../e2e/pane-capacity.spec.ts", import.meta.url), "utf8");

function attrText(source: ts.SourceFile, node: ts.JsxOpeningLikeElement, name: string): string | null {
  const attr = node.attributes.properties.find(
    (candidate): candidate is ts.JsxAttribute => ts.isJsxAttribute(candidate) && candidate.name.getText(source) === name,
  );
  return attr?.initializer?.getText(source) ?? null;
}

function filePanelRoot(sourceText: string): { source: ts.SourceFile; root: ts.JsxElement } {
  const source = ts.createSourceFile("FilePanel.tsx", sourceText, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  let root: ts.JsxElement | undefined;
  const visit = (node: ts.Node) => {
    if (ts.isFunctionDeclaration(node) && node.name?.text === "FilePanel") {
      const findReturn = (child: ts.Node) => {
        if (ts.isReturnStatement(child) && child.expression && ts.isParenthesizedExpression(child.expression)) {
          const expression = child.expression.expression;
          if (ts.isJsxElement(expression) && attrText(source, expression.openingElement, "class") === '"panel"') root = expression;
        }
        ts.forEachChild(child, findReturn);
      };
      ts.forEachChild(node, findReturn);
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
  if (!root) throw new Error("FilePanel root JSX was not found");
  return { source, root };
}

function elements(root: ts.Node): ts.JsxElement[] {
  const found: ts.JsxElement[] = [];
  const visit = (node: ts.Node) => {
    if (ts.isJsxElement(node)) found.push(node);
    ts.forEachChild(node, visit);
  };
  visit(root);
  return found;
}

describe("FilePanel capacity production wiring", () => {
  it("renders one always-mounted strip from the live pane chrome snapshot", () => {
    const parsed = filePanelRoot(panel);
    const direct = parsed.root.children.filter(ts.isJsxElement);
    const footers = direct.filter((node) => attrText(parsed.source, node.openingElement, "class") === '"panel__footer"');
    const strips = elements(parsed.root).filter(
      (node) => attrText(parsed.source, node.openingElement, "class") === '"panel__capacity"',
    );

    expect(footers).toHaveLength(1);
    expect(strips).toHaveLength(1);
    expect(panel).toContain('import { paneCapacityPresentation } from "./paneCapacity";');
    expect(panel).toContain("paneCapacityPresentation(chrome()?.capacity, capacityPending())");
    expect(attrText(parsed.source, strips[0]!.openingElement, "data-testid")).toBe("{`pane-${props.side}-capacity`}");
    expect(attrText(parsed.source, strips[0]!.openingElement, "data-capacity-state")).toBe("{capacity().state}");
  });

  it("exposes one pane-labelled determinate meter without a live region", () => {
    const parsed = filePanelRoot(panel);
    const strip = elements(parsed.root)
      .find((node) => attrText(parsed.source, node.openingElement, "class") === '"panel__capacity"');
    expect(strip).toBeDefined();
    const descendants = elements(strip!);
    const meters = descendants.filter((node) => attrText(parsed.source, node.openingElement, "role") === '"meter"');

    expect(meters).toHaveLength(1);
    const meter = meters[0]!.openingElement;
    expect(attrText(parsed.source, meter, "data-testid")).toBe("{`pane-${props.side}-capacity-track`}");
    expect(attrText(parsed.source, meter, "aria-label")).toBe("{`${paneLabel()} used space`}");
    expect(attrText(parsed.source, meter, "aria-valuemin")).toBe("{0}");
    expect(attrText(parsed.source, meter, "aria-valuemax")).toBe("{capacity().totalBytes!}");
    expect(attrText(parsed.source, meter, "aria-valuenow")).toBe("{capacity().usedBytes!}");
    expect(attrText(parsed.source, meter, "aria-valuetext")).toBe("{capacity().meterText!}");
    expect(descendants.some((node) => attrText(parsed.source, node.openingElement, "aria-live") != null)).toBe(false);
    expect(panel).toContain('data-testid={`pane-${props.side}-capacity-fill`}');
    expect(panel).toContain("width: `${capacity().usedRatio! * 100}%`");
  });

  it("uses existing track and active-pane tokens with no component interaction", () => {
    expect(styles).toMatch(/\.panel__capacity-track\s*\{[^}]*background:\s*var\(--action-track\)/s);
    expect(styles).toMatch(/\.panel__capacity-fill\s*\{[^}]*background:\s*var\(--action\)/s);
    expect(styles).not.toMatch(/\.pane\[data-active="false"\]\s+\.panel__capacity-fill\s*\{/s);
    expect(panel).not.toContain("onClick={capacity");
    expect(panel).not.toContain('tabindex="0" class="panel__capacity');
  });

  it("hydrates once at mount and refreshes both panes through the chrome-only path", () => {
    const mount = main.indexOf("onMount(() => {");
    const hydration = main.indexOf("void runPaneCapacityHydration({", mount);
    const nextStartupCall = main.indexOf("void queueStatus()", hydration);
    const hydrationBlock = main.slice(hydration, nextStartupCall);

    expect(main).not.toContain('await query("Locations")');
    expect(main).not.toContain("warmLocationsForPaneCapacity");
    expect(api).toContain('invoke<void>("hydrate_pane_capacity")');
    expect(api).toContain('invoke<boolean>("refresh_pane_capacity")');
    expect(api).not.toContain('invoke<void>("run_query", { query: "Locations" })');
    expect(main).toContain(
      'import { hydratePaneCapacity, query, queueStatus, refreshPaneCapacity, CoreError } from "./api";',
    );
    expect(main.match(/hydrate: hydratePaneCapacity/g) ?? []).toHaveLength(1);
    expect(mount).toBeGreaterThan(-1);
    expect(hydration).toBeGreaterThan(mount);
    expect(nextStartupCall).toBeGreaterThan(hydration);
    expect(hydrationBlock).toContain("hydrate: hydratePaneCapacity");
    expect(hydrationBlock).toContain("setPaneCapacityPending(false)");
    expect(hydrationBlock.match(/setPaneCapacityRevision\(/g) ?? []).toHaveLength(1);
    expect(hydrationBlock).toContain('console.error("could not hydrate pane capacity", error)');
    expect(main).toContain("const [workspace, { refetch }] = createResource(loadWorkspace)");
    // The Locations menu used to be a second capacity trigger: it ran
    // `locations.list { refresh: true }`, which re-measured drives, and then
    // told the shell to re-read through `onLoaded`. Task 5.1 removed that
    // refresh (the switcher must cost nothing to open), so the announcement
    // went with it — there is no longer anything newer to pick up.
    expect(switcher).not.toContain('execute("locations.list"');
    expect(switcher).not.toContain("hydratePaneCapacity");
    expect(switcher.match(/gateway\.execute\("([^"]+)"/g) ?? []).toEqual([
      'gateway.execute("locations.open"',
      'gateway.execute("connections.connect"',
      'gateway.execute("locations.browse_network"',
    ]);
    expect(overlay).toContain("loadSwitcherSnapshot");
    expect(overlay).not.toContain("onLoaded");
    // What still drives pane capacity, and it is the path FilePanel uses
    // today: one startup hydration bumps `capacityRevision`, and the panel's
    // own effect answers it with `sortOrchestrator.refreshChrome()` — the
    // same `Query::PaneChrome` read every navigation, sort and filter makes,
    // so the footer keeps tracking its tab's location with no menu involved.
    expect(main).toContain("void runPaneCapacityHydration({");
    expect(panel).toContain("createEffect(on(capacityRevision, async (revision) => {");
    expect(panel).toContain("await sortOrchestrator.refreshChrome();");
    expect(main).toContain("const [paneCapacityPending, setPaneCapacityPending] = createSignal(true)");
    expect(main).toContain("const [paneCapacityRevision, setPaneCapacityRevision] = createSignal(0)");
    expect(main.match(/capacityRevision=\{paneCapacityRevision\(\)\}/g) ?? []).toHaveLength(2);
    expect(main.match(/capacityPending=\{paneCapacityPending\(\)\}/g) ?? []).toHaveLength(2);
    expect(panel).toContain("paneCapacityPresentation(chrome()?.capacity, capacityPending())");
    expect(panel).toContain("const [settledCapacityRevision, setSettledCapacityRevision] = createSignal(capacityRevision())");
    expect(panel).toContain("props.capacityPending || capacityRevision() !== settledCapacityRevision()");
    expect(panel).toContain("if (capacityRevision() === revision) setSettledCapacityRevision(revision)");
    expect(panel).toContain("await sortOrchestrator.refreshChrome()");
    expect(panel).not.toMatch(/capacityRevision[\s\S]{0,160}fetchWindow\(true\)/);
    expect(panel).toContain("projectionState.publishChrome(tab, nextChrome)");
    expect(orchestrator).toContain("async refreshChrome(): Promise<void>");
    expect(orchestrator).toContain("const revision = ++capacitySequence");
    expect(orchestrator).not.toContain("async refreshChrome(request:");
    expect(orchestrator).toContain("fetchPaneChrome(options.queryCore, tab)");
  });

  it("keeps a dedicated real-WebKit product assertion", () => {
    expect(webkit).toContain('getByTestId(`pane-${side}-capacity`)');
    expect(webkit).toContain('getByRole("meter", { name: `${paneLabel} used space` })');
    expect(webkit).toContain('getComputedStyle(active).backgroundColor');
    expect(webkit).toContain('pane[data-active="true"]');
    expect(webkit).toContain("aria-valuetext");
    expect(webkit).toContain("expect(now).toBeGreaterThan(0)");
    expect(webkit).toContain("fillBox!.width");
    expect(webkit).toContain("trackBox!.width");
  });
});
