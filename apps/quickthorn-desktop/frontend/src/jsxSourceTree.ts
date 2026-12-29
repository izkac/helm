/**
 * Test support: a static "render" of a Solid component's JSX, read from
 * source with the TypeScript parser, for the source/geometry tests that stand
 * in for a DOM harness (`vite.config.ts` pins `environment: "node"`).
 *
 * `renderSourceTree(file, "Component")` returns the component's JSX roots as
 * a tree of {@link JsxNode}s. Local components — declared in the same file or
 * imported from a relative module — are expanded in place, so a test can ask
 * "which tab panel holds this field?" without caring whether the markup was
 * later split into smaller components. Library components (`Show`, `For`,
 * `Switch`, …) are kept as transparent containers. Every branch of every
 * conditional is included: this is the set of elements the component can
 * render, not one particular render.
 *
 * Not imported by any production module.
 */
import { existsSync, readFileSync } from "node:fs";
import ts from "typescript";

export interface JsxAttr {
  /** The value when it is a plain string (or a bare boolean attribute). */
  literal: string | null;
  /** The attribute's initializer source text. */
  expression: string;
}

export interface JsxNode {
  tag: string;
  attrs: Map<string, JsxAttr>;
  /** This element's own JSX text children, whitespace-collapsed. */
  text: string;
  children: JsxNode[];
  parent: JsxNode | null;
  /** Source file the element is written in. */
  file: string;
  /**
   * True for a component usage (`<Strip …/>`) whose body was inlined as its
   * children: `props.x` inside those children refers to this element's `x`.
   */
  expanded: boolean;
}

const sources = new Map<string, ts.SourceFile | null>();

function load(path: string): ts.SourceFile | null {
  if (!sources.has(path)) {
    sources.set(
      path,
      existsSync(path)
        ? ts.createSourceFile(
            path,
            readFileSync(path, "utf8"),
            ts.ScriptTarget.Latest,
            true,
            path.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
          )
        : null,
    );
  }
  return sources.get(path) ?? null;
}

function resolveModule(from: string, specifier: string): string | null {
  if (!specifier.startsWith(".")) return null;
  const base = new URL(specifier, `file:///${from.replace(/\\/g, "/")}`);
  for (const suffix of ["", ".tsx", ".ts", "/index.tsx", "/index.ts"]) {
    const candidate = decodeURIComponent(new URL(base.href + suffix).pathname).replace(
      /^\/([A-Za-z]:)/,
      "$1",
    );
    if (/\.tsx?$/.test(candidate) && existsSync(candidate)) return candidate;
  }
  return null;
}

type ComponentBody = { file: string; body: ts.Node };

/** A function-shaped declaration named `name` at the top level of `file`. */
function localComponent(tree: ts.SourceFile, name: string): ts.Node | null {
  for (const statement of tree.statements) {
    if (ts.isFunctionDeclaration(statement) && statement.name?.text === name) {
      return statement.body ?? null;
    }
    if (ts.isVariableStatement(statement)) {
      for (const decl of statement.declarationList.declarations) {
        if (
          ts.isIdentifier(decl.name) &&
          decl.name.text === name &&
          decl.initializer != null &&
          (ts.isArrowFunction(decl.initializer) || ts.isFunctionExpression(decl.initializer))
        ) {
          return decl.initializer.body;
        }
      }
    }
  }
  return null;
}

