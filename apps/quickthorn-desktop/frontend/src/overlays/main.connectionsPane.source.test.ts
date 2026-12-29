/**
 * RI-3 — Add/Edit from the saved manager must establish the invoking pane
 * before the shared editor opens; otherwise the editor reads a stale/default
 * pane and the attempt targets the wrong (possibly read-only) half.
 *
 * The wiring lives in the shell (`main.tsx`), so this is a source assertion in
 * the same idiom the other polish source tests use.
 */
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");

describe("RI-3 the manager's Add/Edit establishes the invoking pane", () => {
  it("sets the locations pane from the active side before setting the draft", () => {
    for (const handler of ["onAddLocation", "onEditLocation"]) {
      const start = main.indexOf(`${handler}=`);
      expect(start, `${handler} wired on the manager`).toBeGreaterThan(-1);
      const body = main.slice(start, main.indexOf("}}", start));
      const pane = body.indexOf("setLocationsPane(pane ?? resolveLocationsPane())");
      const draft = body.indexOf("setNetworkLocationDraft(");
      expect(pane, `${handler} sets the pane`).toBeGreaterThan(-1);
      expect(draft, `${handler} sets the draft`).toBeGreaterThan(-1);
      expect(pane, `${handler} sets the pane first`).toBeLessThan(draft);
    }
  });
});
