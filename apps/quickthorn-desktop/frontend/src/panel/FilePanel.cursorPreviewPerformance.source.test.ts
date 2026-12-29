import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const source = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");

describe("FilePanel cursor preview render cost", () => {
  it("keeps stable row objects outside the input-rate cursor signal", () => {
    expect(source).toContain(
      "const positioned = createMemo(() => placeRows(rows(), held()?.offset ?? 0, null));",
    );
    expect(source).toContain("<Index each={positioned()}>");
    expect(source).toContain('"row--cursor": displayedCursorIndex() === entry().index');
    expect(source).not.toContain("<Index each={placed()}>");
  });
});