function resolveComponent(file: string, name: string): ComponentBody | null {
  const tree = load(file);
  if (tree == null) return null;
  const local = localComponent(tree, name);
  if (local != null) return { file, body: local };
  for (const statement of tree.statements) {
    if (!ts.isImportDeclaration(statement) || statement.importClause == null) continue;
    const specifier = (statement.moduleSpecifier as ts.StringLiteral).text;
    const clause = statement.importClause;
    let imported: string | null = null;
    if (clause.name?.text === name) imported = "default";
    const bindings = clause.namedBindings;
    if (bindings != null && ts.isNamedImports(bindings)) {
      for (const element of bindings.elements) {
        if (element.name.text === name) imported = (element.propertyName ?? element.name).text;
      }
    }
    if (imported == null) continue;
    const target = resolveModule(file, specifier);
    if (target == null) return null;
    const targetTree = load(target);
    if (targetTree == null) return null;
    if (imported === "default") {
      for (const s of targetTree.statements) {
        if (
          ts.isFunctionDeclaration(s) &&
          s.modifiers?.some((m) => m.kind === ts.SyntaxKind.DefaultKeyword)
        ) {
          return s.body == null ? null : { file: target, body: s.body };
        }
      }
      return null;
    }
    const body = localComponent(targetTree, imported);
    return body == null ? null : { file: target, body };
  }
  return null;
}

function isJsx(node: ts.Node): node is ts.JsxElement | ts.JsxSelfClosingElement | ts.JsxFragment {
  return ts.isJsxElement(node) || ts.isJsxSelfClosingElement(node) || ts.isJsxFragment(node);
}

function attrsOf(opening: ts.JsxOpeningLikeElement, tree: ts.SourceFile): Map<string, JsxAttr> {
  const attrs = new Map<string, JsxAttr>();
  for (const property of opening.attributes.properties) {
    if (!ts.isJsxAttribute(property)) continue;
    const name = property.name.getText(tree);
    const init = property.initializer;
    if (init == null) {
      attrs.set(name, { literal: "true", expression: "true" });
    } else if (ts.isStringLiteral(init)) {
      attrs.set(name, { literal: init.text, expression: init.getText(tree) });
    } else {
      const inner = ts.isJsxExpression(init) ? init.expression : undefined;
      const literal =
        inner != null && (ts.isStringLiteral(inner) || ts.isNoSubstitutionTemplateLiteral(inner))
          ? inner.text
          : null;
      attrs.set(name, { literal, expression: (inner ?? init).getText(tree) });
    }
  }
  return attrs;
}

function build(
  node: ts.Node,
  file: string,
  parent: JsxNode | null,
  expanding: Set<string>,
): JsxNode[] {
  const tree = load(file);
  if (tree == null) return [];
  if (ts.isJsxFragment(node)) {
    return node.children.flatMap((child) => build(child, file, parent, expanding));
  }
  if (ts.isJsxElement(node) || ts.isJsxSelfClosingElement(node)) {
    const opening = ts.isJsxElement(node) ? node.openingElement : node;
    const tag = opening.tagName.getText(tree);
    const element: JsxNode = {
      tag,
      attrs: attrsOf(opening, tree),
      text: "",
      children: [],
      parent,
      file,
      expanded: false,
    };
    if (ts.isJsxElement(node)) {
      element.text = node.children
        .filter(ts.isJsxText)
        .map((text) => text.text)
        .join(" ")
        .replace(/\s+/g, " ")
        .trim();
      element.children = node.children.flatMap((child) => build(child, file, element, expanding));
    }
    // Attribute expressions can carry JSX too (`fallback={<X/>}`).
    for (const property of opening.attributes.properties) {
      if (ts.isJsxAttribute(property) && property.initializer != null) {
        element.children.push(...collect(property.initializer, file, element, expanding));
      }
    }
    if (/^[A-Z]/.test(tag) && !tag.includes(".")) {
      const component = resolveComponent(file, tag);
      const key = component == null ? "" : `${component.file}#${tag}`;
      if (component != null && !expanding.has(key)) {
        const next = new Set(expanding).add(key);
        element.expanded = true;
        element.children.push(...collect(component.body, component.file, element, next));
      }
    }
    return [element];
  }
  if (ts.isJsxText(node)) return [];
  return collect(node, file, parent, expanding);
}

