import { describe, expect, it, vi } from "vitest";

import { CoreCommandGateway } from "../coreCommandGateway";
import { ClipboardController, isClipboardCommand } from "./controller";

const source = {
  source_id: 21,
  pane: "left" as const,
  tab: 2,
  generation: 8,
  fallback_index: null,
};
const destination = { pane: "right" as const, tab: 3, path: "/destination" };

/**
 * Discriminating fixture: every entry's `name`, `path` and `os_path` differ,
 * and one entry has no `os_path` at all. Copying the wrong field — or routing
 * Copy Names down the native-file branch — produces different text, or no
 * text at all, instead of quietly passing.
 */
const entries = [
  { name: "a b'c.txt", path: "/source/a b'c.txt", os_path: "/mnt/src/a b'c.txt" },
  { name: "naïve — $2.md", path: "/source/naïve — $2.md", os_path: null },
];
const exported = { ...source, directory: "/source", entries };

function harness() {
  // Captures now go through `Command::Execute`, which answers with the chosen
  // set core resolved; imports still answer with the queued job.
  const send = vi.fn(async (command: unknown) =>
    "Execute" in (command as object) ? { FileExport: exported } : { JobQueued: 4 },
  );
  const gateway = new CoreCommandGateway(send);
  const native = {
    write: vi.fn(async () => {}),
    read: vi.fn(async () => ({ Offer: { lease: 1, files: { paths: [], cut: false } } })),
    finish: vi.fn(async () => {}),
    clear: vi.fn(async () => {}),
    reconcile: vi.fn(async () => false),
  };
  const message = vi.fn();
  const controller = new ClipboardController({
    gateway,
    native,
    message,
    accepted: vi.fn(),
  });
  return { controller, native, message, send };
}

describe("Copy Names desktop clipboard route", () => {
  it("is a clipboard command so the shell never routes it as an overlay command", () => {
    expect(isClipboardCommand("file.copy_names")).toBe(true);
  });

  it("writes the exact captured names as text and asks for no native paths", async () => {
    const h = harness();

    await h.controller.run("file.copy_names", source, destination);

    // Through the command, like every other clipboard capture: a text export
    // is a clipboard write too, and core has to learn that it replaced
    // whatever offer was there — otherwise stale pending-cut rows stay lit.
    // `require_native` is core's own decision from the id; it is not sent.
    expect(h.send).toHaveBeenCalledWith({
      Execute: { id: "file.copy_names", args: { fallback_index: source.fallback_index } },
    });
    // That one command and nothing else: a text export is not a read plus a
    // command, and it queues nothing.
    expect(h.send).toHaveBeenCalledTimes(1);
    expect(h.native.write).toHaveBeenCalledWith({
      Text: entries.map((entry) => entry.name).join("\n"),
    });
    expect(h.native.write).not.toHaveBeenCalledWith(
      expect.objectContaining({ Files: expect.anything() }),
    );
    expect(h.message).toHaveBeenLastCalledWith("Copied to clipboard.");
  });

  it("keeps Copy Path on OS paths, so the two exports cannot be the same text", async () => {
    const h = harness();

    await h.controller.run("file.copy_path", source, destination);

    expect(h.send).toHaveBeenCalledWith({
      Execute: { id: "file.copy_path", args: { fallback_index: source.fallback_index } },
    });
    const expectedPaths = entries.map((entry) => entry.os_path ?? entry.path).join("\n");
    const expectedNames = entries.map((entry) => entry.name).join("\n");
    expect(expectedPaths).not.toBe(expectedNames);
    expect(h.native.write).toHaveBeenCalledWith({ Text: expectedPaths });
  });
});
