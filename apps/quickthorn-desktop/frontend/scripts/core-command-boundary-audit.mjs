import { readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { dirname, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";

function walk(dir) {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return walk(path);
    return /\.(ts|tsx)$/.test(name) && !/\.test\.(ts|tsx)$/.test(name) ? [path] : [];
  });
}
function moduleKind(path) { return path.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS; }
function location(source, node) {
  const pos = source.getLineAndCharacterOfPosition(node.getStart(source));
  return { line: pos.line + 1, column: pos.character + 1 };
}
function normalizedSource(specifier) { return specifier.replace(/\\/g, "/").replace(/\.(ts|tsx)$/, ""); }
function isModule(specifier, basename) { return normalizedSource(specifier).endsWith(`/${basename}`) || normalizedSource(specifier) === basename; }
function isCommandBoundaryModule(specifier) {
  return specifier === "@tauri-apps/api/core"
    || isModule(specifier, "coreCommandGateway")
    || isModule(specifier, "coreCommandBridge");
}
function parentImport(node) {
  let current = node;
  while (current && !ts.isImportDeclaration(current)) current = current.parent;
  return current;
}
function isDeclarationName(node) { return parentImport(node) !== undefined; }

/** The production sources under `root`, as `{ file, text }` with `/`-separated relative paths. */
export function readSources(root) {
  return walk(root).sort().map((absolute) => ({
    file: relative(root, absolute).split(sep).join("/"),
    text: readFileSync(absolute, "utf8"),
  }));
}

function emptyInventory() {
  return { invokes: [], gatewayImports: [], gatewayCalls: [], gatewayReferences: [], bridgeImports: [], gatewayInstances: [] };
}

export function audit(root) {
  return auditSources(readSources(root));
}

/** Audit `{ file, text }` sources, as {@link readSources} returns them or a variation of them. */
export function auditSources(sources) {
  const inventory = emptyInventory();
  const errors = [];
  const ordered = [...sources].sort((a, b) => (a.file < b.file ? -1 : a.file > b.file ? 1 : 0));
  for (const { file, text } of ordered) {
    const one = auditFile(file, text);
    for (const key of Object.keys(inventory)) inventory[key].push(...one.inventory[key]);
    errors.push(...one.errors);
  }
  for (const key of Object.keys(inventory)) inventory[key].sort((a, b) => JSON.stringify(a).localeCompare(JSON.stringify(b)));
  if (inventory.gatewayInstances.length !== 1 || inventory.gatewayInstances[0]?.file !== "coreCommandGateway.ts") {
    errors.push(`expected exactly one production new CoreCommandGateway in coreCommandGateway.ts; found ${inventory.gatewayInstances.length}`);
  }
  return { inventory, errors };
}

// One file's findings depend only on its path and text, so they are kept: an
// in-process caller auditing many one-file variations of the same tree
// analyses each unchanged file once. Callers must not mutate the results.
// ponytail: unbounded, fine for one CLI run or one test file's variations.
const audited = new Map();
function auditFile(file, text) {
  const key = `${file}\0${text}`;
  let result = audited.get(key);
  if (result === undefined) {
    result = analyseFile(file, text);
    audited.set(key, result);
  }
  return result;
}

