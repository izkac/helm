/**
 * Launch the e2e-only GTK drag source (`apps/quickthorn-desktop/examples/e2e_drag_source.rs`)
 * as a foreign X client for native external-drop specs. It offers `paths` as
 * `text/uri-list` and reports what the destination did as JSON lines.
 */
import { spawn } from "node:child_process";
import { access, constants } from "node:fs/promises";

export interface DragSourceEvent {
  event: string;
  [key: string]: unknown;
}

export interface ExternalDragSource {
  pid: number;
  /** Root-window geometry reported once the window was mapped and placed. */
  window: { x: number; y: number; width: number; height: number };
  /** Every line the helper printed so far, in order. */
  events: DragSourceEvent[];
  stop(): Promise<void>;
}

const BUILD_HINT =
  "cargo build -p quickthorn-desktop --release --example e2e_drag_source --target-dir target-e2e";

export async function startExternalDragSource(
  paths: string[],
  geometry: [number, number, number, number],
  timeoutMs = 20_000,
): Promise<ExternalDragSource> {
  const binary = process.env.QUICKTHORN_E2E_DRAG_SOURCE_BIN;
  if (!binary) throw new Error(`QUICKTHORN_E2E_DRAG_SOURCE_BIN must select the e2e_drag_source example (${BUILD_HINT})`);
  if (!process.env.DISPLAY) throw new Error("The external drag source needs an isolated X11 DISPLAY");
  try {
    await access(binary, constants.X_OK);
  } catch {
    throw new Error(`QUICKTHORN_E2E_DRAG_SOURCE_BIN is not an executable file: ${binary} (${BUILD_HINT})`);
  }

  const child = spawn(binary, ["--geometry", geometry.join(","), ...paths], {
    env: { ...process.env, GDK_BACKEND: "x11" },
    stdio: ["ignore", "pipe", "pipe"],
  });
  const events: DragSourceEvent[] = [];
  let stderr = "";
  let pending = "";
  child.stderr?.on("data", (chunk: Buffer) => {
    stderr += chunk.toString("utf8");
  });
  child.stdout?.on("data", (chunk: Buffer) => {
    pending += chunk.toString("utf8");
    for (let end = pending.indexOf("\n"); end >= 0; end = pending.indexOf("\n")) {
      const line = pending.slice(0, end).trim();
      pending = pending.slice(end + 1);
      if (line === "") continue;
      try {
        events.push(JSON.parse(line) as DragSourceEvent);
      } catch {
        events.push({ event: "unparsed", line });
      }
    }
  });

  const stop = async () => {
    if (child.exitCode !== null || child.signalCode !== null) return;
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
  };

  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const ready = events.find(({ event }) => event === "ready");
    if (ready != null && child.pid != null) {
      return {
        pid: child.pid,
        window: {
          x: Number(ready.x),
          y: Number(ready.y),
          width: Number(ready.width),
          height: Number(ready.height),
        },
        events,
        stop,
      };
    }
    if (child.exitCode !== null || child.signalCode !== null) {
      throw new Error(`e2e_drag_source exited (${child.exitCode ?? child.signalCode}): ${stderr.trim()}`);
    }
    if (Date.now() > deadline) {
      await stop();
      throw new Error(`e2e_drag_source never reported ready: ${stderr.trim()}`);
    }
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
}
