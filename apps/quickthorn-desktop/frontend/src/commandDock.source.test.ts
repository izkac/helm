// The shell integration must use the live pane and mount the dock between chrome rows.
import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

const shell = readFileSync(new URL("./main.tsx", import.meta.url), "utf8");

it("5.1 mounts the command dock in chrome order and routes entry receipts", () => {
  expect(Boolean(shell.match(/<ActivityRow[\s\S]*?<CommandDock[\s\S]*?<footer class="statusbar"/))).toBe(true);
  expect(shell.includes("dock.handleEntry")).toBe(true);
});

it("5.2 routes command run invalidations to the dock", () => {
  expect(shell.includes("onCmdlineRunUpdated(dockRuns.onRunUpdated)")).toBe(true);
});

it("5.3 boots the dock with persisted visibility", () => {
  expect(shell.includes("initialCommandDock={settings?.ui.command_dock ?? true}")).toBe(true);
});
