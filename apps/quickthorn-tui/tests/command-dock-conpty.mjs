// Drive a fresh quickthorn-tui.exe in a Windows ConPTY, with isolated stores.
// Set QUICKTHORN_NODE_PTY_MODULE to an installed node-pty package directory when
// the package is outside Node's normal lookup paths.
import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import assert from "node:assert/strict";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const require = createRequire(import.meta.url);
const [exePath, receiptPath] = process.argv.slice(2);
const cols = 110;
const rows = 26;
const ctrlO = "\x0f";
const ctrlP = "\x10";
const esc = "\x1b";
const enter = "\r";
const ctrlC = "\x03";
const f3 = "\x1bOR";
const altF8 = "\x1b[19;3~";
const panesReady = (s) => s.includes("left-marker.txt") && s.includes("Ctrl+O Command Dock");

function loadModules() {
  assert.equal(process.platform, "win32", "Native Windows ConPTY is required");
  assert(exePath && receiptPath, "Usage: node command-dock-conpty.mjs QUICKTHORN_TUI_EXE EVIDENCE_DIR");
  const ptyLocation = process.env.QUICKTHORN_NODE_PTY_MODULE;
  const xtermOverride = process.env.QUICKTHORN_XTERM_HEADLESS_MODULE;
  const xtermLocation = xtermOverride ? resolve(xtermOverride) :
    ptyLocation ? join(dirname(resolve(ptyLocation)), "@xterm", "headless") : "@xterm/headless";
  try {
    return {
      pty: require(ptyLocation ? resolve(ptyLocation) : "node-pty"),
      Terminal: require(xtermLocation).Terminal,
    };
  } catch (error) {
    throw new Error("ConPTY journey unavailable. Set QUICKTHORN_NODE_PTY_MODULE and QUICKTHORN_XTERM_HEADLESS_MODULE to installed modules.", { cause: error });
  }
}

