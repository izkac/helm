// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import type { GitRevisionRef } from "../generated/api";
import { filterRevisionRefs } from "./GitRevisionOverlay";

const SAMPLE_REFS: GitRevisionRef[] = [
  { kind: "branch", name: "main", oid: "aaaa1111bbbb2222cccc3333dddd4444eeee5555", short_oid: "aaaa1111", summary: "latest work" },
  { kind: "tag", name: "v1.0", oid: "1111aaaa2222bbbb3333cccc4444dddd5555eeee", short_oid: "1111aaaa", summary: "release 1" },
  { kind: "commit", name: "99998888", oid: "9999888877776666555544443333222211110000", short_oid: "99998888", summary: "fix parser" },
];

describe("filterRevisionRefs", () => {
  it("returns all refs when filter is blank", () => {
    expect(filterRevisionRefs(SAMPLE_REFS, "   ")).toHaveLength(3);
  });

  it("filters by ref name, short oid, full oid prefix, or summary", () => {
    expect(filterRevisionRefs(SAMPLE_REFS, "v1").map((r) => r.name)).toEqual(["v1.0"]);
    expect(filterRevisionRefs(SAMPLE_REFS, "aaaa1111").map((r) => r.name)).toEqual(["main"]);
    expect(filterRevisionRefs(SAMPLE_REFS, "parser").map((r) => r.name)).toEqual(["99998888"]);
    expect(filterRevisionRefs(SAMPLE_REFS, "HEAD~5")).toEqual([]);
  });
});
