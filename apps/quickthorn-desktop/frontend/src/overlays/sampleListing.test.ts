/**
 * Appearance's live sample is a bounded synthetic listing (six rows, mixed
 * dirs and files, independent selection and cursor) — never a mounted
 * workspace. These tests pin `SAMPLE_ENTRIES` before `sampleListing.ts`
 * exists (workspace-settings-redesign).
 */
import { existsSync, readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import { ICON_SIZE_PX } from "../theme";
import { SAMPLE_ENTRIES, SAMPLE_LABEL } from "./sampleListing";

const TOKENS_CSS = readFileSync(new URL("../styles/tokens.css", import.meta.url), "utf8");

/** `--name` in px from the first block that opens with `selector`. */
function tokenPx(selector: string, property: string): number {
  const start = TOKENS_CSS.indexOf(selector);
  if (start === -1) throw new Error(`tokens.css has no ${selector} block`);
  const body = TOKENS_CSS.slice(start, TOKENS_CSS.indexOf("}", start));
  const found = new RegExp(`${property}:\\s*(\\d+)px`).exec(body);
  if (!found) throw new Error(`${selector} declares no ${property}`);
  return Number(found[1]);
}

describe("SAMPLE_LABEL", () => {
  it("is the contract caption, not the reference-image 'Live preview' wording", () => {
    expect(SAMPLE_LABEL).toBe("Sample listing");
  });
});

describe("SAMPLE_ENTRIES", () => {
  it("is six rows with at least two directories and two files", () => {
    expect(SAMPLE_ENTRIES).toHaveLength(6);
    const dirs = SAMPLE_ENTRIES.filter((entry) => entry.kind === "dir");
    const files = SAMPLE_ENTRIES.filter((entry) => entry.kind === "file");
    expect(dirs.length).toBeGreaterThanOrEqual(2);
    expect(files.length).toBeGreaterThanOrEqual(2);
    expect(dirs.length + files.length).toBe(SAMPLE_ENTRIES.length);
  });

  it("gives every row a unique name", () => {
    const names = SAMPLE_ENTRIES.map((entry) => entry.name);
    expect(new Set(names).size).toBe(names.length);
  });

  it("marks exactly one selected row and exactly one cursor row, on different entries", () => {
    const selected = SAMPLE_ENTRIES.filter((entry) => entry.selected);
    const cursor = SAMPLE_ENTRIES.filter((entry) => entry.cursor);
    expect(selected).toHaveLength(1);
    expect(cursor).toHaveLength(1);
    expect(selected[0]!.name).not.toBe(cursor[0]!.name);
  });

  it("leaves directory rows without an extension", () => {
    for (const entry of SAMPLE_ENTRIES) {
      if (entry.kind === "dir") {
        expect(entry.ext).toBe("");
      }
    }
  });

  it("uses an em dash for directory size, not an en dash", () => {
    const emDash = "\u2014";
    const enDash = "\u2013";
    for (const entry of SAMPLE_ENTRIES) {
      if (entry.kind === "dir") {
        expect(entry.size).toBe(emDash);
        expect(entry.size).not.toBe(enDash);
      }
    }
  });
});

describe("sample geometry follows pane tokens", () => {
  it("reads --row-height per density and --row-icon per size from tokens.css", () => {
    const compact = tokenPx(':root[data-density="compact"] {', "--row-height");
    const comfortable = tokenPx(':root[data-density="comfortable"] {', "--row-height");
    const defaultHeight = tokenPx(":root {", "--row-height");
    expect(compact).toBeLessThan(defaultHeight);
    expect(defaultHeight).toBeLessThan(comfortable);

    expect(tokenPx(':root[data-icon-size="small"] {', "--row-icon")).toBe(ICON_SIZE_PX.small);
    expect(tokenPx(":root {", "--row-icon")).toBe(ICON_SIZE_PX.medium);
    expect(tokenPx(':root[data-icon-size="large"] {', "--row-icon")).toBe(ICON_SIZE_PX.large);
  });
});

describe("SampleListing.tsx", () => {
  it("paints rows at --row-height with pane row classes and no live workspace imports", () => {
    const url = new URL("./SampleListing.tsx", import.meta.url);
    expect(existsSync(url)).toBe(true);
    const sample = readFileSync(url, "utf8");
    expect(sample).toContain('height: "var(--row-height)"');
    expect(sample).toContain("row--selected");
    expect(sample).toContain("row--cursor");
    expect(sample).toContain("phosphorPaths.dir");
    expect(sample).toContain("lookup(");
    expect(sample).not.toContain("../api");
    expect(sample).not.toContain("coreCommandGateway");
    expect(sample).not.toContain("FilePanel");
    expect(sample).not.toContain("createFileTypeIcons");
    expect(sample).not.toMatch(/\bquery\b/);
    expect(sample).not.toMatch(/\bdispatch\b/);
  });
});
