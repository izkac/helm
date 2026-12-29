import ts from "typescript";

function descendants(node: ts.Node): ts.Node[] {
  const found: ts.Node[] = [];
  const visit = (child: ts.Node) => { found.push(child); ts.forEachChild(child, visit); };
  ts.forEachChild(node, visit);
  return found;
}

function unwrap(expression: ts.Expression): ts.Expression {
  if (ts.isParenthesizedExpression(expression) || ts.isAwaitExpression(expression)) return unwrap(expression.expression);
  if (ts.isVoidExpression(expression)) return unwrap(expression.expression);
  return expression;
}

function directCall(expression: ts.ConciseBody): ts.CallExpression | undefined {
  if (ts.isBlock(expression)) {
    const statement = expression.statements.length === 1 ? expression.statements[0] : undefined;
    if (statement && ts.isExpressionStatement(statement)) {
      const value = unwrap(statement.expression);
      return ts.isCallExpression(value) ? value : undefined;
    }
    return undefined;
  }
  const value = unwrap(expression);
  return ts.isCallExpression(value) ? value : undefined;
}

function singleConst(statement: ts.Statement | undefined, name: string): ts.VariableDeclaration | undefined {
  if (!statement || !ts.isVariableStatement(statement)
    || (statement.declarationList.flags & ts.NodeFlags.Const) === 0
    || statement.declarationList.declarations.length !== 1) return undefined;
  const declaration = statement.declarationList.declarations[0];
  return declaration && ts.isIdentifier(declaration.name) && declaration.name.text === name
    ? declaration : undefined;
}

function expressionCall(statement: ts.Statement | undefined): ts.CallExpression | undefined {
  if (!statement || !ts.isExpressionStatement(statement)) return undefined;
  const expression = unwrap(statement.expression);
  return ts.isCallExpression(expression) ? expression : undefined;
}

function identifierArgument(call: ts.CallExpression, index: number, name: string): boolean {
  const argument = call.arguments[index];
  return argument != null && ts.isIdentifier(argument) && argument.text === name;
}

function property(expression: ts.Expression, owner: string, name: string): boolean {
  const value = unwrap(expression);
  return ts.isPropertyAccessExpression(value) && ts.isIdentifier(value.expression)
    && value.expression.text === owner && value.name.text === name;
}

