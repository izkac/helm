import ts from "typescript";

function parse(name: string, source: string, kind: ts.ScriptKind) { return ts.createSourceFile(name, source, ts.ScriptTarget.Latest, true, kind); }
function nodes(root: ts.Node): ts.Node[] { const out: ts.Node[] = []; const visit = (n: ts.Node) => { out.push(n); ts.forEachChild(n, visit); }; visit(root); return out; }
function compact(value: string): string { return value.replace(/\s+/g, ""); }
function topLevelFunction(tree: ts.SourceFile, name: string): ts.FunctionDeclaration | undefined {
  return tree.statements.find((statement): statement is ts.FunctionDeclaration =>
    ts.isFunctionDeclaration(statement) && statement.name?.text === name);
}
function directFunction(parent: ts.FunctionDeclaration, name: string): ts.FunctionDeclaration | undefined {
  return parent.body?.statements.find((statement): statement is ts.FunctionDeclaration =>
    ts.isFunctionDeclaration(statement) && statement.name?.text === name);
}
function callableBody(tree: ts.SourceFile, name: string): string {
  return topLevelFunction(tree, name)?.body?.getText(tree) ?? "";
}
function returnedMethodBody(tree: ts.SourceFile, owner: string, name: string): string {
  const root = topLevelFunction(tree, owner);
  if (root == null) return "";
  const returns = nodes(root).filter((node): node is ts.ReturnStatement => ts.isReturnStatement(node));
  for (const statement of returns) {
    if (statement.expression == null || !ts.isObjectLiteralExpression(statement.expression)) continue;
    const method = statement.expression.properties.find((property): property is ts.MethodDeclaration =>
      ts.isMethodDeclaration(property) && property.name.getText(tree) === name);
    if (method != null) return method.body?.getText(tree) ?? "";
  }
  return "";
}
function directEffects(tree: ts.SourceFile, owner: ts.FunctionDeclaration): string[] {
  return (owner.body?.statements ?? []).flatMap((statement) => {
    if (!ts.isExpressionStatement(statement) || !ts.isCallExpression(statement.expression)
      || statement.expression.expression.getText(tree) !== "createEffect") return [];
    return [compact(statement.getText(tree))];
  });
}
function attr(tree: ts.SourceFile, element: ts.JsxOpeningLikeElement, name: string): string | undefined {
  return element.attributes.properties.find((item): item is ts.JsxAttribute => ts.isJsxAttribute(item) && item.name.getText(tree) === name)?.initializer?.getText(tree);
}
function openingElements(tree: ts.SourceFile, root: ts.Node = tree): ts.JsxOpeningLikeElement[] {
  return nodes(root).filter((node): node is ts.JsxOpeningLikeElement => ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node));
}
function unwrapHarmlessExpression(expression: ts.Expression): ts.Expression {
  let current = expression;
  while (ts.isParenthesizedExpression(current) || ts.isAsExpression(current)
    || ts.isTypeAssertionExpression(current) || ts.isNonNullExpression(current)
    || ts.isSatisfiesExpression(current)) {
    current = current.expression;
  }
  return current;
}
function directJsxElements(parent: ts.JsxElement): ts.JsxElement[] {
  return parent.children.filter((child): child is ts.JsxElement => ts.isJsxElement(child));
}
function soleArrowChild(parent: ts.JsxElement): ts.ArrowFunction | undefined {
  const arrows = parent.children.flatMap((child) =>
    ts.isJsxExpression(child) && child.expression != null
      && ts.isArrowFunction(unwrapHarmlessExpression(child.expression))
      ? [unwrapHarmlessExpression(child.expression) as ts.ArrowFunction]
      : []);
  return arrows.length === 1 ? arrows[0] : undefined;
}
function soleDirectReturn(block: ts.Block): ts.Expression | undefined {
  const returns = block.statements.filter((statement): statement is ts.ReturnStatement => ts.isReturnStatement(statement));
  return returns.length === 1 ? returns[0]!.expression : undefined;
}
function arrowReturnedExpression(arrow: ts.ArrowFunction): ts.Expression | undefined {
  return ts.isBlock(arrow.body) ? soleDirectReturn(arrow.body) : arrow.body;
}

