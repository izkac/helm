import { beforeEach, describe, expect, it, vi } from "vitest";

import type { ConfigDiagnostics } from "../api";

const configDiagnosticsMock = vi.fn();
vi.mock("../api", () => ({
  configDiagnostics: (...args: unknown[]) => configDiagnosticsMock(...args),
}));

const {
  CONFIG_STORE_IDS,
  configProblems,
  loadConfigDiagnostics,
  statusbarConfigProblems,
} = await import("./diagnostics");

/** Every store healthy — the baseline each test breaks exactly one field of. */
function healthy(): ConfigDiagnostics {
  return {
    queueError: null,
    settingsError: null,
    sessionError: null,
    connectionsError: null,
    keymapError: null,
    hotlistError: null,
    discoveryError: null,
  };
}

beforeEach(() => {
  configDiagnosticsMock.mockReset();
});

describe("configProblems", () => {
  it("reports nothing when every store loaded cleanly", () => {
    // The spec's "a healthy start reports no reason" scenario: no empty
    // "Errors:" box, so the caller must get an empty list, not four rows
    // with blank reasons.
    expect(configProblems(healthy())).toEqual([]);
  });

  it("reports nothing before the diagnostics have been read", () => {
    expect(configProblems(null)).toEqual([]);
  });

  it("makes every startup diagnostic reachable with the shell's own reason verbatim", () => {
    // Every diagnostic is broken with a *distinct* reason, so a mapping
    // that dropped a store, or crossed two of them, fails with a wrong value
    // rather than passing on a shared string.
    const diagnostics: ConfigDiagnostics & { suggestionsError: string; recentFoldersError: string } = {
      queueError: "cannot create /tmp/quickthorn-queue: permission denied",
      settingsError: "settings file `/cfg/settings.toml` could not be parsed: expected `=`",
      sessionError: "session file `/cfg/session.toml` declares unsupported version 99",
      connectionsError: "Saved connection \"Vault\" could not reconnect: authentication failed",
      keymapError: "keymap file `/cfg/keymap.toml` could not be parsed: unknown chord",
      hotlistError: "hotlist file `/cfg/hotlist.toml` could not be parsed: expected `]`",
      suggestionsError: "folder suggestions cleanup still pending: /cfg/folder-suggestions.toml",
      recentFoldersError: "Recovered corrupt recent folders; backup: /cfg/recent-folders.corrupt.toml",
      discoveryError: "cannot spawn discovery worker: resource unavailable",
    };

    const problems = configProblems(diagnostics);

    expect(problems.map((problem) => problem.id)).toEqual([...CONFIG_STORE_IDS]);
    expect(problems.map((problem) => problem.reason)).toEqual([
      diagnostics.queueError,
      diagnostics.settingsError,
      diagnostics.sessionError,
      diagnostics.connectionsError,
      diagnostics.keymapError,
      diagnostics.hotlistError,
      diagnostics.suggestionsError,
      diagnostics.recentFoldersError,
      diagnostics.discoveryError,
    ]);
    for (const problem of problems) {
      expect(problem.label.length).toBeGreaterThan(0);
    }
  });

  it("reports only the store that actually failed", () => {
    const problems = configProblems({
      ...healthy(),
      settingsError: "settings file `/cfg/settings.toml` could not be parsed: expected `=`",
    });

    expect(problems).toHaveLength(1);
    expect(problems[0]!.id).toBe("settings");
    // The text is core's/the shell's own reason, not a composed "config
    // failed" — it must still name the file and the problem.
    expect(problems[0]!.reason).toContain("/cfg/settings.toml");
    expect(problems[0]!.reason).toContain("expected `=`");
  });
});

describe("statusbarConfigProblems", () => {
  it("leaves queue and connections to their dedicated statusbar surfaces", () => {
    const diagnostics: ConfigDiagnostics = {
      queueError: "cannot create /tmp/quickthorn-queue: permission denied",
      settingsError: "settings file could not be parsed",
      sessionError: "session file is corrupt",
      connectionsError: "remote session restore failed",
      keymapError: "keymap file could not be parsed",
      hotlistError: "hotlist file could not be parsed",
      discoveryError: "cannot spawn discovery worker",
    };

    const shown = statusbarConfigProblems(diagnostics);

    // Discriminating: the queue reason is genuinely present in the input, so
    // an implementation that forwarded everything fails here — and the other
    // other diagnostics must survive, so one that filtered too hard fails too.
    expect(shown.map((problem) => problem.id)).toEqual([
      "settings",
      "session",
      "keymap",
      "hotlist",
      "discovery",
    ]);
    expect(configProblems(diagnostics).map((p) => p.id)).toContain("queue");
    expect(configProblems(diagnostics).map((p) => p.id)).toContain("connections");
  });

  it("shows nothing on a healthy start", () => {
    expect(statusbarConfigProblems(healthy())).toEqual([]);
  });
});

describe("loadConfigDiagnostics", () => {
  it("reads the shell's own `config_diagnostics` command", async () => {
    const diagnostics = { ...healthy(), keymapError: "boom" };
    configDiagnosticsMock.mockResolvedValueOnce(diagnostics);

    await expect(loadConfigDiagnostics()).resolves.toEqual(diagnostics);
    expect(configDiagnosticsMock).toHaveBeenCalledTimes(1);
  });
});