/** Every outermost JSX element under `node`, built. */
function collect(node: ts.Node, file: string, parent: JsxNode | null, expanding: Set<string>): JsxNode[] {
  if (isJsx(node)) return build(node, file, parent, expanding);
  const out: JsxNode[] = [];
  ts.forEachChild(node, (child) => {
    out.push(...collect(child, file, parent, expanding));
  });
  return out;
}

/** The JSX a component can render, with local components expanded. */
export function renderSourceTree(file: URL, component: string): JsxNode[] {
  const path = decodeURIComponent(file.pathname).replace(/^\/([A-Za-z]:)/, "$1");
  const body = resolveComponent(path, component);
  if (body == null) throw new Error(`component ${component} not found in ${path}`);
  return collect(body.body, body.file, null, new Set([`${body.file}#${component}`]));
}

export function descendants(roots: readonly JsxNode[]): JsxNode[] {
  const out: JsxNode[] = [];
  const visit = (node: JsxNode) => {
    out.push(node);
    node.children.forEach(visit);
  };
  roots.forEach(visit);
  return out;
}

export function ancestors(node: JsxNode): JsxNode[] {
  const out: JsxNode[] = [];
  for (let current = node.parent; current != null; current = current.parent) out.push(current);
  return out;
}

export function literalAttr(node: JsxNode, name: string): string | null {
  return node.attrs.get(name)?.literal ?? null;
}

export function textContent(node: JsxNode): string {
  return [node.text, ...node.children.map(textContent)]
    .filter((part) => part.length > 0)
    .join(" ")
    .replace(/\s+/g, " ")
    .trim();
}

/** `aria-label` when it is a plain string, else the element's text. */
export function accessibleName(node: JsxNode): string {
  return literalAttr(node, "aria-label") ?? textContent(node);
}

