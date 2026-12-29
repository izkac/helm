/**
 * UX-20: no dead status strip. The footer used to be a permanent ~24px band
 * whose only idle content was the word "Quickthorn", below the fn-bar, so a
 * transient error became a fourth bottom band. The status line now sits in
 * the activity area (directly under the activity row) and takes no space at
 * all while it holds nothing.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const main = readFileSync(new URL("./main.tsx", import.meta.url), "utf8");
const css = readFileSync(new URL("./styles/base.css", import.meta.url), "utf8").replace(
  /\/\*[\s\S]*?\*\//g,
  "",
);

function footerMarkup(): string {
  const start = main.indexOf('<footer class="statusbar">');
  expect(start, "main.tsx renders the status footer").toBeGreaterThan(-1);
  return main.slice(start, main.indexOf("</footer>", start));
}

function rule(selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = new RegExp(`(?:^|\\})\\s*${escaped}\\s*\\{([^}]*)\\}`).exec(css);
  expect(match, `base.css has a ${selector} rule`).not.toBeNull();
  return match?.[1] ?? "";
}

describe("the status line folds into the activity area (UX-20)", () => {
  it("has no permanent idle content — every child is conditional", () => {
    const footer = footerMarkup();
    expect(footer).not.toContain("<span>Quickthorn</span>");
    // Each direct child is a <Show>, <For> or a feedback component that
    // renders nothing while idle — never a bare static element.
    const body = footer.replace(/\{\/\*[\s\S]*?\*\/\}/g, "");
    const firstChild = /<footer class="statusbar">\s*<([A-Za-z]+)/.exec(body)?.[1];
    expect(firstChild).toBe("Show");
  });

  it("sits directly under the activity row, before the fn-bar", () => {
    const activity = main.indexOf("<ActivityRow");
    const footer = main.indexOf('<footer class="statusbar">');
    const fnbar = main.indexOf("<FunctionKeyBar");
    expect(activity).toBeGreaterThan(-1);
    expect(footer).toBeGreaterThan(activity);
    expect(fnbar).toBeGreaterThan(footer);
  });

  it("collapses while empty and shares the activity row's surface", () => {
    expect(rule(".statusbar:not(:has(> *))")).toMatch(/display:\s*none/);
    const bar = rule(".statusbar");
    expect(bar).toMatch(/background:\s*var\(--surface-base\)/);
    expect(bar).not.toMatch(/border-top/);
  });
});
