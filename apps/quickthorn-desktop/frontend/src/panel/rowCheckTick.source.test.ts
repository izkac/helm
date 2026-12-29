/**
 * UX-19: a checked row checkbox draws a tick. `.row__check` is a native
 * `<input>` with `appearance: none`, so the mark has to come from the box's
 * own `::after`; before this rule a checked box was a plain filled square.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const css = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8").replace(
  /\/\*[\s\S]*?\*\//g,
  "",
);

function ruleFor(selector: string): string {
  const blocks = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)];
  const hit = blocks.find(([, selectors]) =>
    (selectors ?? "").split(",").some((s) => s.trim() === selector),
  );
  expect(hit, `rule for ${selector}`).toBeDefined();
  return hit?.[2] ?? "";
}

describe("row checkbox tick (UX-19)", () => {
  it.each([".row__check:checked::after", ".row__check--on::after"])(
    "%s draws a theme-inked L mark",
    (selector) => {
      const body = ruleFor(selector);
      expect(body).toMatch(/content:\s*""/);
      expect(body).toMatch(/border:\s*solid currentColor/);
      expect(body).toMatch(/border-width:\s*0 2px 2px 0/);
      expect(body).toMatch(/transform:\s*rotate\(45deg\)/);
    },
  );

  it("inks the tick in the selection fill, on the light box", () => {
    const on = ruleFor(".row__check--on");
    expect(on).toMatch(/background:\s*var\(--selection-text\)/);
    expect(on).toMatch(/color:\s*var\(--selection-bg\)/);
  });
});