/** Class names an element can carry: every quoted token in `class`/`classList`. */
export function classNames(node: JsxNode): string[] {
  const out = new Set<string>();
  for (const name of ["class", "className", "classList"]) {
    const attr = node.attrs.get(name);
    if (attr == null) continue;
    if (attr.literal != null) {
      attr.literal.split(/\s+/).filter(Boolean).forEach((token) => out.add(token));
      continue;
    }
    for (const match of attr.expression.matchAll(/["'`]([A-Za-z0-9_\- ]+)["'`]/g)) {
      (match[1] ?? "").split(/\s+/).filter(Boolean).forEach((token) => out.add(token));
    }
  }
  return [...out];
}

// ------------------------------------------------------------------ CSS ---

/** Strip comments from a stylesheet so declarations can be split safely. */
export function stripCssComments(css: string): string {
  return css.replace(/\/\*[\s\S]*?\*\//g, "");
}

/**
 * Merged declarations of every top-level rule (outside any at-rule, so a
 * breakpoint-only override does not count) whose last compound selector
 * names `.cls`.
 */
export function topLevelDeclarations(css: string, cls: string): Record<string, string> {
  const merged: Record<string, string> = {};
  let i = 0;
  while (i < css.length) {
    const open = css.indexOf("{", i);
    if (open === -1) break;
    const prelude = css.slice(i, open).trim();
    let depth = 1;
    let j = open + 1;
    for (; j < css.length && depth > 0; j += 1) {
      if (css[j] === "{") depth += 1;
      else if (css[j] === "}") depth -= 1;
    }
    if (!prelude.startsWith("@")) {
      const selectors = prelude.split(",").map((s) => s.trim());
      if (selectors.some((s) => compoundNamesClass(s.split(/\s+|>|\+|~/).pop() ?? "", cls))) {
        for (const decl of css.slice(open + 1, j - 1).split(";")) {
          const colon = decl.indexOf(":");
          if (colon === -1) continue;
          merged[decl.slice(0, colon).trim()] = decl.slice(colon + 1).trim();
        }
      }
    }
    i = j;
  }
  return merged;
}

/**
 * Whether one compound selector (`.a.b`, `div.a[open]`) carries class `cls`
 * in its plain state. A longer class sharing the prefix (`.cls-x`,
 * `.clsing`), a different class ending in it (`.xcls`), and pseudo-class /
 * pseudo-element states (`.cls:hover`, `.cls::before`) do not count.
 */
export function compoundNamesClass(compound: string, cls: string): boolean {
  if (/:/.test(compound)) return false;
  return (compound.match(/\.-?[_a-zA-Z][\w-]*/g) ?? []).some((token) => token.slice(1) === cls);
}

/** Declarations an element gets from the top-level rules of its classes. */
export function declaredStyle(css: string, node: JsxNode): Record<string, string> {
  return Object.assign(
    {},
    ...classNames(node).map((cls) => topLevelDeclarations(css, cls)),
  ) as Record<string, string>;
}

/** A layout that places its children in a row: a grid with two or more column tracks, or a row flex. */
export function laysOutSideBySide(decl: Record<string, string>): boolean {
  const display = decl["display"] ?? "";
  if (/\bgrid\b/.test(display)) {
    const columns = decl["grid-template-columns"] ?? decl["grid-template"] ?? "";
    const tracks = columns
      .replace(/repeat\(\s*(\d+)[^)]*\)/g, (_m, n: string) => " x".repeat(Number(n)))
      .replace(/\([^)]*\)/g, "")
      .trim()
      .split(/\s+/)
      .filter(Boolean);
    return tracks.length >= 2;
  }
  if (/\bflex\b/.test(display)) {
    const direction = decl["flex-direction"] ?? decl["flex-flow"] ?? "row";
    return !/column/.test(direction);
  }
  return false;
}

/** Whether any element on `path` declares its own vertical scrolling. */
export function scrollsOnItsOwn(css: string, path: readonly JsxNode[]): boolean {
  return path.some((node) => {
    const decl = declaredStyle(css, node);
    return /\b(auto|scroll)\b/.test(`${decl["overflow-y"] ?? ""} ${decl["overflow"] ?? ""}`);
  });
}

/**
 * The main page `node` sits on: its OUTERMOST `role="tabpanel"` ancestor.
 * Nested panels (a narrow Criteria / Results switcher inside Search) belong
 * to that page and do not count as pages of their own.
 */
export function pageOf(node: JsxNode): JsxNode | undefined {
  const panels = ancestors(node).filter((a) => literalAttr(a, "role") === "tabpanel");
  return panels.at(-1);
}

/**
 * The nearest common ancestor of `a` and `b`, plus its two distinct children
 * leading to each — the two "columns" — or `null` when one contains the other.
 */
export function splitColumns(
  a: JsxNode,
  b: JsxNode,
): { common: JsxNode; toA: JsxNode; toB: JsxNode } | null {
  const pathA = [a, ...ancestors(a)].reverse();
  const pathB = [b, ...ancestors(b)].reverse();
  let k = 0;
  while (k < pathA.length && k < pathB.length && pathA[k] === pathB[k]) k += 1;
  const common = pathA[k - 1];
  const toA = pathA[k];
  const toB = pathB[k];
  if (common == null || toA == null || toB == null) return null;
  return { common, toA, toB };
}

/** Elements from `top` down to `node`, both inclusive (`[]` if unrelated). */
export function pathDown(top: JsxNode, node: JsxNode): JsxNode[] {
  const chain = [node, ...ancestors(node)];
  const at = chain.indexOf(top);
  return at === -1 ? [] : chain.slice(0, at + 1).reverse();
}

// ------------------------------------------------------- reachability ---

// Reachability looks up many names in the same source, including names with no declaration.
const declarationsBySource = new WeakMap<ts.SourceFile, Map<string, ts.Node[]>>();

/** Source text of every function/variable declaration named `name` in `file`. */
function declarationsNamed(file: string, name: string): string[] {
  const tree = load(file);
  if (tree == null) return [];
  let declarations = declarationsBySource.get(tree);
  if (declarations == null) {
    const index = new Map<string, ts.Node[]>();
    const indexBody = (name: string, body: ts.Node) => {
      const bodies = index.get(name) ?? [];
      bodies.push(body);
      index.set(name, bodies);
    };
    const visit = (node: ts.Node) => {
      if (ts.isFunctionDeclaration(node) && node.name != null && node.body != null) {
        indexBody(node.name.text, node.body);
      } else if (ts.isVariableDeclaration(node) && ts.isIdentifier(node.name) && node.initializer != null) {
        indexBody(node.name.text, node.initializer);
      }
      ts.forEachChild(node, visit);
    };
    visit(tree);
    declarationsBySource.set(tree, index);
    declarations = index;
  }
  return (declarations.get(name) ?? []).map(body => body.getText(tree));
}

/** Where `props.x` in `node`'s component comes from: the inlining usage element. */
function owningUsage(node: JsxNode): JsxNode | null {
  return ancestors(node).find((a) => a.expanded) ?? null;
}

export interface ReachOptions {
  /**
   * Files rendering the tree's ROOT component (`tag`), searched for the value
   * of a `props.x` the root itself receives.
   */
  callers?: readonly { file: URL; tag: string }[];
  depth?: number;
}

function urlPath(url: URL): string {
  return decodeURIComponent(url.pathname).replace(/^\/([A-Za-z]:)/, "$1");
}

/** JSX attribute `attr` expressions on every `<tag>` written in `file`. */
function callerAttrs(file: string, tag: string, attr: string): string[] {
  const tree = load(file);
  if (tree == null) return [];
  const out: string[] = [];
  const visit = (node: ts.Node) => {
    if ((ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node))
      && node.tagName.getText(tree) === tag) {
      const value = attrsOf(node, tree).get(attr);
      if (value != null) out.push(value.expression);
    }
    ts.forEachChild(node, visit);
  };
  visit(tree);
  return out;
}

