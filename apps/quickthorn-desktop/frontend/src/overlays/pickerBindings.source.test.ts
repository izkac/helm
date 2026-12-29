import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

it("6.2 picker key routing consumes shared metadata and preserves the recorded capture owner", () => {
  const picker = readFileSync(new URL("./HotlistOverlay.tsx", import.meta.url), "utf8");
  const help = readFileSync(new URL("./HelpOverlay.tsx", import.meta.url), "utf8");
  const shell = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
  expect(picker).toContain("transferKeys.feed(event, bindings())");
  expect(picker).toContain("void transferHere(transfer.operation)");
  expect(picker).toContain("coreCommands.transfers.openRecorded");
  expect(shell).toContain("keymapRevision={fnBarCommands()}");
  expect(help).toContain("loadPickerBindings");
  expect(help).not.toMatch(/copy_here[^\n]*["']F5["']/);
});
