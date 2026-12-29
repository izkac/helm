import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

/**
 * `pane-mouse-actions` 3.4, refuted claim KF1 (End left the last row 23px below
 * the viewport). A bounded window publish must not rebuild the sort header: the
 * rebuild made WebKit lay the pane out once without the header's content and
 * clamp the listing's scrollTop. `sortHeaders.reuse.test.ts` covers the
 * comparison by value; vitest cannot mount the panel under `environment:
 * "node"`, so the wiring is pinned by source.
 */
const compact = (text: string) => text.replace(/\s+/g, "");
const source = compact(readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8"));

describe("FilePanel sort header reuse", () => {
  it("memoizes header models so an unchanged sort keeps the rendered buttons", () => {
    const memo = source.match(/constheaders=createMemo\((.*?)\{equals:sameSortHeaders\}\);/)?.[1] ?? "";
    expect(memo, "headers must be a memo compared with sameSortHeaders, not a plain accessor").not.toBe("");
    expect(memo).toContain("paneSortHeaders(snapshot)");
    expect(source).toContain(compact("<For each={headers()}>"));
  });
});
