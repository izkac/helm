import ts from "typescript";

function parse(name: string, source: string, kind: ts.ScriptKind) { return ts.createSourceFile(name, source, ts.ScriptTarget.Latest, true, kind); }
function all(root: ts.Node): ts.Node[] { const out: ts.Node[] = []; const visit = (node: ts.Node) => { out.push(node); ts.forEachChild(node, visit); }; visit(root); return out; }
function compact(text: string): string { return text.replace(/\s+/g, ""); }
function topFunction(tree: ts.SourceFile, name: string) { return tree.statements.find((item): item is ts.FunctionDeclaration => ts.isFunctionDeclaration(item) && item.name?.text === name); }
function attr(tree: ts.SourceFile, element: ts.JsxOpeningLikeElement, name: string) { return element.attributes.properties.find((item): item is ts.JsxAttribute => ts.isJsxAttribute(item) && item.name.getText(tree) === name)?.initializer?.getText(tree); }
function returnedMethod(tree: ts.SourceFile, owner: string, name: string): ts.MethodDeclaration | undefined {
  const fn = topFunction(tree, owner); if (fn == null) return undefined;
  for (const node of all(fn)) if (ts.isReturnStatement(node) && node.expression != null && ts.isObjectLiteralExpression(node.expression)) {
    const method = node.expression.properties.find((item): item is ts.MethodDeclaration => ts.isMethodDeclaration(item) && item.name.getText(tree) === name);
    if (method != null) return method;
  }
  return undefined;
}

/** Fail-closed AST inventory of the live task-3.3 production seams. */
export function auditFilePanelQuickFilterWiring(panelSource: string, orchestratorSource: string, mainSource: string): string[] {
  const issues: string[] = [];
  const panel = parse("FilePanel.tsx", panelSource, ts.ScriptKind.TSX);
  const orchestrator = parse("filePanelSortOrchestrator.ts", orchestratorSource, ts.ScriptKind.TS);
  const main = parse("main.tsx", mainSource, ts.ScriptKind.TSX);
  const live = topFunction(panel, "FilePanel");
  if (live == null) return ["missing live FilePanel"];
  const liveNodes = all(live);
  const inputs = liveNodes.filter((node): node is ts.JsxOpeningLikeElement => (ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node)) && node.tagName.getText(panel) === "input" && attr(panel, node, "type") === '"search"');
  if (inputs.length !== 1) issues.push("exactly one live native search input is required");
  const input = inputs[0];
  if (input != null) {
    if (attr(panel, input, "id") !== "{`pane-${props.side}-quick-filter`}" || attr(panel, input, "aria-label") !== "{`${paneLabel()} quick filter`}") issues.push("search identity and pane label must be exact");
    const onInput = compact(attr(panel, input, "onInput") ?? "");
    if (onInput !== "{(event)=>{projectionState.editDraft(event.currentTarget.value);voidapplyFilter(event.currentTarget.value);}}") issues.push("live input must draft and apply currentTarget.value exactly");
    if (compact(attr(panel, input, "onKeyDown") ?? "") !== "{(event)=>voidhandleFilterKey(event)}") issues.push("live input must own filter commit and Escape routes");
  }
  const statuses = liveNodes.filter((node): node is ts.JsxOpeningLikeElement => (ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node)) && attr(panel, node, "role") === '"status"');
  if (statuses.length !== 1 || attr(panel, statuses[0]!, "aria-live") !== '"polite"' || attr(panel, statuses[0]!, "aria-atomic") !== '"true"') issues.push("one exact always-mounted polite atomic status is required");
  const roleAttrs = liveNodes.filter((node): node is ts.JsxAttribute => ts.isJsxAttribute(node) && node.name.getText(panel) === "role").map((node) => node.initializer?.getText(panel));
  if (roleAttrs.filter((value) => value === '"status"').length !== 1) issues.push("duplicate polite/status region");
  const panelBody = compact(live.body?.getText(panel) ?? "");
  if (!panelBody.includes("status.publish(initialReading()?initialReadStatus():panelStatus(state(),filterMatchStatus(chrome()?.filter??null,window_())));")) issues.push("status total must derive from initial read progress or exact current WindowResult and committed chrome filter");
  if (!panelBody.includes("projectionState.publish(projection.tab,projection.chrome,projection.window,request,chromeFresh);")) issues.push("projection and draft must reconcile through tab-bound state");
  const clear = live.body?.statements.find((item): item is ts.FunctionDeclaration => ts.isFunctionDeclaration(item) && item.name?.text === "clearFilter");
  const clearBody = compact(clear?.body?.getText(panel) ?? "");
  if (clearBody !== '{if(event.key!=="Escape")return;event.preventDefault();event.stopPropagation();projectionState.editDraft("");constoutcome=awaitapplyFilter("");if(outcome==="published")scroller?.focus();}') issues.push("Escape must stop, clear its tab-bound draft, and focus rows only after publish");
  const keys = live.body?.statements.find((item): item is ts.FunctionDeclaration => ts.isFunctionDeclaration(item) && item.name?.text === "handleFilterKey");
  const keyBody = compact(keys?.body?.getText(panel) ?? "");
  for (const required of ['if(event.isComposing)return;', 'awaitclearFilter(event);', 'event.preventDefault();', 'event.stopPropagation();', 'ensureFilterCommitted(', 'props.tab===tab', 'window_()?.source_id===source']) {
    if (!keyBody.includes(required)) issues.push(`filter result key routing missing ${required}`);
  }
  if (!panelBody.includes('role="alert"') || !panelBody.includes('tabindex="0"')) issues.push("separate alert and focusable row scroller are required");
  if (!panelBody.includes("onCleanup(registerQuickFilter(props.side,()=>({focus:focusFilter})));")) issues.push("per-pane input registration cleanup is required");

  const method = returnedMethod(orchestrator, "createFilePanelSortOrchestrator", "filter");
  const methodBody = compact(method?.body?.getText(orchestrator) ?? "");
  for (const required of ["constseq=++sequence;", "consttab=options.tab();", "constfilterRequest={offset:0,len:request.len};", "returnawaitoptions.commandGateway.addressed({", "pane:options.pane(),", "tab,", "mutation:{SetFilter:{pattern}},", "refreshWorkspace:options.refreshWorkspace,", "refetch:()=>fetchPanelProjection(options.queryCore,tab,filterRequest),", "publish:(projection)=>publish(seq,tab,filterRequest,projection)"]) if (!methodBody.includes(required)) issues.push(`filter orchestration missing ${required}`);
  if (methodBody.includes("dispatch(") || methodBody.includes("setTimeout(") || methodBody.includes("fetchPanelWindow(")) issues.push("filter path contains bypass, debounce, or extra query");

  const handler = topFunction(main, "App");
  const mainBody = compact(handler?.body?.getText(main) ?? "");
  if (!mainBody.includes('if(id==="ui.quick_filter_open"){focusQuickFilter(resolveActiveSide());return;}')) issues.push("successful ui.quick_filter_open must focus active-side registration without refresh");
  return [...new Set(issues)];
}
