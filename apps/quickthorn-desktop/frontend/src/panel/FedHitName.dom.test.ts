/** @vitest-environment jsdom */
/**
 * workspace-find-redesign task 4.3 (coordinator follow-up) — a fed pane's
 * row names the FILE, with where it is relative to the submitted search root
 * as secondary text (FIND.md "The results-pane exit": "Result rows use
 * filename plus relative parent rather than repeating /home/irena/temp/ for
 * every file"). The core row still carries the full path: it stays the row's
 * tooltip and what file tools act on (4.5); this is presentation only.
 *
 * A long name truncates in the middle and keeps its extension, the way the
 * Find dialog's rows do (`nameEllipsisParts`); the relative location gives
 * way first. Geometry at wide and narrow splits is measured in the real app
 * (`drive-results-pane.cjs`); here the structure and the CSS that produces it.
 */
import { render } from "solid-js/web";

import { readFileSync } from "node:fs";
import { afterEach, describe, expect, it } from "vitest";

import { stripCssComments, topLevelDeclarations } from "../jsxSourceTree";
import { FedHitLocation, FedHitName } from "./FedHitName";

/** A source file beside this test, by plain path (jsdom's URL is not one node:fs accepts). */
function source(relative: string): string {
  const url = new URL(relative, import.meta.url);
  return readFileSync(decodeURIComponent(url.pathname).replace(/^\/([A-Za-z]:)/, "$1"), "utf8");
}
const baseCss = source("../styles/base.css");

const disposers: Array<() => void> = [];
afterEach(() => {
  while (disposers.length > 0) disposers.pop()!();
  document.body.innerHTML = "";
});

const ROOT = "/C/Users/irena/temp/search";
const STEM = "web-server-with-a-rather-long-name";

/** A fed row's name cell and Location cell, side by side as in the row. */
function mount(path: string, roots: readonly string[] = [ROOT]): HTMLElement {
  const host = document.createElement("div");
  document.body.append(host);
  disposers.push(render(() => [FedHitName({ path }), FedHitLocation({ path, roots })], host));
  return host;
}
const part = (hit: HTMLElement, cls: string) => hit.querySelector<HTMLElement>(`.${cls}`)?.textContent ?? null;

describe("fed pane row name", () => {
  it("shows the file name, its location under the search root, and the full path as tooltip", () => {
    const path = `${ROOT}/deep/er/${STEM}.log`;
    const hit = mount(path);
    expect(part(hit, "row__hit-name-head")).toBe(STEM);
    expect(part(hit, "row__hit-name-tail")).toBe(".log");
    expect(part(hit, "row__location")).toBe("deep/er");
    expect(hit.querySelector<HTMLElement>(".row__hit")!.title).toBe(path);
    // UX-10: the location is its own cell, not part of the name.
    expect(hit.querySelector(".row__hit .row__location")).toBeNull();
    // The root prefix is never repeated in the row's visible text.
    expect(hit.textContent).not.toContain(ROOT);
  });

  it("says '.' for a match directly in the search root, as the dialog does", () => {
    const hit = mount(`${ROOT}/app.log`);
    expect(part(hit, "row__hit-name-head")).toBe("app");
    expect(part(hit, "row__location")).toBe(".");
  });

  it("keeps the absolute parent for a match outside the summarised root", () => {
    const hit = mount("/D/other/worker.log");
    expect(part(hit, "row__location")).toBe("/D/other");
  });

  it("names a hit relative to the root it was found under when the search had several roots (F43)", () => {
    const first = "/C/work/alpha";
    const second = "/D/archive/beta";
    const roots = [first, second];
    // Under the SECOND root: with only the first root known this showed the
    // absolute parent (/D/archive/beta/sub/dir).
    expect(part(mount(`${second}/sub/dir/x.log`, roots), "row__location")).toBe("sub/dir");
    // At a root of a multi-root search: that root's folder, not "." (5.3 finding 14).
    expect(part(mount(`${second}/y.log`, roots), "row__location")).toBe("beta");
    expect(part(mount(`${first}/z/q.log`, roots), "row__location")).toBe("z");
    // Outside every root: the absolute parent, not an invented relative path.
    expect(part(mount("/E/elsewhere/w.log", roots), "row__location")).toBe("/E/elsewhere");
  });

  it("uses the longest containing root when the submitted roots nest", () => {
    const outer = "/C/work";
    const inner = "/C/work/alpha/deep";
    const hit = mount(`${inner}/leaf/x.log`, [outer, inner]);
    expect(part(hit, "row__location")).toBe("leaf");
    // Order of submission does not change which root wins.
    expect(part(mount(`${inner}/leaf/x.log`, [inner, outer]), "row__location")).toBe("leaf");
    // A hit in the outer root only is relative to the outer root.
    expect(part(mount(`${outer}/beta/x.log`, [inner, outer]), "row__location")).toBe("beta");
  });

  it("has no separate tail for a name without an extension", () => {
    const hit = mount(`${ROOT}/Makefile`);
    expect(part(hit, "row__hit-name-head")).toBe("Makefile");
    expect(hit.querySelector(".row__hit-name-tail")).toBeNull();
  });

  it("truncates the name in the middle, keeps the extension, and truncates the location in its own cell", () => {
    const css = stripCssComments(baseCss);
    const head = topLevelDeclarations(css, "row__hit-name-head");
    expect(head["text-overflow"]).toBe("ellipsis");
    expect(head["overflow"]).toBe("hidden");
    expect(topLevelDeclarations(css, "row__hit-name-tail")["flex"]).toBe("none");
    const name = topLevelDeclarations(css, "row__hit-name");
    expect(name["min-width"]).toBe("0");
    // The Location column (UX-10) truncates on its own.
    const location = topLevelDeclarations(css, "row__location");
    expect(location["overflow"]).toBe("hidden");
    expect(location["text-overflow"]).toBe("ellipsis");
    expect(location["color"]).toBe("var(--text-secondary)");
  });
});

