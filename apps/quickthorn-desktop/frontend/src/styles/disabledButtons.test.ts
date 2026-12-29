/**
 * Regression guard for disabled button legibility across `base.css` and
 * `favorites.css`.
 *
 * Root cause of the unreadable disabled Save button in Manage favorites:
 * 1. Broad descendant rules (`.favorites-manager button:disabled`,
 *    `.favorites-picker button:disabled`, `.locations-menu button:disabled`)
 *    overrode `color` to `var(--text-secondary)` on primary buttons that still
 *    carried `background: var(--action)` (~1.04:1 contrast in Night Quickthorn).
 * 2. Component `:disabled` rules (`.catalogue__tool:disabled`,
 *    `.help-overlay__category:disabled`) beat lower-specificity filled
 *    modifiers (`.catalogue__tool--primary`, `.help-overlay__category--current`)
 *    on `color` while leaving `background: var(--action)` intact.
 * 3. `opacity: 0.55` on `.shell-overlay__btn:disabled` and
 *    `.find-overlay__quiet-btn:disabled` pushed text contrast below 4.5:1.
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

const baseCss = readFileSync(resolve(__dirname, "base.css"), "utf8");
const favoritesCss = readFileSync(resolve(__dirname, "favorites.css"), "utf8");

interface CssRule {
  selectors: string[];
  declarations: Record<string, string>;
}

function parseTopLevelRules(css: string): CssRule[] {
  const text = css.replace(/\/\*[\s\S]*?\*\//g, "");
  const rules: CssRule[] = [];
  const stack: Array<{ prelude: string; bodyStart: number }> = [];
  let preludeStart = 0;

  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (ch === "{") {
      stack.push({ prelude: text.slice(preludeStart, i).trim(), bodyStart: i + 1 });
      preludeStart = i + 1;
    } else if (ch === "}") {
      const open = stack.pop();
      if (open && stack.length === 0 && !open.prelude.startsWith("@")) {
        const declarations: Record<string, string> = {};
        for (const entry of text.slice(open.bodyStart, i).split(";")) {
          const colon = entry.indexOf(":");
          if (colon === -1) continue;
          const prop = entry.slice(0, colon).trim().toLowerCase();
          const value = entry.slice(colon + 1).trim();
          if (prop && value) declarations[prop] = value;
        }
        rules.push({
          selectors: open.prelude.split(",").map((s) => s.replace(/\s+/g, " ").trim()),
          declarations,
        });
      }
      preludeStart = i + 1;
    } else if (ch === ";" && stack.length === 0) {
      preludeStart = i + 1;
    }
  }
  return rules;
}

const allRules = [...parseTopLevelRules(baseCss), ...parseTopLevelRules(favoritesCss)];

function styleOf(selector: string): Record<string, string> {
  const merged: Record<string, string> = {};
  for (const rule of allRules) {
    if (rule.selectors.includes(selector)) {
      Object.assign(merged, rule.declarations);
    }
  }
  return merged;
}

describe("disabled button legibility", () => {
  it("keeps every disabled filled/primary button off --action and at full opacity", () => {
    const disabledFilledSelectors = [
      ".shell-overlay__btn--primary:disabled",
      ".name-prompt__btn--primary:disabled",
      ".intro-overlay__btn--primary:disabled",
      ".empty-state__action--primary:disabled",
      ".catalogue__tool--primary:disabled",
      ".help-overlay__category--current:disabled",
    ];

    for (const selector of disabledFilledSelectors) {
      const decl = styleOf(selector);
      expect(decl.background, `${selector} background`).toBe("var(--surface-sunken)");
      expect(decl.color, `${selector} color`).toBe("var(--text-secondary)");
      expect(decl.background, `${selector} must not stay on --action`).not.toBe("var(--action)");
      if ("opacity" in decl) {
        expect(Number(decl.opacity), `${selector} opacity`).toBe(1);
      }
    }
  });

  it("styles all shared disabled buttons (including hover/active) without opacity washout", () => {
    const sharedDisabledSelectors = [
      ".shell-overlay__btn:disabled",
      ".shell-overlay__btn--primary:disabled:hover",
      ".shell-overlay__btn--primary:disabled:active",
      ".shell-overlay__btn--danger:disabled",
      ".name-prompt__btn:disabled",
      ".name-prompt__btn--primary:disabled:hover",
      ".intro-overlay__btn:disabled",
      ".empty-state__action:disabled",
      ".conflict-card__btn:disabled",
      ".job-panel__btn:disabled",
      ".find-overlay__quiet-btn:disabled",
    ];

    for (const selector of sharedDisabledSelectors) {
      const decl = styleOf(selector);
      expect(decl.background, `${selector} background`).toBe("var(--surface-sunken)");
      expect(decl.color, `${selector} color`).toBe("var(--text-secondary)");
      expect(decl.opacity, `${selector} opacity`).toBe("1");
    }
  });

  it("never lets broad descendant button:disabled rules clobber .shell-overlay__btn", () => {
    for (const rule of allRules) {
      for (const selector of rule.selectors) {
        expect(selector).not.toMatch(/^\.(favorites-picker|favorites-manager|locations-menu) button:disabled$/);
      }
    }
  });

  it("mutes the icon alongside the label on disabled current help categories", () => {
    const icon = styleOf(".help-overlay__category--current:disabled .help-overlay__category-icon");
    expect(icon.color).toBe("var(--text-secondary)");
  });

  it("mutes disabled function-key caps and keeps disabled fnbar buttons inert", () => {
    expect(styleOf(".fnbar__button:disabled").color).toBe("var(--text-secondary)");
    expect(styleOf(".fnbar__button:disabled .fnbar__cap").color).toBe("var(--text-secondary)");
  });
});
