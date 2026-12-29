/** Supplemental registration guard; rendered dispatch is proved by the DOM suite. */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");

describe("KF18 shell conflict presentation registration", () => {
  it("mounts the tested production wiring with the real queue and focused observation", () => {
    expect(main).toContain('import { QueueConflictCard } from "./queue/QueueConflictCard";');
    expect(main).toMatch(/<QueueConflictCard\s+job=\{archiveJobPrompt\(\) \? null : focusedConflictJob\(\)\}\s+queue=\{queue\}\s*\/>/);
    expect(main).not.toMatch(/<ConflictCard\b/);
  });
});
