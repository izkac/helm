import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import { phosphorPaths } from "../icons/phosphor";

const source = readFileSync(
  new URL(
    "../../../../../design/identity/icons/phosphor/arrow-clockwise.svg",
    import.meta.url,
  ),
  "utf8",
);
const generator = readFileSync(
  new URL("../../scripts/vendor-phosphor-icons.mjs", import.meta.url),
  "utf8",
);

describe("vendored pane refresh icon", () => {
  it("is generated from the recorded regular Phosphor source", () => {
    const sourcePath = source.match(/<path d="([^"]+)"/)?.[1];
    expect(sourcePath).toBeDefined();
    expect(phosphorPaths.arrowClockwise).toBe(sourcePath);
    expect(generator).toContain('arrowClockwise: "arrow-clockwise.svg"');
  });
});
