import { describe, expect, it, vi } from "vitest";

vi.mock("../api", () => ({ configDiagnostics: vi.fn() }));
const { configProblems, statusbarConfigProblems } = await import("./diagnostics");

describe("folder suggestions diagnostics", () => {
  it.each([
    "Recovered corrupt suggestions; backup: C:/fixture/custom.corrupt.toml",
    "Folder suggestions are inactive: a newer version wrote this file",
    "Folder suggestions are inactive: corrupt file backup failed",
    "Folder suggestions deletion pending: C:/fixture/custom.toml",
  ])("forwards the shell reason verbatim: %s", (reason) => {
    const diagnostics = {
      queueError: null,
      settingsError: null,
      sessionError: null,
      connectionsError: null,
      keymapError: null,
      hotlistError: null,
      discoveryError: null,
      suggestionsError: reason,
    };
    const problem = { id: "suggestions", label: "Folder suggestions", reason };
    expect(configProblems(diagnostics)).toEqual([problem]);
    expect(statusbarConfigProblems(diagnostics)).toEqual([problem]);
  });
});
