/**
 * Deterministic fixture for the visual-reference harness: a real
 * project-shaped listing (the same 16 names as the density-proof experiment)
 * and a backup-shaped listing, with pinned sizes, pinned mtimes and pinned
 * theme/density/icon-size settings. No randomness, no wall-clock input.
 */
import { mkdir, mkdtemp, rm, utimes, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import type { SmokeFixture } from "./fixture.ts";

export interface VisualEntry {
  name: string;
  kind: "dir" | "file";
  /** Declared file size in bytes; 0 for directories. */
  bytes: number;
  /** Pinned mtime, ISO-8601 UTC. */
  mtimeIso: string;
}

export interface VisualReferenceFixture extends SmokeFixture {
  projectDir: string;
  backupDir: string;
  projectEntries: VisualEntry[];
  backupEntries: VisualEntry[];
}

export type VisualTheme = "light" | "dark" | "night-quickthorn";

const PROJECT_MTIME = "2026-09-06T10:00:00.000Z";
const BACKUP_MTIME = "2026-09-05T10:00:00.000Z";

const PROJECT_ENTRIES: ReadonlyArray<Omit<VisualEntry, "mtimeIso">> = [
  { name: "apps", kind: "dir", bytes: 0 },
  { name: "crates", kind: "dir", bytes: 0 },
  { name: "design", kind: "dir", bytes: 0 },
  { name: "docs", kind: "dir", bytes: 0 },
  { name: "openspec", kind: "dir", bytes: 0 },
  { name: "scripts", kind: "dir", bytes: 0 },
  { name: "architecture.pdf", kind: "file", bytes: 48120 },
  { name: "benchmarks.csv", kind: "file", bytes: 8192 },
  { name: "Cargo.lock", kind: "file", bytes: 98304 },
  { name: "Cargo.toml", kind: "file", bytes: 2143 },
  { name: "CHANGELOG.md", kind: "file", bytes: 15302 },
  { name: "LICENSE", kind: "file", bytes: 1069 },
  { name: "preview.png", kind: "file", bytes: 15234 },
  { name: "README.md", kind: "file", bytes: 4021 },
  { name: "release-notes.md", kind: "file", bytes: 6890 },
  { name: "settings.toml", kind: "file", bytes: 512 },
];

const BACKUP_ENTRIES: ReadonlyArray<Omit<VisualEntry, "mtimeIso">> = [
  { name: "archive", kind: "dir", bytes: 0 },
  { name: "daily", kind: "dir", bytes: 0 },
  { name: "checksums.sha256", kind: "file", bytes: 640 },
  { name: "quickthorn-backup-2026-08-30.tar.zst", kind: "file", bytes: 1204224 },
  { name: "quickthorn-backup-2026-09-04.tar.zst", kind: "file", bytes: 1210368 },
  { name: "restore-notes.md", kind: "file", bytes: 2048 },
];

async function materialize(
  dir: string,
  entries: ReadonlyArray<Omit<VisualEntry, "mtimeIso">>,
  mtimeIso: string,
): Promise<VisualEntry[]> {
  await mkdir(dir, { recursive: true });
  const mtime = new Date(mtimeIso);
  const written: VisualEntry[] = [];
  for (const entry of entries) {
    const path = join(dir, entry.name);
    if (entry.kind === "dir") {
      await mkdir(path);
    } else {
      // Deterministic, entry-specific bytes: a repeating pattern derived from
      // the name, so contents differ between entries and across nothing else.
      const seed = Buffer.from(`${entry.name}\n`, "utf8");
      const contents = Buffer.alloc(entry.bytes);
      for (let i = 0; i < entry.bytes; i += 1) contents[i] = seed[i % seed.length]!;
      await writeFile(path, contents);
    }
    await utimes(path, mtime, mtime);
    written.push({ ...entry, mtimeIso });
  }
  return written;
}

export async function createVisualReferenceFixture(options: {
  theme: VisualTheme;
  /** Fixed isolation directory: wiped and recreated, so breadcrumbs (which
   *  carry the absolute path) are byte-stable across runs. Defaults to a
   *  fresh mkdtemp for one-off captures. */
  isolationDir?: string;
}): Promise<VisualReferenceFixture> {
  let isolation: string;
  if (options.isolationDir) {
    await rm(options.isolationDir, { recursive: true, force: true });
    await mkdir(options.isolationDir, { recursive: true });
    isolation = options.isolationDir;
  } else {
    isolation = await mkdtemp(join(tmpdir(), "quickthorn-pw-visual-"));
  }
  const root = join(isolation, "listing");
  const projectDir = join(root, "project");
  const backupDir = join(root, "backup");
  await mkdir(root);

  const projectEntries = await materialize(projectDir, PROJECT_ENTRIES, PROJECT_MTIME);
  const backupEntries = await materialize(backupDir, BACKUP_ENTRIES, BACKUP_MTIME);

  const settingsFile = join(isolation, "settings.toml");
  await writeFile(
    settingsFile,
    "version = 1\n" +
      "[ui]\n" +
      `theme = "${options.theme}"\n` +
      'density = "default"\n' +
      'icon_size = "medium"\n' +
      "first_run_seen = true\n",
    "utf8",
  );

  return {
    root,
    entryNames: ["backup", "project"],
    isolation,
    settingsFile,
    projectDir,
    backupDir,
    projectEntries,
    backupEntries,
  };
}
