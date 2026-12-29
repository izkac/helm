/**
 * Bounded wait for the Playwright ↔ WebKitGTK control socket.
 *
 * Fail closed with a clear message — never hang forever (task 3.3).
 */
import { access, constants } from "node:fs/promises";

export const QUICKTHORN_PLAYWRIGHT_SOCKET = "/tmp/quickthorn-playwright.sock";

const DEFAULT_TIMEOUT_MS = 45_000;
const POLL_MS = 200;

export async function waitForSocket(
  socketPath: string = QUICKTHORN_PLAYWRIGHT_SOCKET,
  timeoutMs: number = DEFAULT_TIMEOUT_MS,
): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      await access(socketPath, constants.F_OK);
      return;
    } catch {
      await new Promise((r) => setTimeout(r, POLL_MS));
    }
  }
  throw new Error(
    `Playwright bridge socket did not appear within ${timeoutMs}ms: ${socketPath}. ` +
      `Is quickthorn-desktop built with --features e2e-testing and still running?`,
  );
}
