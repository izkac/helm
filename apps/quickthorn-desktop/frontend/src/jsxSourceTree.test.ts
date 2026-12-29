import { describe, expect, it } from "vitest";

import { compoundNamesClass, topLevelDeclarations } from "./jsxSourceTree";

/**
 * The CSS reader behind the find layout source tests
 * (`FindOverlay.resultsViewport.source.test.ts`). A class must match only
 * itself: a prefix-sharing class would lend its declarations to the element
 * under test and make a layout assertion pass for the wrong rule.
 */
describe("compoundNamesClass", () => {
  it("matches the class itself, alone or compounded", () => {
    expect(compoundNamesClass(".find-overlay__list", "find-overlay__list")).toBe(true);
    expect(compoundNamesClass("ul.find-overlay__list.is-open", "find-overlay__list")).toBe(true);
    expect(compoundNamesClass(".find-overlay__list[open]", "find-overlay__list")).toBe(true);
  });

  it("does not match longer, suffixed or prefixed classes", () => {
    expect(compoundNamesClass(".find-overlay__listing", "find-overlay__list")).toBe(false);
    expect(compoundNamesClass(".find-overlay__list-item", "find-overlay__list")).toBe(false);
    expect(compoundNamesClass(".xfind-overlay__list", "find-overlay__list")).toBe(false);
    expect(compoundNamesClass("xfind-overlay__list", "find-overlay__list")).toBe(false);
  });

  it("does not treat a pseudo-class state as the plain state", () => {
    expect(compoundNamesClass(".find-overlay__list:hover", "find-overlay__list")).toBe(false);
  });
});

describe("topLevelDeclarations", () => {
  const css = `
    .find-overlay__listing { display: grid; grid-template-columns: 1fr 1fr; }
    .xfind-overlay__list { overflow-y: auto; }
    .panel .find-overlay__list { gap: 0; }
    @media (max-width: 40rem) { .find-overlay__list { display: block; } }
    .find-overlay__list-row, .find-overlay__list { max-height: 16rem; }
  `;

  it("merges only top-level rules whose last compound names exactly that class", () => {
    expect(topLevelDeclarations(css, "find-overlay__list")).toEqual({
      gap: "0",
      "max-height": "16rem",
    });
  });
});
