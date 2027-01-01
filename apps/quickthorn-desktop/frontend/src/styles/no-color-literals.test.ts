/**
 * Task 4.1's own assertion: "no per-component colours are introduced" — for
 * the Appearance theme picker specifically, but written as a durable gate
 * over `base.css` as a whole (ADR-0049: "a theme is a re-picking of the
 * existing role tokens. Never new per-component colours"; `tokens.css`'s own
 * header: "no component may hard-code a colour").
 *
 * `scripts/check-contrast.mjs` (wired into `npm test`) proves every theme's
 * *tokens* clear the contrast floor; it does not check that `base.css` (or
 * any component layer) only ever references those tokens through `var(...)`
 * rather than a literal colour value slipped in beside them. This closes
 * that gap: it parses the real stylesheet, the same way `check-contrast.mjs`
 * does, rather than trusting a comment.
 */
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const here = dirname(fileURLToPath(import.meta.url));
/** The History tab's own layer (history-tab-improvements task 6.2), held to the same rule. */
const HISTORY_CSS_PATH = resolve(here, "./history.css");

/**
 * The common CSS named-colour keywords — `color: white` is exactly as much
 * a per-component colour decision as `color: #fff`, but the hex/function
 * alternation below does not catch it. Deliberately does not include
 * `transparent`, `currentColor`, or `inherit`: those carry no per-component
 * hue/lightness decision of their own to drift between themes, so they stay
 * unflagged on purpose (see the doc comment above).
 *
 * Matched with lookaround rather than `\b` on both sides: `\b` alone would
 * flag `white` inside the CSS property name `white-space` (a hyphen is a
 * word boundary to `\b` but not to this guard), so each keyword must be
 * bordered by something other than a letter, digit, `_`, or `-`.
 */
const NAMED_COLOR_KEYWORDS = [
  "white", "black", "red", "green", "blue", "yellow", "orange", "purple",
  "pink", "gray", "grey", "silver", "maroon", "navy", "teal", "lime",
  "olive", "aqua", "cyan", "magenta", "fuchsia", "brown", "gold", "indigo",
  "violet", "coral", "crimson", "khaki", "salmon", "plum", "orchid",
  "turquoise", "tan", "beige", "ivory", "lavender", "chocolate", "chartreuse",
];

/**
 * Matches a raw colour value: hex (`#fff`, `#ffffff`, with optional alpha),
 * a `rgb()/rgba()/hsl()/hsla()/oklch()/oklab()/color()` function call, or one
 * of the common named-colour keywords above. Deliberately does not flag
 * `var(--role)` (the only sanctioned form) or colour *keywords* used
 * structurally (`transparent`, `currentColor`, `inherit`) — those carry no
 * per-component hue/lightness decision of their own to drift between themes.
 */
const COLOR_LITERAL = new RegExp(
  `#[0-9a-fA-F]{3,8}\\b|\\b(?:rgba?|hsla?|oklch|oklab|color)\\(|` +
    `(?<![\\w-])(?:${NAMED_COLOR_KEYWORDS.join("|")})(?![\\w-])`,
  "g",
);

describe.each(["base.css", "forms.css", "modern.css"])("%s holds no colour literals", (file) => {
  it("references colours only through var(--role-token), never a raw value", () => {
    const css = readFileSync(resolve(here, file), "utf8");

    // Attribute selectors name semantic slots. Only declaration values set
    // colours, so a selector such as [data-file-color="red"] is not a literal.
    const declarations = css.replace(/\/\*[\s\S]*?\*\//g, "").match(/[^{}]+(?=\})/g) ?? [];
    const matches = declarations.flatMap(block => block.match(COLOR_LITERAL) ?? []);

    expect(matches).toEqual([]);
  });
});

describe("history.css holds no colour literals", () => {
  it("references colours only through var(--role-token), never a raw value", () => {
    const css = readFileSync(HISTORY_CSS_PATH, "utf8");

    const matches = css.match(COLOR_LITERAL) ?? [];

    expect(matches).toEqual([]);
  });
});

describe("the named-keyword alternation this guard adds", () => {
  it("flags a named colour keyword used as a value", () => {
    // Discriminating: two different keywords, at both ends of the list, so
    // this cannot pass merely because the first alternative matched.
    expect(".x { color: white; }".match(COLOR_LITERAL)).toEqual(["white"]);
    expect(".y { background: chartreuse; }".match(COLOR_LITERAL)).toEqual([
      "chartreuse",
    ]);
  });

  it("does not flag white-space — a hyphenated property name, not a colour value", () => {
    // The false-positive this guard must not reintroduce: `\bwhite\b` alone
    // matches inside `white-space` because a hyphen is a word boundary.
    expect(".z { white-space: nowrap; }".match(COLOR_LITERAL)).toBeNull();
  });

  it("still leaves the structural keywords unflagged", () => {
    expect(
      ".w { color: transparent; background: currentColor; border-color: inherit; }".match(
        COLOR_LITERAL,
      ),
    ).toBeNull();
  });
});