async function nativeJourney(name, root, shell, action) {
  const { pty, Terminal } = loadModules();
  const evidence = resolve(receiptPath);
  await mkdir(evidence, { recursive: true });
  const dir = join(root, name);
  await mkdir(dir);
  const stores = join(dir, "stores");
  const cwd = join(dir, "workspace");
  await mkdir(stores);
  await mkdir(join(cwd, "right-dock-folder"), { recursive: true });
  const left = join(cwd, "left-dock-folder");
  await mkdir(left);
  await writeFile(join(left, "left-marker.txt"), "");
  const right = join(cwd, "right-dock-folder");
  await writeFile(join(right, "right-marker.txt"), "");
  await writeFile(join(right, "alpha.txt"), "");
  await writeFile(join(right, "alpine.txt"), "");
  await writeFile(join(right, "attach-input.cmd"),
    '@echo off\r\nset /p "answer=child-9d6c-reply:"\r\nif defined answer echo accepted>interactive-result.txt\r\n');
  await writeFile(join(right, "attach-exit.cmd"), "@echo child-392a-exit\r\n@exit /b 3\r\n");
  await writeFile(join(right, "long-output.cmd"), "@echo " + "x".repeat(155) + "long-line-end\r\n");
  const env = {
    ...process.env,
    QUICKTHORN_SHELL: shell,
    QUICKTHORN_QUEUE_DIR: join(stores, "queue"),
    QUICKTHORN_SETTINGS_FILE: join(stores, "settings.toml"),
    QUICKTHORN_KEYMAP_FILE: join(stores, "keymap.toml"),
    QUICKTHORN_HOTLIST_FILE: join(stores, "hotlist.toml"),
    QUICKTHORN_CONNECTIONS_FILE: join(stores, "connections.toml"),
    QUICKTHORN_SAVED_SEARCHES_FILE: join(stores, "saved-searches.json"),
    QUICKTHORN_FOLDER_SUGGESTIONS_FILE: join(stores, "folder-suggestions.toml"),
    QUICKTHORN_SFTP_KNOWN_HOSTS: join(stores, "known_hosts"),
  };
  const screen = new Terminal({ cols, rows, allowProposedApi: true });
  const term = pty.spawn(resolve(exePath), [left], { cols, rows, cwd, env, useConpty: true });
  const raw = [];
  let exit;
  let painted = Promise.resolve();
  const data = term.onData((chunk) => {
    raw.push(chunk);
    // Write directly to xterm's queue. In particular, preserve alternate
    // screen transitions and erase sequences in the Windows console stream.
    painted = new Promise((done) => screen.write(chunk, done));
  });
  const status = term.onExit((event) => { exit = event; });

  const text = () => Array.from({ length: rows }, (_, y) =>
    screen.buffer.active.getLine(screen.buffer.active.viewportY + y)?.translateToString(true) ?? ""
  ).join("\n");
  async function waitFor(label, ready) {
    for (let i = 0; i < 600; i += 1) {
      await painted;
      if (ready(text())) {
        const frame = painted;
        await delay(125);
        if (painted === frame && ready(text())) return;
      }
      if (exit) throw new Error(label + ": exited " + JSON.stringify(exit) + "\n" + text());
      await delay(50);
    }
    throw new Error(label + ": timeout\n" + text());
  }
  async function capture(label) {
    await painted;
    const rendered = text();
    const buffer = screen.buffer.active;
    const cells = {
      cols, rows, screen: buffer.type, cursor: [buffer.cursorX, buffer.cursorY],
      lines: rendered.split("\n"),
      reverseVideoRows: Array.from({ length: rows }, (_, y) => y).filter((y) => {
        const line = buffer.getLine(buffer.viewportY + y);
        return line && Array.from({ length: cols }, (_, x) => line.getCell(x)?.isInverse()).some(Boolean);
      }),
    };
    await Promise.all([
      writeFile(join(evidence, name + "-" + label + ".txt"), rendered + "\n"),
      writeFile(join(evidence, name + "-" + label + ".cells.json"), JSON.stringify(cells, null, 2) + "\n"),
    ]);
  }
  function send(input) {
    term.write(input);
  }
  async function focus() {
    send(ctrlO);
    await waitFor("Ctrl+O entered dock", (s) => s.includes("Esc  Pane"));
  }
  async function sendLine(line) {
    send(line);
    await waitFor("typed dock line", (s) => s.includes(line.slice(-25)));
  }
  async function runAttached() {
    send(esc);
    await waitFor("left dock editor before opening Commands", panesReady);
    send(ctrlP);
    await waitFor("opened Commands", (s) => s.includes("Commands"));
    send("cmdline.run_in_terminal");
    await waitFor("found attached command", (s) => s.includes("cmdline.run_in_terminal"));
    send(enter);
  }
  try {
    await waitFor("both file panes", panesReady);
    await action({ capture, waitFor, send, focus, sendLine, runAttached, cwd });
    send("q");
    for (let i = 0; i < 100 && !exit; i += 1) await delay(30);
    assert.equal(exit?.exitCode, 0, "Quickthorn quit through its pane shortcut");
  } finally {
    if (!exit) {
      term.kill();
      for (let i = 0; i < 200 && !exit; i += 1) await delay(30);
    }
    data.dispose();
    status.dispose();
    screen.dispose();
    await writeFile(join(evidence, name + ".ansi"), raw.join(""));
  }
}

