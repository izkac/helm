/**
 * Unit tests for the deterministic visual-reference fixture: real project and
 * backup shaped listings with fixed sizes, fixed mtimes and pinned settings.
 */
import { mkdtemp, readdir, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, describe, expect, it } from "vitest";

import { createVisualReferenceFixture, type VisualReferenceFixture } from "./visualFixture.ts";

let fixture: VisualReferenceFixture | undefined;
const cleanupDirs: string[] = [];

afterAll(async () => {
  for (const dir of cleanupDirs) await rm(dir, { recursive: true, force: true });
});

describe("createVisualReferenceFixture", () => {
  it("creates the 16-entry project listing and the backup listing on disk", async () => {
    fixture = await createVisualReferenceFixture({ theme: "light" });
    cleanupDirs.push(fixture.isolation);

    const projectNames = await readdir(fixture.projectDir);
    const backupNames = await readdir(fixture.backupDir);
    expect(projectNames.sort()).toEqual([...fixture.projectEntries.map((e) => e.name)].sort());
    expect(backupNames.sort()).toEqual([...fixture.backupEntries.map((e) => e.name)].sort());
    // Discriminating shape: the reference project listing has exactly 16
    // entries (6 directories, 10 files); the backup listing is smaller.
    expect(fixture.projectEntries).toHaveLength(16);
    expect(fixture.projectEntries.filter((e) => e.kind === "dir")).toHaveLength(6);
    expect(fixture.backupEntries.length).toBeGreaterThanOrEqual(4);
  });

  it("writes every file with its declared size and a fixed mtime", async () => {
    if (!fixture) throw new Error("fixture missing");
    for (const [dir, entries] of [
      [fixture.projectDir, fixture.projectEntries],
      [fixture.backupDir, fixture.backupEntries],
    ] as const) {
      for (const entry of entries) {
        const info = await stat(join(dir, entry.name));
        expect(info.isDirectory()).toBe(entry.kind === "dir");
        if (entry.kind === "file") {
          expect(info.size, `${entry.name} size`).toBe(entry.bytes);
        }
        expect(
          info.mtime.toISOString(),
          `${entry.name} mtime must be the pinned fixture time`,
        ).toBe(entry.mtimeIso);
      }
    }
    // Mtimes must vary between the two listings so a comparison that pinned
    // only one timestamp could not pass for both.
    const projectTimes = new Set(fixture.projectEntries.map((e) => e.mtimeIso));
    const backupTimes = new Set(fixture.backupEntries.map((e) => e.mtimeIso));
    expect(projectTimes.size).toBe(1);
    expect(backupTimes.size).toBe(1);
    expect([...projectTimes][0]).not.toBe([...backupTimes][0]);
  });

  it("pins theme, density and icon size in the settings file", async () => {
    if (!fixture) throw new Error("fixture missing");
    const settings = await readFile(fixture.settingsFile, "utf8");
    expect(settings).toContain('theme = "light"');
    expect(settings).toContain('density = "default"');
    expect(settings).toContain('icon_size = "medium"');
    expect(settings).toContain("first_run_seen = true");
  });

  it("honours the requested theme", async () => {
    const night = await createVisualReferenceFixture({ theme: "night-quickthorn" });
    cleanupDirs.push(night.isolation);
    expect(await readFile(night.settingsFile, "utf8")).toContain('theme = "night-quickthorn"');
  });

  it("produces byte-identical listings across two creations", async () => {
    const again = await createVisualReferenceFixture({ theme: "light" });
    cleanupDirs.push(again.isolation);
    if (!fixture) throw new Error("fixture missing");
    for (const entry of fixture.projectEntries) {
      if (entry.kind !== "file") continue;
      const [first, second] = await Promise.all([
        readFile(join(fixture.projectDir, entry.name)),
        readFile(join(again.projectDir, entry.name)),
      ]);
      expect(second.equals(first), `${entry.name} must be reproducible`).toBe(true);
    }
  });

  it("reuses a fixed isolation dir when one is given, wiping stale contents", async () => {
    const fixed = join(await mkdtemp(join(tmpdir(), "quickthorn-pw-visual-fixed-parent-")), "isolation");
    cleanupDirs.push(fixed);
    const first = await createVisualReferenceFixture({ theme: "light", isolationDir: fixed });
    await writeFile(join(fixed, "stale-marker"), "stale", "utf8");
    const second = await createVisualReferenceFixture({ theme: "light", isolationDir: fixed });
    expect(second.isolation).toBe(fixed);
    expect(second.root).toBe(first.root);
    await expect(stat(join(fixed, "stale-marker"))).rejects.toThrow();
  });
});