function analyseFile(file, text) {
  const inventory = emptyInventory();
  const errors = [];
  const source = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, moduleKind(file));
  const invokeBindings = new Map();
  const invokeNamespaces = new Set();
  const gatewayBindings = new Map();
  const gatewayConstructorBindings = new Set(["CoreCommandGateway"]);

  for (const statement of source.statements) {
    if (ts.isExportDeclaration(statement) && statement.moduleSpecifier && ts.isStringLiteral(statement.moduleSpecifier)) {
      const exported = statement.moduleSpecifier.text;
      if (exported === "@tauri-apps/api/core" || isModule(exported, "coreCommandGateway") || isModule(exported, "coreCommandBridge")) {
        errors.push(`${file}: re-exporting a command transport boundary is forbidden`);
      }
    }
    if (!ts.isImportDeclaration(statement) || !ts.isStringLiteral(statement.moduleSpecifier)) continue;
    const specifier = statement.moduleSpecifier.text;
    const clause = statement.importClause;
    if (specifier === "@tauri-apps/api/core" && clause?.namedBindings) {
      if (ts.isNamespaceImport(clause.namedBindings)) invokeNamespaces.add(clause.namedBindings.name.text);
      else for (const element of clause.namedBindings.elements) {
        if ((element.propertyName?.text ?? element.name.text) === "invoke") invokeBindings.set(element.name.text, element.name.text);
      }
    }
    if (isModule(specifier, "coreCommandGateway") && clause?.namedBindings) {
      if (ts.isNamespaceImport(clause.namedBindings)) errors.push(`${file}: namespace gateway imports are forbidden`);
      else for (const element of clause.namedBindings.elements) {
        const imported = element.propertyName?.text ?? element.name.text;
        if (imported === "dispatch" || imported === "execute" || imported === "executeFavoriteActivation" || imported === "executeComparisonControl" || imported === "applyReviewedSync" || imported === "coreCommands") {
          gatewayBindings.set(element.name.text, imported);
          inventory.gatewayImports.push({ file, imported, local: element.name.text, ...location(source, element.name) });
        }
        if (imported === "CoreCommandGateway") gatewayConstructorBindings.add(element.name.text);
      }
    }
    if (isModule(specifier, "coreCommandBridge")) {
      inventory.bridgeImports.push({ file, source: specifier, ...location(source, statement) });
      if (file !== "coreCommandGateway.ts") errors.push(`${file}: raw bridge import is forbidden outside coreCommandGateway.ts`);
    }
  }

  function visit(node) {
    if (ts.isCallExpression(node)) {
      const boundarySpecifier = node.arguments.length === 1 && ts.isStringLiteral(node.arguments[0])
        ? node.arguments[0].text
        : undefined;
      const isDynamicImport = node.expression.kind === ts.SyntaxKind.ImportKeyword;
      const isRequire = ts.isIdentifier(node.expression) && node.expression.text === "require";
      if ((isDynamicImport || isRequire) && boundarySpecifier !== undefined && isCommandBoundaryModule(boundarySpecifier)) {
        errors.push(`${file}:${location(source, node).line}: dynamic import or require of a command transport boundary is forbidden`);
      }
      let invokeLocal;
      if (ts.isIdentifier(node.expression) && invokeBindings.has(node.expression.text)) invokeLocal = node.expression.text;
      if (ts.isPropertyAccessExpression(node.expression) && ts.isIdentifier(node.expression.expression)
        && invokeNamespaces.has(node.expression.expression.text) && node.expression.name.text === "invoke") {
        invokeLocal = `${node.expression.expression.text}.invoke`;
      }
      if (invokeLocal !== undefined) {
        const first = node.arguments[0];
        if (!first || !ts.isStringLiteral(first)) {
          errors.push(`${file}:${location(source, node).line}: invoke command must be a string literal`);
        } else {
          inventory.invokes.push({ file, local: invokeLocal, command: first.text, ...location(source, node) });
          if (first.text === "dispatch_command" && file !== "coreCommandBridge.ts") {
            errors.push(`${file}:${location(source, node).line}: dispatch_command is allowed only in coreCommandBridge.ts`);
          }
        }
      }
      if (ts.isIdentifier(node.expression) && gatewayBindings.has(node.expression.text)) {
        inventory.gatewayCalls.push({ file, imported: gatewayBindings.get(node.expression.text), local: node.expression.text, ...location(source, node) });
      }
      const directGatewayTransfer = ts.isPropertyAccessExpression(node.expression)
        && node.expression.name.text === "transfer"
        && ts.isIdentifier(node.expression.expression)
        && gatewayBindings.get(node.expression.expression.text) === "coreCommands";
      if (
        ts.isPropertyAccessExpression(node.expression)
        && (node.expression.name.text === "addressed" || directGatewayTransfer)
      ) {
        inventory.gatewayCalls.push({ file, imported: node.expression.name.text, local: node.expression.getText(source), ...location(source, node) });
      }
    }
    if (ts.isNewExpression(node) && ts.isIdentifier(node.expression) && gatewayConstructorBindings.has(node.expression.text)) {
      inventory.gatewayInstances.push({ file, ...location(source, node) });
    }
    if (ts.isStringLiteral(node) && node.text === "dispatch_command" && file !== "coreCommandBridge.ts") {
      errors.push(`${file}:${location(source, node).line}: dispatch_command is allowed only in coreCommandBridge.ts`);
    }
    if (ts.isIdentifier(node) && invokeBindings.has(node.text) && !isDeclarationName(node)) {
      if (!(ts.isCallExpression(node.parent) && node.parent.expression === node)) {
        errors.push(`${file}:${location(source, node).line}: imported invoke alias may only be called directly`);
      }
    }
    if (ts.isIdentifier(node) && gatewayBindings.has(node.text) && !isDeclarationName(node)) {
      if (!(ts.isCallExpression(node.parent) && node.parent.expression === node)) {
        inventory.gatewayReferences.push({ file, imported: gatewayBindings.get(node.text), local: node.text, ...location(source, node) });
      }
    }
    if (ts.isIdentifier(node) && invokeNamespaces.has(node.text) && !isDeclarationName(node)) {
      const property = node.parent;
      const directInvoke = ts.isPropertyAccessExpression(property) && property.expression === node && property.name.text === "invoke"
        && ts.isCallExpression(property.parent) && property.parent.expression === property;
      if (!directInvoke) errors.push(`${file}:${location(source, node).line}: invoke namespace may only call .invoke directly`);
    }
    ts.forEachChild(node, visit);
  }
  visit(source);
  return { inventory, errors };
}

function main() {
  const args = process.argv.slice(2);
  const mode = args.includes("--write") ? "write" : "check";
  const rootArg = args.indexOf("--root");
  const expectedArg = args.indexOf("--expected");
  const frontend = resolve(dirname(fileURLToPath(import.meta.url)), "..");
  const root = resolve(rootArg >= 0 ? args[rootArg + 1] : join(frontend, "src"));
  const expected = resolve(expectedArg >= 0 ? args[expectedArg + 1] : join(frontend, "src/core-command-boundary.inventory.json"));
  const result = audit(root);
  if (result.errors.length) {
    console.error(result.errors.join("\n"));
    process.exitCode = 1;
    return;
  }
  if (mode === "write") { writeFileSync(expected, renderInventory(result.inventory)); return; }
  let committed;
  try { committed = readFileSync(expected, "utf8"); }
  catch (error) { console.error(`missing committed inventory ${expected}: ${error}`); process.exitCode = 1; return; }
  const failures = checkAudit(result, committed, expected);
  if (failures.length) {
    console.error(failures.join("\n"));
    process.exitCode = 1;
  }
}

export function renderInventory(inventory) { return `${JSON.stringify(inventory, null, 2)}\n`; }

/** What `--check` reports for an audit result against the committed inventory text; empty when it passes. */
export function checkAudit(result, committed, expected) {
  if (result.errors.length) return result.errors;
  if (committed !== renderInventory(result.inventory)) {
    return [`production command inventory differs from ${expected}; run node scripts/core-command-boundary-audit.mjs --write and review the exact call-site diff`];
  }
  return [];
}
if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main();
