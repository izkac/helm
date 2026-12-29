import { readFileSync } from "node:fs";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { isInstrumented, resetInstrumentation } from "./instrument";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

const { enableInstrumentationForAutorun } = await import("./acceptance");

const main = readFileSync(new URL("./main.tsx", import.meta.url), "utf8");
const BOOT_MARKER = "const root = document.getElementById";
const boot = main.slice(main.indexOf(BOOT_MARKER));
const app = main.slice(0, main.indexOf(BOOT_MARKER));

beforeEach(() => {
  resetInstrumentation();
  invokeMock.mockReset();
});

describe("acceptance instrumentation is decided before the first render", () => {
  it("turns collection on when the shell asked for a measured run", async () => {
    invokeMock.mockResolvedValue(true);
    expect(isInstrumented()).toBe(false);
    await expect(enableInstrumentationForAutorun()).resolves.toBe(true);
    expect(isInstrumented()).toBe(true);
  });

  it("leaves an ordinary interactive window uninstrumented", async () => {
    invokeMock.mockResolvedValue(false);
    await expect(enableInstrumentationForAutorun()).resolves.toBe(false);
    expect(isInstrumented()).toBe(false);
  });

  it("treats an unanswered autorun query as an ordinary window", async () => {
    invokeMock.mockRejectedValue(new Error("no such command"));
    await expect(enableInstrumentationForAutorun()).resolves.toBe(false);
    expect(isInstrumented()).toBe(false);
  });

  // `registerPanel` discards every call made while collection is off, and
  // panels register at mount. Enabling from the autorun query's callback —
  // after the panes have mounted — measured a window with no registered
  // panel: zero rows, zero frames, and an autorun the shell judged failed.
  it("boot enables it before `render`, not from a post-mount callback", () => {
    // The call, not the prose: boot's comments name `render()` too.
    const renderCall = boot.indexOf("\n  render(");
    expect(renderCall).toBeGreaterThan(0);
    expect(boot).toContain("enableInstrumentationForAutorun()");
    expect(boot.indexOf("enableInstrumentationForAutorun()")).toBeLessThan(renderCall);
    expect(app).not.toContain("enableInstrumentation(");
  });
});