async function main() {
  loadModules();
  const root = await mkdtemp(join(tmpdir(), "quickthorn-dock-"));
  const shell = join(process.env.SystemRoot, "System32", "cmd.exe");
  try {
    await nativeJourney("dock", root, shell, async ({ capture, waitFor, send, focus, sendLine, runAttached, cwd }) => {
      send("\t");
      await focus();
      await sendLine("cd ../right-dock-folder");
      send(enter);
      await waitFor("right pane navigated", (s) => panesReady(s) && s.includes("right-marker.txt"));
      await capture("panes-before");
      await focus();
      await sendLine("echo hello");
      await waitFor("native prompt and separator", (s) => /[A-Z]:\\.*\\right-dock-folder> echo hello/.test(s));
      await capture("draft");
      send(enter);
      await waitFor("captured output and exit", (s) =>
        s.includes("Command Output") && s.includes("Exited 0") && s.split("\n").some((line) => line.trim() === "hello"));
      await capture("output");
      send(esc);
      await waitFor("Esc restored panes", (s) =>
        s.includes("left-marker.txt") && s.includes("right-marker.txt") &&
        s.includes("right-dock-folder>") && panesReady(s));
      await capture("panes-after");
      await focus();
      await waitFor("last output shortcut advertised", (s) => s.includes("F3  Output"));
      send(f3);
      await waitFor("F3 replayed captured output", (s) => s.includes("Command Output") && s.split("\n").some((line) => line.trim() === "hello"));
      send(esc);
      await waitFor("returned to pane", panesReady);
      send(altF8);
      await waitFor("Alt+F8 picker", (s) => s.includes("Enter  Recall") && s.includes("echo hello"));
      await capture("history");
      send(enter);
      await waitFor("Enter selected history without running", (s) => s.includes("right-dock-folder> echo hello") && s.includes("Enter  Run"));
      await capture("history-recalled");
      send(enter);
      await waitFor("second Enter ran recalled command", (s) => s.includes("Command Output") && s.includes("Exited 0"));
      send(esc);
      await waitFor("returned to pane", panesReady);
      await focus();
      await sendLine("echo al");
      send("\t");
      await waitFor("first candidate in draft", (s) => s.includes('echo "alpha.txt"'));
      send("\t");
      await waitFor("second candidate in draft", (s) => s.includes('echo "alpine.txt"'));
      send(enter);
      await waitFor("completed command ran", (s) => s.includes("Command Output") && s.includes("Exited 0"));
      send(esc);
      await waitFor("returned to pane", panesReady);
      await focus();
      await sendLine(".\\long-output.cmd");
      send(enter);
      await waitFor("long output", (s) => s.includes("Exited 0") && s.includes("Left/Right  Pan") && !s.includes("long-line-end"));
      send("\x1b[C\x1b[C");
      await waitFor("panning revealed end of output", (s) => s.split("\n").some((line) => /^x+long-line-end$/.test(line.trim())));
      await capture("long-output");
      send(esc);
      await waitFor("returned to pane", panesReady);
      await focus();
      await sendLine("ping -n 45 127.0.0.1");
      send(enter);
      await waitFor("captured run active", (s) => s.includes("Running") && s.includes("Ctrl+C/F8  Stop"));
      send(esc);
      await waitFor("browsing during captured run", (s) => panesReady(s) && s.includes("cmd | Running"));
      await focus();
      await waitFor("running output shortcut advertised", (s) => s.includes("F3  Output (Running)"));
      send(f3);
      await waitFor("reopened active run", (s) => s.includes("Command Output") && s.includes("Running"));
      send(ctrlC);
      await waitFor("Ctrl+C stopped captured run", (s) => s.includes("Stopped") && !s.includes("Ctrl+C/F8"));
      await capture("captured-stopped");
      send(esc);
      await waitFor("returned to pane", panesReady);
      await focus();
      await sendLine(".\\attach-input.cmd");
      await runAttached();
      await waitFor("attached child receives a real terminal", (s) =>
        s.includes("child-9d6c-reply:") && !s.includes("left-marker.txt") && !s.includes("Commands"));
      await capture("attached-input");
      send("reply\r");
      await waitFor("attached success restored panes", (s) =>
        s.includes("interactive-result.txt") && s.includes("Attached command exited 0") && !s.includes("child-9d6c-reply:"));
      assert.match(await readFile(join(cwd, "right-dock-folder", "interactive-result.txt"), "utf8"), /^accepted/);
      await capture("attached-return");
      await focus();
      await sendLine(".\\attach-exit.cmd");
      await runAttached();
      await waitFor("actual nonzero exit waits for Enter", (s) =>
        s.includes("child-392a-exit") && s.includes("Exited 3. Press Enter to return to Quickthorn."));
      await capture("attached-exit-3");
      send(enter);
      await waitFor("nonzero footer and restored panes", (s) =>
        s.includes("left-marker.txt") && s.includes("right-dock-folder>") && s.includes("Attached command exited 3"));
      await capture("attached-exit-3-return");
      await focus();
      await sendLine("ping -n 45 127.0.0.1");
      await runAttached();
      await waitFor("interrupt fixture running", (s) => s.includes("Pinging 127.0.0.1") && !s.includes("left-marker.txt"));
      send(ctrlC);
      await waitFor("Ctrl+C stopped child and restored Quickthorn", (s) =>
        s.includes("left-marker.txt") && s.includes("right-dock-folder>") && s.includes("Interrupted") && !s.includes("127.0.0.1"));
      await capture("attached-interrupted");
      await focus();
      await sendLine("cd ..");
      send(enter);
      await waitFor("returned to pane on the right", (s) => !s.includes("right-marker.txt") && !s.includes("Esc  Pane"));
    });

    const badShell = join(root, "unlaunchable", "cmd.exe");
    await mkdir(dirname(badShell));
    await writeFile(badShell, "not a Windows executable");
    await nativeJourney("failed-launch", root, badShell, async ({ capture, waitFor, send, focus, sendLine, runAttached }) => {
      await focus();
      await sendLine("echo never-started");
      await runAttached();
      const launchError = "Shell launch failed";
      const invalidExecutable = /os error (193|216)\b/i;
      await waitFor("failed launch restored TUI and reported the error", (s) =>
        s.includes(launchError) && invalidExecutable.test(s) && s.includes("Esc  Pane") && s.includes("left-marker.txt"));
      await capture("restore");
      const restored = await readFile(join(receiptPath, "failed-launch-restore.txt"), "utf8");
      assert.match(restored, /Esc  Pane.*Shell launch failed: OS error (193|216): \S+/);
      send(esc);
      await waitFor("Esc returned to working panes", (s) => panesReady(s) && !s.includes(launchError));
      await focus();
      send(enter);
      await waitFor("captured launch failure includes its OS reason", (s) =>
        s.includes("Failed to start") && invalidExecutable.test(s.replaceAll("\n", "")));
      await capture("captured-failure");
      const failure = (await readFile(join(receiptPath, "failed-launch-captured-failure.txt"), "utf8")).replaceAll("\n", "");
      assert.equal([...failure.matchAll(/check \[tools\] shell or QUICKTHORN_SHELL/gi)].length, 1);
      send(esc);
      await waitFor("captured failure returns to panes", panesReady);
    });
    assert.match(await readFile(join(receiptPath, "dock-attached-exit-3-return.txt"), "utf8"), /Last capture: Stopped/);
    const binary = resolve(exePath);
    const hash = createHash("sha256");
    for await (const chunk of createReadStream(binary)) hash.update(chunk);
    await writeFile(join(resolve(receiptPath), "result.json"), JSON.stringify({
      transport: "Windows ConPTY", binary, sha256: hash.digest("hex"),
      capturedHello: true, returnedToRightPane: true,
      reopenedOutput: true, capturedCtrlCStop: true, longOutputPanning: true,
      historyRecallBeforeExecution: true, argumentCompletionCycle: true,
      interactiveInput: true, cwdSideEffect: true, attachedExitCode: 3,
      restoredAfterCtrlC: true, restoredAfterLaunchFailure: true, capturedLaunchFailureReason: true,
    }, null, 2) + "\n");
    console.log("Native ConPTY Command Dock journey passed");
  } finally {
    await rm(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  }
}

main().then(() => process.exit(0), (error) => {
  console.error(error);
  process.exit(1);
});
