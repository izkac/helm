import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const source = readFileSync(new URL("../e2e/helpers/app.ts", import.meta.url), "utf8");

describe("desktop Playwright store isolation", () => {
  it("pins the connections store beside every other fixture-owned store", () => {
    expect(source).toContain('const connectionsFile = join(fixture.isolation, "connections.toml")');
    expect(source).toContain("QUICKTHORN_CONNECTIONS_FILE: connectionsFile");
  });
});