/** AST audit pinned to the live JSX targets and production controller/orchestrator methods. */
export function auditFilePanelChromeWiring(panelSource: string, orchestratorSource: string, controllerSource: string): string[] {
  const issues: string[] = [];
  const panel = parse("FilePanel.tsx", panelSource, ts.ScriptKind.TSX);
  const orchestrator = parse("filePanelSortOrchestrator.ts", orchestratorSource, ts.ScriptKind.TS);
  const controller = parse("paneChromeController.ts", controllerSource, ts.ScriptKind.TS);
  const livePanel = topLevelFunction(panel, "FilePanel");
  if (livePanel == null) return ["FilePanel must remain a live top-level function"];
  const directStatements: readonly ts.Statement[] = livePanel.body?.statements ?? [];
  const liveReturns = directStatements.filter((statement): statement is ts.ReturnStatement => ts.isReturnStatement(statement));
  if (liveReturns.length !== 1 || liveReturns[0]!.expression == null) return ["FilePanel must have one direct live JSX return"];
  const liveOpenings = openingElements(panel, liveReturns[0]!.expression);

  const liveRootExpression = unwrapHarmlessExpression(liveReturns[0]!.expression);
  const liveRoot = ts.isJsxElement(liveRootExpression)
    && liveRootExpression.openingElement.tagName.getText(panel) === "div"
    && attr(panel, liveRootExpression.openingElement, "class") === '"panel"'
    ? liveRootExpression
    : undefined;
  const pathFilter = liveRoot == null ? undefined : directJsxElements(liveRoot).find((element) =>
    element.openingElement.tagName.getText(panel) === "div"
    && attr(panel, element.openingElement, "class") === '"panel__path-filter"');
  const chromeShows = pathFilter == null ? [] : directJsxElements(pathFilter).filter((element) =>
    element.openingElement.tagName.getText(panel) === "Show"
      && compact(attr(panel, element.openingElement, "when") ?? "") === "{chrome()}");
  const chromeCallback = chromeShows.length === 1 ? soleArrowChild(chromeShows[0]!) : undefined;
  const chromeReturn = chromeCallback == null ? undefined : arrowReturnedExpression(chromeCallback);
  const chromeExpression = chromeReturn == null ? undefined : unwrapHarmlessExpression(chromeReturn);
  const panelChrome = chromeExpression != null && ts.isJsxElement(chromeExpression)
    && chromeExpression.openingElement.tagName.getText(panel) === "div"
    && attr(panel, chromeExpression.openingElement, "class") === '"panel__chrome"'
    ? chromeExpression
    : undefined;
  const breadcrumbNavs = panelChrome == null ? [] : directJsxElements(panelChrome).filter((element) =>
    element.openingElement.tagName.getText(panel) === "nav"
      && attr(panel, element.openingElement, "class") === '"panel__breadcrumbs"');
  const breadcrumbNav = breadcrumbNavs.length === 1 ? breadcrumbNavs[0] : undefined;
  const breadcrumbFors = breadcrumbNav == null ? [] : directJsxElements(breadcrumbNav).filter((element) =>
    element.openingElement.tagName.getText(panel) === "For"
      && compact(attr(panel, element.openingElement, "each") ?? "") === "{snapshot().breadcrumbs}");
  const breadcrumbFor = breadcrumbFors.length === 1 ? breadcrumbFors[0] : undefined;
  const breadcrumbCallback = breadcrumbFor == null ? undefined : soleArrowChild(breadcrumbFor);
  const breadcrumbReturn = breadcrumbCallback == null ? undefined : arrowReturnedExpression(breadcrumbCallback);
  const breadcrumbBody = breadcrumbReturn == null ? undefined : unwrapHarmlessExpression(breadcrumbReturn);
  const breadcrumb = breadcrumbBody == null ? undefined : openingElements(panel, breadcrumbBody).find((element) =>
    element.tagName.getText(panel) === "button"
      && attr(panel, element, "data-testid")?.includes("paneBreadcrumbTestId"));
  const exactSeparator = "{index()>0}";
  const locationAwareSeparators = breadcrumbBody == null ? [] : openingElements(panel, breadcrumbBody).filter((element) =>
    element.tagName.getText(panel) === "Show"
      && compact(attr(panel, element, "when") ?? "") === exactSeparator);
  if (locationAwareSeparators.length !== 1) {
    issues.push("breadcrumb separator must handle both filesystem and named Location roots");
  }
  if (breadcrumb == null || compact(attr(panel, breadcrumb, "data-target") ?? "") !== "{crumb.target}"
    || compact(attr(panel, breadcrumb, "onClick") ?? "") !== "{()=>voidnavigateBreadcrumb(crumb.target)}") {
    issues.push("live breadcrumb For button must echo the typed crumb target to navigate");
  }
  const exactCurrent = '{index()===snapshot().breadcrumbs.length-1?"location":undefined}';
  if (breadcrumb == null || compact(attr(panel, breadcrumb, "aria-current") ?? "") !== exactCurrent) {
    issues.push("live final breadcrumb button must own aria-current location");
  }

  const providerSvg = liveOpenings.find((element) => attr(panel, element, "class") === '"panel__provider-icon"');
  const providerRoot = providerSvg?.parent;
  const providerText = providerRoot?.getText(panel) ?? "";
  if (!providerText.includes("providerGlyph(snapshot().provider_kind).paths") || !providerText.includes("<path d={path}")) {
    issues.push("provider SVG must render the live kind-specific glyph geometry");
  }

  const driveMenuButton = liveOpenings.find((element) => attr(panel, element, "data-testid")?.includes("paneDriveMenuTestId"));
  if (driveMenuButton == null || compact(attr(panel, driveMenuButton, "onClick") ?? "") !== "{()=>props.onDriveMenu()}") {
    issues.push("drive-menu button must delegate to the shell-routed onDriveMenu prop");
  }
  if (!compact(directFunction(livePanel, "navigateBreadcrumb")?.body?.getText(panel) ?? "").includes("sortOrchestrator.navigate(target,request)")) issues.push("breadcrumb handler must use production orchestrator");

  const localWindow = compact(directFunction(livePanel, "fetchWindow")?.body?.getText(panel) ?? "");
  const localRoutes = [...localWindow.matchAll(/sortOrchestrator\.(\w+)\(/g)].map((match) => match[1]);
  if (localRoutes.length !== 1 || localRoutes[0] !== "fetchWindow"
    || !localWindow.includes("awaitsortOrchestrator.fetchWindow(request)")) {
    issues.push("live local fetchWindow must call only sortOrchestrator.fetchWindow");
  }
  const scrollers = liveOpenings.filter((element) => attr(panel, element, "data-testid")?.includes("paneRowsTestId"));
  const scroller = scrollers.length === 1 ? scrollers[0] : undefined;
  if (compact(attr(panel, scroller!, "onScroll") ?? "") !== "{()=>voidfetchWindow()}") {
    issues.push("live row scroll must delegate to local fetchWindow");
  }
  const effects = directEffects(panel, livePanel);
  // The tab-load effect must key on the MEMOIZED tab identity: a bare
  // `() => props.tab` re-fires on every workspace refetch (props re-read
  // through the new snapshot object), turning each refetch into a full
  // initial projection per pane that also resets the quick-filter draft.
  const panelText = compact(livePanel.getText(panel));
  if (!panelText.includes("consttabIdentity=createMemo(()=>props.tab);")) {
    issues.push("tab identity must be memoized so refetches cannot re-fire the tab-load effect");
  }
  const tabEffects = effects.filter((effect) => effect.includes("on(tabIdentity,"));
  const tabEffect = tabEffects.length === 1 ? tabEffects[0] : undefined;
  if (tabEffect == null || !tabEffect.includes("sortOrchestrator.initial(firstScreenFor(currentViewport(),props.total))")
    || /sortOrchestrator\.(fetch|fetchWindow)\(/.test(tabEffect)) issues.push("tab effect must use initial only");
  // Navigation/chord-sort/find-feed change chrome without a tab change —
  // the pane must re-read chrome exactly then. Memoized and deferred.
  if (!panelText.includes("constchromeIdentity=createMemo(()=>props.chromeIdentity);")) {
    issues.push("chrome identity must be memoized from props.chromeIdentity");
  }
  const chromeEffects = effects.filter((effect) => effect.includes("on(chromeIdentity,"));
  const chromeEffect = chromeEffects.length === 1 ? chromeEffects[0] : undefined;
  if (chromeEffect == null
    || !chromeEffect.includes("sortOrchestrator.fetch(firstScreenFor(currentViewport(),listingTotal()))")
    || !chromeEffect.includes("{defer:true}")) {
    issues.push("chrome identity effect must run a deferred chrome-changing fetch");
  }
  const forcedRefreshCalls = directStatements.filter((statement) =>
    ts.isExpressionStatement(statement)
      && ts.isCallExpression(statement.expression)
      && statement.expression.expression.getText(panel) === "createFilePanelForcedRefreshEffect",
  ).map((statement) => compact(statement.getText(panel)));
  if (forcedRefreshCalls.length !== 1 || forcedRefreshCalls[0]
    !== "createFilePanelForcedRefreshEffect(()=>props.revision,()=>props.total,()=>voidfetchWindow(true));") {
    issues.push("live forced refresh must memoize revision and total and use local fetchWindow only");
  }
  const cursorEffects = effects.filter((effect) => effect.includes("decideCursorReveal("));
  const cursorEffect = cursorEffects.length === 1 ? cursorEffects[0] : undefined;
  if (cursorEffect == null || !cursorEffect.includes("voidfetchWindow()") || cursorEffect.includes("sortOrchestrator.")) {
    issues.push("cursor reveal must delegate to local fetchWindow only");
  }

  const navigation = compact(callableBody(controller, "navigatePaneBreadcrumb"));
  if (!navigation.includes("{Navigate:{path:target}}") || navigation.includes("split(")) issues.push("navigation must preserve the typed target without parsing");

  const hotBody = returnedMethodBody(orchestrator, "createFilePanelSortOrchestrator", "fetchWindow");
  const hotPath = compact(hotBody);
  const hotTree = parse("hot.ts", `async function hot() ${hotBody}`, ts.ScriptKind.TS);
  const sourceGuards = nodes(hotTree).filter((node): node is ts.IfStatement => ts.isIfStatement(node)
    && compact(node.expression.getText(hotTree)) === "!matchingPanelSource(chrome,result.window)");
  const projectionCalls = nodes(hotTree).filter((node): node is ts.CallExpression => ts.isCallExpression(node)
    && node.expression.getText(hotTree) === "fetchPanelProjection");
  const guardedProjection = projectionCalls.length === 1 && sourceGuards.length === 1
    && nodes(sourceGuards[0]!.thenStatement).includes(projectionCalls[0]!);
  if (!hotPath.includes("fetchPanelWindow(options.queryCore,tab,request)")
    || !guardedProjection || hotPath.includes("options.queryCore(")) {
    issues.push("production scroll method must use one window except for a guarded listing-source transition");
  }
  return issues;
}
