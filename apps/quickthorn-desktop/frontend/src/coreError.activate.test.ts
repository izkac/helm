import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { CoreError } from "./coreError";

const main = readFileSync(new URL("./main.tsx", import.meta.url), "utf8");

function activateRowFromMouseSource(): string {
  const start = main.indexOf("async function activateRowFromMouse");
  expect(start).toBeGreaterThanOrEqual(0);
  const next = main.indexOf("\n  async function ", start + 1);
  return main.slice(start, next);
}

describe("file.activate failures use the shared CoreError message surface", () => {
  it("formats reason and action onto one Error message", () => {
    const reason = "cannot execute `/tmp/run.bat`: Windows script files are not executed here";
    const action = "use View or Copy, or open the file with its association";
    const err = new CoreError({
      kind: "ExecutableUnsupported",
      reason,
      target: "/tmp/run.bat",
      action,
    });
    expect(err.message).toBe(`${reason} — ${action}`);
    expect(err.message).toContain(reason);
    expect(err.message).toContain(action);
  });

  it("row activation catch reports that Error message through setMessage", () => {
    const source = activateRowFromMouseSource();
    expect(source).toContain('execute("file.activate"');
    expect(source).toContain("setMessage(err instanceof Error ? err.message : String(err))");
    expect(source).not.toMatch(/toast|showDialog|window\.alert/);
  });
});
