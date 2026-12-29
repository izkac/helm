import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const readRepoFile = (path: string) =>
  readFileSync(new URL(`../../../../${path}`, import.meta.url), "utf8");

describe("Command Dock documentation", () => {
  it("explains private commands and recovery from history storage failures", () => {
    const dock = readRepoFile("docs/user-guide.md").split(/^## Command Dock\s*$/m)[1]?.split(/^## /m)[0] ?? "";

    expect(dock).toContain("leading space");
    expect(dock).toContain("cmdline_history.json");
    expect(dock).toMatch(/reopen.*history/i);
    expect(dock).toMatch(/closing.*window/i);
  });

  it("records the preset binding and the terminal focus chord", () => {
    const migration = readRepoFile("docs/tc-migration.md");
    const architecture = readRepoFile("docs/ARCHITECTURE.md");

    expect(migration).toMatch(/Ctrl\+P[^\n]*vanilla-tc[^\n]*[Ii]nsert/);
    expect(migration).toMatch(/Ctrl\+O[^\n]*[Tt]erminal/);
    expect(architecture).toMatch(/Ctrl\+P[^\n]*vanilla-tc[^\n]*cmdline\.insert_dir/);
  });

  it("shows shell resolution in each app's environment example", () => {
    for (const app of ["quickthorn-cli", "quickthorn-desktop", "quickthorn-tui"]) {
      const example = readRepoFile(`apps/${app}/.env.example`);
      expect(example).toContain("[tools] shell");
      expect(example).toMatch(/^# QUICKTHORN_SHELL=/m);
    }

    const settings = readRepoFile("crates/quickthorn-core/settings.toml.example");
    expect(settings).toMatch(/^command_dock = true$/m);
    expect(settings).toMatch(/^shell = ""$/m);
  });
});
