import {execFile} from "node:child_process";
import {promisify} from "node:util";
import {fileURLToPath} from "node:url";
const run = promisify(execFile);
let pid: number | undefined;
let dragging = false;
export function registerNativeInputProcess(value: number | undefined): void { pid = value; }
export async function nativeKeyInput(input: {
  key: string;
  altKey?: boolean;
  shiftKey?: boolean;
  ctrlKey?: boolean;
}): Promise<void> {
  await nativeDragInput({phase: "key", ...input});
}

/** Real XTest wheel ticks (X11 button 4/5) at a point in the fixture window. */
export async function nativeWheelInput(input: {
  target: [number, number];
  direction: "up" | "down";
  ticks?: number;
  scale?: number;
}): Promise<void> {
  await nativeDragInput({phase: "wheel", ...input});
}

/**
 * Press inside a foreign X client's window (the e2e-only `e2e_drag_source`
 * example, found by its PID) at `source` in its own pixels, carry the drag
 * into the Quickthorn fixture window at `target`, and keep the button down. Finish
 * with the `over`/`drop`/`end` phases, exactly like an in-app `begin`.
 */
export async function nativeExternalDragInput(input: {
  sourcePid: number;
  source: [number, number];
  target: [number, number];
  scale: number;
  shiftKey?: boolean;
  ctrlKey?: boolean;
}): Promise<void> {
  await nativeDragInput({phase: "external", ...input});
}

export interface NativeDwellReceipt { requestedMs: number; elapsedMs: number }
export async function nativeDragInput(input: Record<string, unknown>): Promise<NativeDwellReceipt | undefined> {
  if (process.platform !== "linux" || !process.env.DISPLAY || pid == null)
    throw new Error("Native drag tests require the running Linux/X11 Quickthorn fixture and DISPLAY");
  if (input.phase === "begin" || input.phase === "external") dragging = true;
  const result = await run("/usr/bin/python3", [fileURLToPath(new URL("./nativePointer.py", import.meta.url)), JSON.stringify({pid, ...input})]);
  if (input.phase === "drop" || input.phase === "end") dragging = false;
  return input.phase === "dwell" ? JSON.parse(result.stdout) as NativeDwellReceipt : undefined;
}
export async function releaseNativeDragInput(): Promise<void> {
  if (dragging) await nativeDragInput({phase: "end"});
}
