import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { access, mkdir, mkdtemp, readFile, readdir, realpath, rm, rmdir, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, dirname, isAbsolute, join } from "node:path";
import { promisify } from "node:util";

const runFile = promisify(execFile);
const prefix = "quickthorn-managed-folders-";
const created = "2000-01-01T00:00:00Z";
export const keepDays = 2;
export const keepUntil = new Date(Date.parse(created) + keepDays * 86_400_000);

export async function binaryFrom(variable) {
  const input = process.env[variable];
  assert(input && isAbsolute(input), `Set ${variable} to the absolute path of the freshly built executable`);
  const binary = await realpath(input);
  assert((await stat(binary)).isFile(), `${variable} must name an executable file`);
  return binary;
}

export async function exists(path) {
  try {
    await access(path);
    return true;
  } catch (error) {
    if (error.code === "ENOENT") return false;
    throw error;
  }
}

export function nativePath(path) {
  return path.startsWith("\\\\?\\UNC\\") ? "\\\\" + path.slice(8) : path.replace(/^\\\\\?\\/, "");
}

export async function managedFixture(cli) {
  const temp = await realpath(tmpdir());
  const isolation = await mkdtemp(join(temp, prefix));
  async function cleanup() {
    const target = await realpath(isolation);
    assert.equal(dirname(target), temp, "The fixture must remain inside the system temp directory");
    assert(basename(target).startsWith(prefix), "Refusing to remove a directory without the fixture prefix");
    await rm(target, { recursive: true, maxRetries: 5, retryDelay: 100 });
  }
  try {
    const start = join(isolation, "panes");
    const root = join(isolation, "test-runs");
    const profile = join(isolation, "profile");
    const config = join(profile, "quickthorn");
    const configFiles = [join(config, "managed.toml"), join(config, "managed.local.toml")];
    const startMarker = "panes-ready.txt";
    await Promise.all([mkdir(start), mkdir(root), mkdir(join(config, "queue"), { recursive: true })]);
    await writeFile(join(start, startMarker), "Initial pane\n");

    async function folder(name, marker, payload) {
      const path = join(root, name);
      await mkdir(path);
      await writeFile(join(path, marker), payload);
      const note = JSON.stringify({ schema: "quickthorn.lease/v1", kind: "tmp", created, producer: "native-acceptance", path: await realpath(path) });
      await writeFile(join(path, ".quickthorn-lease.json"), note);
      return { name, path, marker, payload, bytes: Buffer.byteLength(payload) + Buffer.byteLength(note) };
    }

    const move = await folder("alpha-expired", "open-this-marker.txt", "Opened and restored from a real queue job.\n");
    const keep = await folder("beta-keep", "pinned-marker.txt", "Pinned by the keyboard journey.\n");
    const settings = join(isolation, "settings.toml");
    await writeFile(settings, 'version = 1\n[ui]\ntheme = "dark"\nfirst_run_seen = true\n');
    const env = {
      ...process.env,
      LOCALAPPDATA: profile,
      QUICKTHORN_SETTINGS_FILE: settings,
      QUICKTHORN_KEYMAP_FILE: join(isolation, "keymap.toml"),
      QUICKTHORN_SESSION_FILE: join(isolation, "session.toml"),
      QUICKTHORN_QUEUE_DIR: join(config, "queue"),
      QUICKTHORN_HOTLIST_FILE: join(isolation, "hotlist.toml"),
      QUICKTHORN_CONNECTIONS_FILE: join(isolation, "connections.toml"),
      QUICKTHORN_SAVED_SEARCHES_FILE: join(isolation, "saved-searches.json"),
      QUICKTHORN_FOLDER_SUGGESTIONS_FILE: join(isolation, "folder-suggestions.toml"),
      QUICKTHORN_SFTP_KNOWN_HOSTS: join(isolation, "known-hosts"),
      WEBVIEW2_USER_DATA_FOLDER: join(isolation, "webview"),
    };
    for (const key of ["QUICKTHORN_UI_AUTORUN", "QUICKTHORN_E2E_PANE_CAPACITY_GATE", "QUICKTHORN_E2E_LIST_STALL_PATH"]) delete env[key];

    async function readManaged(...args) {
      const { stdout } = await runFile(cli, ["managed", "--json", "--config-dir", config, ...args], { env, windowsHide: true, timeout: 15_000 });
      return JSON.parse(stdout);
    }

    async function noConfigYet() {
      assert.deepEqual(await Promise.all(configFiles.map(exists)), [false, false], "Preview must leave both config files absent");
      assert.equal(await exists(join(root, ".quickthorn-quarantine")), false, "Preview must not prepare a quarantine directory");
    }

    async function originalFiles() {
      for (const { path, marker, payload } of [move, keep]) {
        assert.equal(await readFile(join(path, marker), "utf8"), payload);
      }
      const entries = (await readdir(root)).filter(name => name !== ".quickthorn-quarantine").sort();
      assert.deepEqual(entries, [move.name, keep.name]);
    }

    async function savedReport() {
      const { effective } = await readManaged("config", "show");
      assert.equal(effective.roots.length, 1);
      const location = effective.roots[0];
      assert.deepEqual(
        [location.id, location.kind, location.retainDays, location.mode, nativePath(location.path)],
        [basename(root), "tmp", keepDays, "observe", root],
      );
      const report = await readManaged("report", "--root", location.id);
      const folders = report.roots[0].folders;
      assert.deepEqual(folders.map(row => basename(nativePath(row.path))).sort(), [move.name, keep.name]);
      for (const folder of folders) {
        if (folder.pins.includes("user")) assert.equal(folder.retainUntil, null);
        else assert.equal(Date.parse(folder.retainUntil), keepUntil.getTime());
      }
      return folders;
    }

    async function assertPinned() {
      const folders = await savedReport();
      const pinned = folders.filter(row => row.pins.includes("user"));
      assert.deepEqual(pinned.map(row => basename(nativePath(row.path))), [keep.name]);
    }

    async function quarantineReceipt() {
      const quarantine = join(root, ".quickthorn-quarantine");
      if (!(await exists(quarantine))) return;
      const files = [];
      for (const entry of await readdir(quarantine, { withFileTypes: true })) {
        if (!entry.isDirectory()) continue;
        const date = join(quarantine, entry.name);
        const receipts = (await readdir(date)).filter(name => name.endsWith(".receipt.json"));
        files.push(...receipts.map(name => join(date, name)));
      }
      if (!files.length) return;
      assert.equal(files.length, 1, "Only the unpinned folder should have a quarantine receipt");
      const receipt = JSON.parse(await readFile(files[0], "utf8"));
      const destination = nativePath(receipt.destination);
      assert.equal(nativePath(receipt.original), move.path);
      assert.equal(dirname(destination), dirname(files[0]));
      assert.equal(receipt.bytes, move.bytes);
      assert.equal(await readFile(join(destination, move.marker), "utf8"), move.payload);
      assert.equal(await readFile(join(keep.path, keep.marker), "utf8"), keep.payload);
      assert.equal(await exists(move.path), false);
      return destination;
    }

    return {
      start, startMarker, root, move, keep, env, cleanup, noConfigYet, originalFiles, savedReport, assertPinned, quarantineReceipt,
      addLegacyLocation: () => readManaged("config", "add-location", basename(root), "--mode", "observe", "--path", root, "--kind", "tmp", "--retain-days", String(keepDays)),
      storageStatus: () => readManaged("protect", "status"),
      async addMissingLocations() {
        for (const id of ["watch-one", "watch-two"]) {
          const folder = join(isolation, id);
          await mkdir(folder);
          await readManaged("config", "add-root", id, "--mode", "observe", "--path", folder);
          await rmdir(folder);
        }
      },
      effectiveSettings: async () => (await readManaged("config", "show")).effective,
      configBytes: () => Promise.all(configFiles.map(file => readFile(file))),
    };
  } catch (error) {
    await cleanup();
    throw error;
  }
}
