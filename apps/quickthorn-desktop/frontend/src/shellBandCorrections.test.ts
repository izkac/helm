import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const spec = readFileSync(new URL("../e2e/visual-shell-redesign.spec.ts", import.meta.url), "utf8");
const contract = readFileSync(
  new URL("../../../../design/workspace-refresh/VISUAL-CONTRACT.md", import.meta.url),
  "utf8",
);

/**
 * Every band the visual contract records a height correction for must be in
 * the spec's `BAND_CORRECTIONS` table, so the machine record cites it.
 *
 * This exists because that table was missing the toolbar and the pane footers.
 * `regions.json` therefore recorded `geometry[toolbar].correction: null` while
 * the evidence prose said the toolbar band was enumerated — the machine record
 * and the written record disagreeing, which is the defect the final review
 * rejected on five rounds running. Prose can drift; a test cannot.
 */
describe("recorded band-height corrections match the visual contract", () => {
  const table = /const BAND_CORRECTIONS[^=]*=\s*\{([\s\S]*?)\n\};/.exec(spec);

  it("the spec still has a band-corrections table to check", () => {
    expect(table, "visual-shell-redesign.spec.ts has no BAND_CORRECTIONS table").not.toBeNull();
  });

  it("covers every band whose height the contract corrects", () => {
    // The contract's type-hierarchy section states each band correction as
    // "<name> <from>px → <to>px". Read the names out of it rather than
    // repeating them here, so adding a band to the contract fails this test
    // until the table follows.
    const section = /## User type-hierarchy correction[\s\S]*?(?=\n## )/.exec(contract);
    expect(section, "VISUAL-CONTRACT.md has no type-hierarchy correction section").not.toBeNull();

    // Band names are READ OUT of the contract, not listed here — an earlier
    // version hardcoded them, so adding a band to the contract left this green
    // and the docstring's promise was false. Each bullet that states a height
    // change is parsed; its band name maps to region ids through the one table
    // below, and a band with no mapping is itself a failure, so a new contract
    // bullet cannot pass unnoticed.
    const BAND_NAME_TO_REGIONS: Record<string, string[]> = {
      "tab strip": ["left-tabs", "right-tabs"],
      "idle activity strip": ["activity"],
      "pane footer": ["left-footer", "right-footer"],
      "toolbar band": ["toolbar"],
    };

    // Any bold lead naming a px→px height change, however it is worded. The
    // band name is whatever precedes the first measurement inside the bold.
    const bullets = Array.from(
      section![0].matchAll(/^- \*\*(.+?)\d+\s*px\s*(?:\u2192|to)\s*\d+\s*px/gim),
      (m) => m[1]!.trim().toLowerCase(),
    );
    expect(bullets.length, "no band-height bullets found in the contract section").toBeGreaterThan(0);

    const body = table![1]!;
    for (const band of bullets) {
      const regions = BAND_NAME_TO_REGIONS[band];
      expect(
        regions,
        `the contract corrects "${band}" but this test has no region mapping for it — add one, and add the band to BAND_CORRECTIONS`,
      ).toBeDefined();
      for (const region of regions!) {
        expect(
          body,
          `the contract corrects the ${band}, so BAND_CORRECTIONS must cite "${region}"`,
        ).toMatch(new RegExp(`["']?${region}["']?\\s*:`));
      }
    }
  });

  it("cites a correction id the helper actually declares", () => {
    const helper = readFileSync(
      new URL("../e2e/helpers/foundationCompare.ts", import.meta.url),
      "utf8",
    );
    const declared = new Set(
      Array.from(helper.matchAll(/^\s*"([a-z]+:[a-z-]+)",$/gm), (m) => m[1]!),
    );
    expect(declared.size, "no correction ids found in foundationCompare.ts").toBeGreaterThan(0);
    for (const [, id] of table![1]!.matchAll(/:\s*"([^"]+)"/g)) {
      expect(declared, `BAND_CORRECTIONS cites "${id}", which no list declares`).toContain(id);
    }
  });

  it("the contract's own band list and its introducing sentence agree", () => {
    // "Two band heights came down with the type" over five bullets is how the
    // count drifted the first time. Matching only the literal "Two" left
    // "Three" over five bullets passing, so parse whatever number the sentence
    // states and compare it with the bullets actually there.
    const section = /## User type-hierarchy correction[\s\S]*?(?=\n## )/.exec(contract)![0];
    const bandBullets = section.match(/^- \*\*.+?\d+\s*px\s*(?:\u2192|to)\s*\d+\s*px/gim) ?? [];
    expect(bandBullets.length).toBeGreaterThan(0);
    const WORD: Record<string, number> = {
      one: 1, two: 2, three: 3, four: 4, five: 5, six: 6, seven: 7, eight: 8,
    };
    const sentence = /\b(One|Two|Three|Four|Five|Six|Seven|Eight|\d+)\s+band heights?\b/i.exec(section);
    if (!sentence) return; // no count stated, nothing to contradict
    const stated = WORD[sentence[1]!.toLowerCase()] ?? Number(sentence[1]);
    expect(
      stated,
      `the contract says "${sentence[0]}" but lists ${bandBullets.length} band bullets`,
    ).toBe(bandBullets.length);
  });
});
