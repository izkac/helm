/**
 * Start / stop an e2e-featured quickthorn-desktop against a fixture directory.
 */
import { spawn, type ChildProcess } from "node:child_process";
import { access, constants, mkdir, unlink, writeFile } from "node:fs/promises";
import { delimiter, join } from "node:path";
import { fileURLToPath } from "node:url";

import { createSmokeFixture, type SmokeFixture } from "./fixture.ts";
import { QUICKTHORN_PLAYWRIGHT_SOCKET, waitForSocket } from "./socket.ts";
import {registerNativeInputProcess, releaseNativeDragInput} from "./nativeInput.ts";

const REPO_ROOT = fileURLToPath(new URL("../../../../../", import.meta.url));

export interface RunningDesktop {
  process: ChildProcess;
  fixture: SmokeFixture;
  binary: string;
}

function candidateBinaries(): string[] {
  const envBin = process.env.QUICKTHORN_DESKTOP_BIN;
  const out: string[] = [];
  if (envBin) out.push(envBin);
  out.push(
    join(REPO_ROOT, "target/release/quickthorn-desktop"),
    join(REPO_ROOT, "target/debug/quickthorn-desktop"),
  );
  return out;
}

async function resolveBinary(): Promise<string> {
  const selected = process.env.QUICKTHORN_DESKTOP_BIN;
  if (selected) {
    try {
      await access(selected, constants.X_OK);
      return selected;
    } catch {
      throw new Error(`QUICKTHORN_DESKTOP_BIN is not an executable file: ${selected}`);
    }
  }
  for (const path of candidateBinaries()) {
    try {
      await access(path, constants.X_OK);
      return path;
    } catch {
      // try next
    }
  }
  throw new Error(
    "quickthorn-desktop binary not found. Build with:\n" +
      "  cargo build -p quickthorn-desktop --features e2e-testing --release\n" +
      "Or set QUICKTHORN_DESKTOP_BIN to an e2e-featured binary.",
  );
}

async function removeStaleSocket(): Promise<void> {
  try {
    await unlink(QUICKTHORN_PLAYWRIGHT_SOCKET);
  } catch {
    // absent is fine
  }
}

/**
 * Launch quickthorn-desktop on a fresh fixture, isolated from the developer's
 * queue/session/settings, and wait for the Playwright control socket.
 */
export async function startDesktop(
  timeoutMs = 45_000,
): Promise<RunningDesktop> {
  const fixture = await createSmokeFixture();
  return startDesktopWithFixture(fixture, timeoutMs);
}

/**
 * Launch quickthorn-desktop with an existing fixture. This is intentionally a start
 * seam, not a restart helper: callers own the old process lifecycle explicitly.
 */
export async function startDesktopWithFixture(
  fixture: SmokeFixture,
  timeoutMs = 45_000,
  environment: NodeJS.ProcessEnv = {},
): Promise<RunningDesktop> {
  const binary = await resolveBinary();
  await removeStaleSocket();

  const sessionFile = join(fixture.isolation, "session.toml");
  const settingsFile = fixture.settingsFile;
  // Pinned for the same reason as the settings file: without it the shell
  // composes its key bindings from the developer's or CI machine's real
  // ~/.local/share/quickthorn/keymap.toml. The file need not exist — a missing
  // override file is an empty override document.
  const keymapFile = join(fixture.isolation, "keymap.toml");
  const hotlistFile = join(fixture.isolation, "hotlist.toml");
  // Saved find searches (and their recent-history sibling) stay in the
  // fixture too: a save from the Saved page must never land in the real
  // ~/.local/share/quickthorn/saved-searches.json.
  const savedSearchesFile = join(fixture.isolation, "saved-searches.json");
  const connectionsFile = join(fixture.isolation, "connections.toml");
  const queueDir = join(fixture.isolation, "queue");
  // "Open" actions hand the file to this stand-in, which does nothing. The
  // real default program can take seconds to appear, and then takes the
  // keyboard away from whichever test runs next. Tests that check what was
  // opened put their own recorder on PATH through `environment`.
  const openerDir = join(fixture.isolation, "opener");
  await mkdir(openerDir, { recursive: true });
  await writeFile(join(openerDir, "xdg-open"), "#!/bin/sh\nexit 0\n", { mode: 0o755 });

  const env: NodeJS.ProcessEnv = {
    ...process.env,
    PATH: `${openerDir}${delimiter}${process.env.PATH ?? ""}`,
    // A new fixture opens both panes on its launch root; reusing the fixture
    // intentionally restores this same isolated session store.
    QUICKTHORN_SESSION_FILE: sessionFile,
    QUICKTHORN_SETTINGS_FILE: settingsFile,
    QUICKTHORN_KEYMAP_FILE: keymapFile,
    QUICKTHORN_HOTLIST_FILE: hotlistFile,
    QUICKTHORN_SAVED_SEARCHES_FILE: savedSearchesFile,
    QUICKTHORN_CONNECTIONS_FILE: connectionsFile,
    QUICKTHORN_QUEUE_DIR: queueDir,
  };
  // Never inherit autorun acceptance while under Playwright.
  delete env.QUICKTHORN_UI_AUTORUN;
  // This private seam exists only in e2e-featured binaries. Only the pane-
  // capacity fixture owns a gate, so every other desktop run starts normally.
  delete env.QUICKTHORN_E2E_PANE_CAPACITY_GATE;
  if (fixture.capacityHydrationGate) {
    env.QUICKTHORN_E2E_PANE_CAPACITY_GATE = fixture.capacityHydrationGate;
  }
  Object.assign(env, environment);

  const child = spawn(binary, [fixture.root], {
    env,
    stdio: ["ignore", "pipe", "pipe"],
  });

  const stderrChunks: Buffer[] = [];
  child.stderr?.on("data", (chunk: Buffer) => {
    stderrChunks.push(chunk);
  });

  let exitedEarly: {
    code: number | null;
    signal: NodeJS.Signals | null;
  } | null = null;
  child.once("exit", (code, signal) => {
    exitedEarly = { code, signal };
  });

  try {
    await waitForSocket(QUICKTHORN_PLAYWRIGHT_SOCKET, timeoutMs);
  } catch (err) {
    await stopDesktop(child);
    const stderr = Buffer.concat(stderrChunks).toString("utf8").trim();
    const early = exitedEarly
      ? ` Process exited early (code=${exitedEarly.code}, signal=${exitedEarly.signal}).`
      : "";
    throw new Error(
      `${err instanceof Error ? err.message : String(err)}.${early}` +
        (stderr ? `\nquickthorn-desktop stderr:\n${stderr}` : ""),
    );
  }

  if (exitedEarly) {
    await stopDesktop(child);
    throw new Error(
      `quickthorn-desktop exited before attach (code=${exitedEarly.code}, signal=${exitedEarly.signal})`,
    );
  }

  registerNativeInputProcess(child.pid);
  return { process: child, fixture, binary };
}

export async function stopDesktop(child: ChildProcess): Promise<void> {
  await releaseNativeDragInput().catch(() => undefined);
  registerNativeInputProcess(undefined);
  if (child.killed || child.exitCode !== null) {
    await removeStaleSocket();
    return;
  }
  await new Promise<void>((resolve) => {
    const force = setTimeout(() => {
      child.kill("SIGKILL");
      resolve();
    }, 5_000);
    child.once("exit", () => {
      clearTimeout(force);
      resolve();
    });
    child.kill("SIGTERM");
  });
  await removeStaleSocket();
}
