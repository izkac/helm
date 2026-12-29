/**
 * The settings footer tells the truth about in-flight writes: quiet state is
 * the highest-issued generation's outcome, never a stale older result.
 * These tests pin `SettingsSaveTracker` and appearance idle copy before
 * `settingsStatus.ts` exists (workspace-settings-redesign).
 */
import { describe, expect, it, vi } from "vitest";

import { SETTINGS_SECTIONS } from "./settings";
import { FOOTER_IDLE_COPY, SettingsSaveTracker, type SettingsSaveState } from "./settingsStatus";

/** A promise whose resolution this test controls — copied from
 *  `setting-controls.test.ts`, so we can observe `saving` while a write is
 *  still in flight. */
function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

/** Let every already-resolved microtask run. */
function flush(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

describe("SettingsSaveTracker", () => {
  it("is saving with the in-flight count while writes have not settled", async () => {
    const onChange = vi.fn();
    const tracker = new SettingsSaveTracker(onChange);
    const first = deferred<string>();
    const second = deferred<string>();
    const trackFirst = tracker.track(() => first.promise);
    const trackSecond = tracker.track(() => second.promise);

    const p1 = trackFirst();
    expect(tracker.state()).toEqual({ kind: "saving", pending: 1 });
    expect(onChange).toHaveBeenCalledWith({ kind: "saving", pending: 1 });

    const p2 = trackSecond();
    expect(tracker.state()).toEqual({ kind: "saving", pending: 2 });
    expect(onChange).toHaveBeenCalledWith({ kind: "saving", pending: 2 });

    first.resolve("one");
    await p1;
    await flush();
    expect(tracker.state()).toEqual({ kind: "saving", pending: 1 });

    second.resolve("two");
    await p2;
    await flush();
    expect(tracker.state()).toEqual({ kind: "idle" });
  });

  it("settles idle when an older refusal is followed by a newer success", async () => {
    const tracker = new SettingsSaveTracker(() => {});
    const older = deferred<void>();
    const newer = deferred<void>();
    const wrapOlder = tracker.track(() => older.promise);
    const wrapNewer = tracker.track(() => newer.promise);
    const pOlder = wrapOlder();
    const pNewer = wrapNewer();

    older.reject(new Error("stale-refusal"));
    await pOlder.then(
      () => {
        throw new Error("older write should reject");
      },
      () => {},
    );
    await flush();
    expect(tracker.state()).toEqual({ kind: "saving", pending: 1 });

    newer.resolve();
    await pNewer;
    await flush();
    expect(tracker.state()).toEqual({ kind: "idle" });
  });

  it("settles error with the newer refusal when an older success completes first", async () => {
    const tracker = new SettingsSaveTracker(() => {});
    const older = deferred<void>();
    const newer = deferred<void>();
    const wrapOlder = tracker.track(() => older.promise);
    const wrapNewer = tracker.track(() => newer.promise);
    const pOlder = wrapOlder();
    const pNewer = wrapNewer();

    older.resolve();
    await pOlder;
    await flush();
    expect(tracker.state()).toEqual({ kind: "saving", pending: 1 });

    const newerErr = new Error("newest-refusal");
    newer.reject(newerErr);
    await pNewer.then(
      () => {
        throw new Error("newer write should reject");
      },
      () => {},
    );
    await flush();
    expect(tracker.state()).toEqual({ kind: "error", reason: "newest-refusal" });
  });

  it("resolves with the original value and rejects with the original error", async () => {
    const tracker = new SettingsSaveTracker(() => {});
    const ok = deferred<{ stored: string }>();
    const wrappedOk = tracker.track(() => ok.promise);
    const okResult = wrappedOk();
    const stored = { stored: "from-write" };
    ok.resolve(stored);
    await expect(okResult).resolves.toBe(stored);

    const fail = deferred<never>();
    const wrappedFail = tracker.track(() => fail.promise);
    const failResult = wrappedFail();
    const original = new Error("typed-failure");
    fail.reject(original);
    await expect(failResult).rejects.toBe(original);
  });

  it("calls onChange on each transition", async () => {
    const seen: SettingsSaveState[] = [];
    const tracker = new SettingsSaveTracker((state) => {
      seen.push(state.kind === "saving" ? { kind: "saving", pending: state.pending } : { ...state });
    });
    const write = deferred<"done">();
    const wrapped = tracker.track(() => write.promise);
    const pending = wrapped();
    write.resolve("done");
    await pending;
    await flush();
    expect(seen).toEqual([
      { kind: "saving", pending: 1 },
      { kind: "idle" },
    ]);
  });
});

describe("SettingsSaveTracker.settled", () => {
  it("resolves immediately when nothing is in flight", async () => {
    const tracker = new SettingsSaveTracker(() => undefined);
    await expect(tracker.settled()).resolves.toBeUndefined();
  });

  it("waits for an in-flight write rather than letting the caller leave early", async () => {
    const tracker = new SettingsSaveTracker(() => undefined);
    const write = deferred<"done">();
    const pending = tracker.track(() => write.promise)();
    let left = false;
    const leaving = tracker.settled().then(() => {
      left = true;
    });
    await flush();
    expect(left).toBe(false);

    write.resolve("done");
    await pending;
    await leaving;
    expect(left).toBe(true);
    expect(tracker.state()).toEqual({ kind: "idle" });
  });

  it("releases the waiter on a failed write, leaving the error visible", async () => {
    const tracker = new SettingsSaveTracker(() => undefined);
    const write = deferred<"done">();
    const pending = tracker.track(() => write.promise)();
    const leaving = tracker.settled();
    write.reject(new Error("store refused"));
    await expect(pending).rejects.toThrow("store refused");
    await expect(leaving).resolves.toBeUndefined();
    expect(tracker.state()).toEqual({ kind: "error", reason: "store refused" });
  });
});
describe("FOOTER_IDLE_COPY", () => {
  it("has exactly the SETTINGS_SECTIONS ids, and appearance uses the approved sentence", () => {
    const sectionIds = SETTINGS_SECTIONS.map((section) => section.id);
    expect(new Set(Object.keys(FOOTER_IDLE_COPY))).toEqual(new Set(sectionIds));
    expect(Object.keys(FOOTER_IDLE_COPY)).toHaveLength(sectionIds.length);
    expect(FOOTER_IDLE_COPY.appearance).toBe(
      "Use Apply icons for icon sets. Other changes apply immediately.",
    );
  });
});
