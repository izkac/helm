import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const here = dirname(fileURLToPath(import.meta.url));
const cssSource = readFileSync(resolve(here, "../styles/base.css"), "utf8");
const mainSource = readFileSync(resolve(here, "../main.tsx"), "utf8");

function blockAt(source: string, start: number): string {
  expect(start).toBeGreaterThanOrEqual(0);
  const open = source.indexOf("{", start);
  expect(open).toBeGreaterThan(start);
  let depth = 0;
  for (let index = open; index < source.length; index += 1) {
    if (source[index] === "{") depth += 1;
    if (source[index] === "}") {
      depth -= 1;
      if (depth === 0) return source.slice(start, index + 1);
    }
  }
  throw new Error("unterminated CSS block");
}

function rule(source: string, selector: string): string {
  return blockAt(source, source.indexOf(`${selector} {`));
}

function responsiveBlock(source: string): string {
  const media = source.match(/@media\s*\(max-width:\s*[^)]+\)\s*\{/);
  expect(media).not.toBeNull();
  return blockAt(source, media!.index!);
}

function declaration(block: string, property: string): string {
  const match = block.match(new RegExp(`${property}\\s*:\\s*([^;]+);`));
  expect(match, `${property} exists in ${block}`).not.toBeNull();
  return match![1]!.trim();
}

function assertResponsiveStyles(source: string): void {
  const panes = rule(source, ".panes");
  const defaultWidth = declaration(panes, "--pane-separator-width");
  const responsive = responsiveBlock(source);
  const responsivePanes = rule(responsive, ".panes");
  const narrowWidth = declaration(responsivePanes, "--pane-separator-width");

  expect(defaultWidth).toBe("var(--pane-splitter-width)");
  expect(narrowWidth).toMatch(/^var\(--space-[^)]+\)$/);
  expect(narrowWidth).not.toBe(defaultWidth);
  expect(responsive).not.toMatch(/display\s*:\s*none/);
  expect(responsive).not.toMatch(/(?:^|[;{])\s*order\s*:/);
  expect(responsive).not.toMatch(/grid-template-columns\s*:/);
}

function assertFocusStyles(source: string): void {
  const separator = rule(source, ".pane-separator");
  const focus = rule(source, ".pane-separator:focus-visible");
  const idleBackground = declaration(separator, "background");
  const focusBackground = declaration(focus, "background");
  const focusOutline = declaration(focus, "outline-color");

  expect(focusOutline).toBe("var(--accent)");
  expect(focusOutline).not.toBe(idleBackground);
  expect(focusBackground).toMatch(/^var\(--(?:border|surface)-[^)]+\)$/);
  expect(focus).not.toMatch(/outline\s*:\s*none/);
  expect(focus).not.toMatch(/\b\d+(?:px|rem)\b/);
  expect(focus).not.toMatch(/(?:transition|animation)\s*:/);
}

function assertErrorStyles(source: string): void {
  const error = rule(source, '[data-pane-split-status="error"]');
  expect(error).toMatch(
    /(?:overflow-wrap\s*:\s*(?:anywhere|break-word)|word-break\s*:\s*break-word)/,
  );
  expect(error).toMatch(/white-space\s*:\s*(?:normal|pre-wrap)/);
  expect(error).toMatch(/min-width\s*:\s*0/);
  expect(error).not.toMatch(/#[0-9a-f]|\b(?:rgb|hsl|oklch|oklab|color)\(/i);
}

describe("splitter layout styles", () => {
  it("uses one semantic token-sized width for the separator and fitting grid", () => {
    const panes = rule(cssSource, ".panes");
    const separator = rule(cssSource, ".pane-separator");
    const widthReference = "var(--pane-separator-width)";
    const gridLine = mainSource
      .split("\n")
      .find((line) => line.includes('"grid-template-columns"'));

    expect(panes).toContain(`--pane-separator-width: var(--pane-splitter-width)`);
    expect(separator).toContain(`width: ${widthReference}`);
    expect(gridLine).toBeDefined();
    expect(gridLine!.match(/var\(--pane-separator-width\)/g)).toHaveLength(3);
    expect(gridLine).not.toMatch(/var\(--space-|\b\d+(?:px|rem)\b/);
    expect(gridLine!.match(/minmax\(0, calc\(/g)).toHaveLength(2);
    expect(gridLine!.match(/\/ 2\)/g)).toHaveLength(2);
  });

  it("widens only the separator hit target at a narrow viewport", () => {
    assertResponsiveStyles(cssSource);
  });

  it("makes keyboard focus unmistakable through role tokens and the global outline", () => {
    expect(rule(cssSource, ":focus-visible")).toMatch(/outline\s*:/);
    assertFocusStyles(cssSource);
  });

  it("lets actionable split persistence errors wrap without hiding peers", () => {
    expect(rule(cssSource, ".statusbar__error")).toMatch(
      /color\s*:\s*var\(--danger\)/,
    );
    assertErrorStyles(cssSource);
  });

  it("keeps splitter additions outside row and motion styling", () => {
    const relevant = [
      rule(cssSource, ".pane-separator"),
      rule(cssSource, ".pane-separator:focus-visible"),
      responsiveBlock(cssSource),
      rule(cssSource, '[data-pane-split-status="error"]'),
    ].join("\n");

    expect(relevant).not.toMatch(/\.row(?:\b|[-_:])/);
    expect(relevant).not.toMatch(/(?:transition|animation)\s*:/);
  });
});

describe("splitter style guard mutation checks", () => {
  it("rejects removal of the responsive override", () => {
    const responsive = responsiveBlock(cssSource);
    expect(() =>
      assertResponsiveStyles(cssSource.replace(responsive, "")),
    ).toThrow();
  });

  it("rejects removal of the focus block", () => {
    const focus = rule(cssSource, ".pane-separator:focus-visible");
    expect(() => assertFocusStyles(cssSource.replace(focus, ""))).toThrow();
  });

  it("rejects removal of the error block", () => {
    const error = rule(cssSource, '[data-pane-split-status="error"]');
    expect(() => assertErrorStyles(cssSource.replace(error, ""))).toThrow();
  });
});