const NOT_CALLS = new Set([
  "void", "return", "await", "async", "if", "else", "const", "let", "new", "typeof",
  "true", "false", "null", "undefined", "props", "event", "e",
]);

/**
 * Whether evaluating `expression` (source text written in `node`'s file)
 * can reach code matching `target`: directly, through a function or variable
 * declared in that file (followed transitively), or through a `props.x` the
 * enclosing component receives from its usage. Declarations are only
 * followed from references, so a function's own definition never counts as
 * a call of it.
 */
export function expressionReaches(
  node: JsxNode,
  expression: string,
  target: RegExp,
  options: ReachOptions = {},
): boolean {
  const seen = new Set<string>();
  const walk = (context: JsxNode | null, file: string, text: string, depth: number): boolean => {
    if (target.test(text)) return true;
    if (depth <= 0) return false;
    for (const match of text.matchAll(/\bprops\.([A-Za-z_$][\w$]*)/g)) {
      const prop = match[1]!;
      const usage = context == null ? null : owningUsage(context);
      if (usage != null) {
        const value = usage.attrs.get(prop)?.expression;
        if (value != null && walk(usage, usage.file, value, depth - 1)) return true;
      } else {
        for (const caller of options.callers ?? []) {
          const path = urlPath(caller.file);
          for (const value of callerAttrs(path, caller.tag, prop)) {
            if (walk(null, path, value, depth - 1)) return true;
          }
        }
      }
    }
    const stripped = text.replace(/\bprops\.[A-Za-z_$][\w$]*/g, "");
    for (const match of stripped.matchAll(/(?<![.\w$])([A-Za-z_$][\w$]*)/g)) {
      const name = match[1]!;
      if (NOT_CALLS.has(name)) continue;
      const key = `${file}#${name}`;
      if (seen.has(key)) continue;
      seen.add(key);
      for (const body of declarationsNamed(file, name)) {
        if (walk(context, file, body, depth - 1)) return true;
      }
    }
    return false;
  };
  return walk(node, node.file, expression, options.depth ?? 6);
}