/** TypeScript-AST audit tying the real FilePanel button to the real production action. */
export function auditFilePanelSortWiring(panelSource: string, unitSource: string): string[] {
  const issues: string[] = [];
  const panel = ts.createSourceFile("FilePanel.tsx", panelSource, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  const unit = ts.createSourceFile("filePanelSortOrchestrator.ts", unitSource, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS);

  const factoryImport = panel.statements.find((statement): statement is ts.ImportDeclaration =>
    ts.isImportDeclaration(statement) && ts.isStringLiteral(statement.moduleSpecifier)
      && statement.moduleSpecifier.text === "./filePanelSortOrchestrator");
  const importsFactory = factoryImport?.importClause?.namedBindings && ts.isNamedImports(factoryImport.importClause.namedBindings)
    && factoryImport.importClause.namedBindings.elements.some((item) => item.name.text === "createFilePanelSortOrchestrator");
  if (!importsFactory) issues.push("FilePanel must import the production sort orchestrator");

  const onClicks = descendants(panel).filter((node): node is ts.JsxAttribute => {
    if (!ts.isJsxAttribute(node) || node.name.getText(panel) !== "onClick"
      || !node.parent.parent || !ts.isJsxOpeningElement(node.parent.parent)
      || node.parent.parent.tagName.getText(panel) !== "button") return false;
    return node.parent.parent.attributes.properties.some((attribute) =>
      ts.isJsxAttribute(attribute) && attribute.name.getText(panel) === "data-testid"
      && attribute.initializer && ts.isJsxExpression(attribute.initializer)
      && attribute.initializer.expression && ts.isCallExpression(attribute.initializer.expression)
      && ts.isIdentifier(attribute.initializer.expression.expression)
      && attribute.initializer.expression.expression.text === "paneSortTestId");
  });
  if (onClicks.length !== 1) {
    issues.push("expected exactly one native button onClick wiring");
  } else {
    const initializer = onClicks[0]!.initializer;
    const arrow = initializer && ts.isJsxExpression(initializer) && initializer.expression && ts.isArrowFunction(initializer.expression)
      ? initializer.expression : undefined;
    const clickCall = arrow ? directCall(arrow.body) : undefined;
    if (!clickCall || !ts.isIdentifier(clickCall.expression) || clickCall.expression.text !== "sortByHeader") {
      issues.push("native button must directly delegate to sortByHeader");
    } else {
      if (clickCall.arguments.length !== 1 || !property(clickCall.arguments[0]!, "header", "key")) {
        issues.push("native button must pass header.key");
      }
      const handlerName = clickCall.expression.text;
      const handler = descendants(panel).find((node): node is ts.FunctionDeclaration =>
        ts.isFunctionDeclaration(node) && node.name?.text === handlerName);
      if (!handler?.body) {
        issues.push("clicked handler declaration is missing");
      } else {
        const parameter = handler.parameters[0]?.name;
        const keyName = parameter && ts.isIdentifier(parameter) ? parameter.text : undefined;
        const statements = handler.body.statements;
        const request = singleConst(statements[0], "request");
        const activation = expressionCall(statements[1]);
        if (statements.length !== 2 || !request?.initializer || !activation
          || !property(activation.expression, "sortOrchestrator", "activate")
          || activation.arguments.length !== 2 || !keyName
          || !identifierArgument(activation, 0, keyName)
          || !identifierArgument(activation, 1, "request")) {
          issues.push("clicked handler must directly delegate its key and request to sortOrchestrator.activate");
        }
      }
    }
  }

  const instance = descendants(panel).find((node): node is ts.VariableDeclaration =>
    ts.isVariableDeclaration(node) && ts.isIdentifier(node.name) && node.name.text === "sortOrchestrator");
  if (!instance?.initializer || !ts.isCallExpression(instance.initializer)
    || !ts.isIdentifier(instance.initializer.expression)
    || instance.initializer.expression.text !== "createFilePanelSortOrchestrator") {
    issues.push("sortOrchestrator must instantiate the imported production factory");
  }

  const factory = unit.statements.find((node): node is ts.FunctionDeclaration =>
    ts.isFunctionDeclaration(node) && node.name?.text === "createFilePanelSortOrchestrator");
  const factoryReturns = factory?.body?.statements.filter(ts.isReturnStatement) ?? [];
  const returned = factoryReturns.length === 1 ? factoryReturns[0]?.expression : undefined;
  const returnedObject = returned && ts.isObjectLiteralExpression(returned) ? returned : undefined;
  const activate = returnedObject?.properties.find((node): node is ts.MethodDeclaration =>
    ts.isMethodDeclaration(node) && node.name.getText(unit) === "activate");
  if (!activate?.body) {
    issues.push("production orchestrator must return the activate method directly");
  } else {
    const parameter = activate.parameters[0]?.name;
    const keyName = parameter && ts.isIdentifier(parameter) ? parameter.text : undefined;
    const statements = activate.body.statements;
    const seq = singleConst(statements[0], "seq");
    const tab = singleConst(statements[1], "tab");
    const guarded = statements[2];
    const tryStatement = guarded && ts.isTryStatement(guarded) ? guarded : undefined;
    const tryBody = tryStatement?.tryBlock.statements;
    const delegationStatement = tryBody?.length === 1 ? tryBody[0] : undefined;
    const awaited = delegationStatement && ts.isExpressionStatement(delegationStatement)
      && ts.isAwaitExpression(delegationStatement.expression) ? delegationStatement.expression : undefined;
    const gatewayCall = awaited && ts.isCallExpression(awaited.expression) ? awaited.expression : undefined;

    const seqInitializer = seq?.initializer;
    const validSeq = seqInitializer && ts.isPrefixUnaryExpression(seqInitializer)
      && seqInitializer.operator === ts.SyntaxKind.PlusPlusToken
      && ts.isIdentifier(seqInitializer.operand) && seqInitializer.operand.text === "sequence";
    const tabInitializer = tab?.initializer;
    const validTab = tabInitializer && ts.isCallExpression(tabInitializer)
      && property(tabInitializer.expression, "options", "tab") && tabInitializer.arguments.length === 0;

    const catchClause = tryStatement?.catchClause;
    const errorName = catchClause?.variableDeclaration?.name;
    const catchStatements = catchClause?.block.statements;
    const failureCall = catchStatements?.length === 1 ? expressionCall(catchStatements[0]) : undefined;
    const validCatch = errorName && ts.isIdentifier(errorName) && errorName.text === "error"
      && failureCall && ts.isIdentifier(failureCall.expression) && failureCall.expression.text === "fail"
      && failureCall.arguments.length === 3
      && identifierArgument(failureCall, 0, "seq")
      && identifierArgument(failureCall, 1, "tab")
      && identifierArgument(failureCall, 2, "error")
      && tryStatement?.finallyBlock?.getText(unit).replace(/\s/g, "") === "{settle(seq);}";

    if (statements.length !== 3 || !validSeq || !validTab || !validCatch
      || !gatewayCall || !ts.isIdentifier(gatewayCall.expression)
      || gatewayCall.expression.text !== "sortPaneByHeader"
      || gatewayCall.arguments.length !== 3 || !keyName
      || !identifierArgument(gatewayCall, 2, keyName)) {
      issues.push("production activate must directly await sortPaneByHeader with its key in the guarded live path");
    }
  }

  return issues;
}
