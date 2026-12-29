import { describe, expect, it } from "vitest";
import { startingOperation, trackStarting } from "./starting";

function deferred() {
  let resolve!: () => void;
  let reject!: (err: Error) => void;
  const promise = new Promise<void>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe("trackStarting — the band's cue before a file op's job exists", () => {
  it("shows the cue at once and clears it when core answers", async () => {
    const work = deferred();
    const tracked = trackStarting("file.move", work.promise);
    expect(startingOperation()).toBe("Starting move…");
    work.resolve();
    await tracked;
    expect(startingOperation()).toBeNull();
  });

  it("clears on failure too", async () => {
    const work = deferred();
    const tracked = trackStarting("file.trash", work.promise);
    expect(startingOperation()).toBe("Starting delete…");
    work.reject(new Error("refused"));
    await expect(tracked).rejects.toThrow("refused");
    expect(startingOperation()).toBeNull();
  });

  it("stays up until every overlapping submit settles", async () => {
    const first = deferred();
    const second = deferred();
    const a = trackStarting("file.copy", first.promise);
    const b = trackStarting("file.move", second.promise);
    first.resolve();
    await a;
    expect(startingOperation()).toBe("Starting move…");
    second.resolve();
    await b;
    expect(startingOperation()).toBeNull();
  });

  it("ignores commands that are not file operations", () => {
    void trackStarting("cursor.down", Promise.resolve());
    expect(startingOperation()).toBeNull();
  });
});