describe("5.3 finding 4: a narrow fed pane keeps the start of the name", () => {
  // At a 25%/75% split (or 200% text) the name cell is a few characters
  // wide. A head free to shrink to nothing left only the extension, so every
  // row read ".txt". The head keeps its first graphemes (up to three); the
  // extension is what the cell clips past that — the Ext column beside it
  // still names it — and the location has given way long before.
  const HEAD_MIN = 3;

  it("holds the head at its first graphemes, never at zero", () => {
    const long = mount(`${ROOT}/${STEM}.txt`);
    const head = long.querySelector<HTMLElement>(".row__hit-name-head")!;
    expect(head.style.minWidth).toBe(`${HEAD_MIN}ch`);

    // A stem shorter than that holds only its own length (no blank gap).
    const short = mount(`${ROOT}/ab.txt`);
    expect(short.querySelector<HTMLElement>(".row__hit-name-head")!.style.minWidth).toBe("2ch");

    // Graphemes, not UTF-16 units: one emoji is one.
    const emoji = mount(`${ROOT}/😀.txt`);
    expect(emoji.querySelector<HTMLElement>(".row__hit-name-head")!.style.minWidth).toBe("1ch");
  });

  it("clips the extension, not the head, once the head is at that minimum", () => {
    const css = stripCssComments(baseCss);
    expect(topLevelDeclarations(css, "row__hit-name")["overflow"]).toBe("hidden");
    expect(topLevelDeclarations(css, "row__hit-name-tail")["flex"]).toBe("none");
    expect(topLevelDeclarations(css, "row__hit-name-head")["flex-shrink"] ?? "1").toBe("1");
  });
});

describe("FilePanel renders fed rows with it", () => {
  const panel = source("./FilePanel.tsx");

  it("uses FedHitName for rows of a fed pane, with the core row's full path and the submitted root", () => {
    const at = panel.indexOf("<FedHitName");
    expect(at, "FilePanel renders <FedHitName").toBeGreaterThan(0);
    const usage = panel.slice(at, panel.indexOf("/>", at));
    expect(usage).toMatch(/path=\{entry\(\)\.row\.name\}/);
    // UX-10: the location is its own row cell, fed the submitted roots.
    const cell = panel.indexOf("<FedHitLocation");
    expect(cell, "FilePanel renders <FedHitLocation").toBeGreaterThan(0);
    const location = panel.slice(cell, panel.indexOf("/>", cell));
    expect(location).toMatch(/path=\{entry\(\)\.row\.name\}/);
    expect(location).toMatch(/roots=\{/);
    // Only while fed, and never over an open inline rename editor.
    const guard = panel.slice(panel.lastIndexOf("<Show", at), at);
    expect(guard).toMatch(/fedHitRoots\(\)/);
    expect(guard).toMatch(/!renamingThisRow\(entry\(\)\.index, entry\(\)\.row\)/);
    // Every submitted root (F43), the first only for a core that predates the field.
    const roots = panel.slice(panel.indexOf("const fedHitRoots"), panel.indexOf("const fedHitRoots") + 400);
    expect(roots).toMatch(/chrome\(\)\?\.find_results/);
    expect(roots).toMatch(/\?\.roots/);
    expect(roots).toMatch(/\?\.root(?!s)/);
  });

  it("leaves the plain full-path name out of fed rows, and keeps the full path as the row title", () => {
    expect(panel).toMatch(/"row--hit": fedHitRoots\(\) != null/);
    expect(panel).toContain("title={entry().row.name}");
    expect(panel).toMatch(/<Show when=\{fedHitRoots\(\) == null\}>\s*<span class="row__name">/);
  });
});
