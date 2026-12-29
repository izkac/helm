import { describe, expect, it, vi } from "vitest";

import type { OpenAttempt, Query, QueryResult, SmbMountAssistance } from "../generated/api";
import {
  awaitSmbOpenOutcome,
  clearUnclaimedSmbOpens,
  copySmbMountCommand,
  createSmbMountActionGate,
  createSmbMountAssistanceController,
  openSmbMountAssistance,
  unclaimedSmbOpenCount,
  MAX_UNCLAIMED_OPENS,
  OPEN_POLL_FAST_MS,
  OPEN_POLL_FAST_WINDOW_MS,
  OPEN_POLL_SLOW_MS,
  UNCLAIMED_OPEN_TTL_MS,
} from "./smbMount";

function attempt(
  host: string,
  share: string,
  pane: "left" | "right",
  tab: number,
  error?: string,
): OpenAttempt {
  return { host, share, pane, tab, navigated: error == null, ...(error == null ? {} : { error }) };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((accept, refuse) => {
    resolve = accept;
    reject = refuse;
  });
  return { promise, reject, resolve };
}

const plan = (share: string): SmbMountAssistance => ({
  command: `gio mount 'smb://nas.local/${share}'`,
  os: "linux",
  url: `smb://nas.local/${share}`,
});

describe("SMB mount assistance controller", () => {
  it("queries only after a non-empty share and preserves the complete plan state", async () => {
    const query = vi.fn<(request: Query) => Promise<QueryResult>>()
      .mockResolvedValue({ SmbMountAssistance: plan("Team%20Files") });
    const controller = createSmbMountAssistanceController("nas.local", query);

    await controller.preview();
    expect(query).not.toHaveBeenCalled();
    expect(controller.snapshot()).toMatchObject({
      error: "Enter a share name to preview assistance.",
      host: "nas.local",
      plan: null,
      share: "",
      status: "error",
    });

    controller.setShare("Team Files");
    await controller.preview();

    expect(query).toHaveBeenCalledWith({
      SmbMountAssistance: { host: "nas.local", share: "Team Files" },
    });
    expect(controller.snapshot()).toEqual({
      error: null,
      host: "nas.local",
      plan: plan("Team%20Files"),
      share: "Team Files",
      status: "ready",
    });
  });

  it("lets only the newest preview response update the visible plan", async () => {
    const older = deferred<QueryResult>();
    const newer = deferred<QueryResult>();
    const query = vi.fn<(request: Query) => Promise<QueryResult>>()
      .mockReturnValueOnce(older.promise)
      .mockReturnValueOnce(newer.promise);
    const controller = createSmbMountAssistanceController("nas.local", query);

    controller.setShare("Old");
    const oldRequest = controller.preview();
    controller.setShare("Current");
    const currentRequest = controller.preview();
    newer.resolve({ SmbMountAssistance: plan("Current") });
    await currentRequest;
    older.resolve({ SmbMountAssistance: plan("Old") });
    await oldRequest;

    expect(controller.snapshot()).toEqual({
      error: null,
      host: "nas.local",
      plan: plan("Current"),
      share: "Current",
      status: "ready",
    });
  });

  it("keeps host and share visible when the current preview fails", async () => {
    const query = vi.fn<(request: Query) => Promise<QueryResult>>()
      .mockRejectedValue(new Error("share was refused"));
    const controller = createSmbMountAssistanceController("nas.local", query);
    controller.setShare("Private");

    await controller.preview();

    expect(controller.snapshot()).toEqual({
      error: "share was refused",
      host: "nas.local",
      plan: null,
      share: "Private",
      status: "error",
    });
  });
});

describe("SMB mount assistance actions", () => {
  it("copies the exact core-owned command text", async () => {
    const writeText = vi.fn<(text: string) => Promise<void>>().mockResolvedValue();
    const command = "gio mount 'smb://nas.local/Team%20Files'";

    await copySmbMountCommand(command, writeText);

    expect(writeText).toHaveBeenCalledOnce();
    expect(writeText).toHaveBeenCalledWith(command);
  });

  it("opens through the registered host/share-only command", async () => {
    const execute = vi.fn<(id: string, args?: Record<string, unknown>) => Promise<unknown>>()
      .mockResolvedValue(null);

    await openSmbMountAssistance("nas.local", "Team Files", execute);

    expect(execute).toHaveBeenCalledWith("locations.open_smb_assist", {
      host: "nas.local",
      share: "Team Files",
    });
    expect(execute.mock.calls.flat()).not.toContain("smb://nas.local/Team%20Files");
  });

  it("drops an old success after the share changes and allows the new action", async () => {
    const older = deferred<void>();
    const gate = createSmbMountActionGate();
    gate.setShare("Old");

    const pending = gate.run("copy", () => older.promise, "Old copied.");
    expect(gate.snapshot()).toMatchObject({ busyAction: "copy", share: "Old" });
    gate.setShare("Current");
    older.resolve();
    await pending;

    expect(gate.snapshot()).toEqual({
      announcement: "",
      busyAction: null,
      error: null,
      share: "Current",
    });
    await gate.run("copy", async () => undefined, "Current copied.");
    expect(gate.snapshot()).toEqual({
      announcement: "Current copied.",
      busyAction: null,
      error: null,
      share: "Current",
    });
  });

  it("drops an old failure after the share changes and reports a current failure", async () => {
    const older = deferred<void>();
    const gate = createSmbMountActionGate();
    gate.setShare("Old");

    const pending = gate.run("open", () => older.promise, "Old opened.");
    gate.setShare("Current");
    older.reject(new Error("old open refused"));
    await pending;

    expect(gate.snapshot()).toEqual({
      announcement: "",
      busyAction: null,
      error: null,
      share: "Current",
    });
    await gate.run("open", async () => {
      throw new Error("current open refused");
    }, "Current opened.");
    expect(gate.snapshot()).toEqual({
      announcement: "",
      busyAction: null,
      error: "current open refused",
      share: "Current",
    });
  });
});

describe("awaiting an off-lock SMB open", () => {
  it("claims only the attempt from the pane that asked", async () => {
    clearUnclaimedSmbOpens();
    const other = attempt("nas.local", "Public", "right", 7, "an older refusal");
    const mine = attempt("nas.local", "Public", "left", 9);
    const read = vi.fn<() => Promise<OpenAttempt[]>>().mockResolvedValue([other, mine]);

    const claimed = await awaitSmbOpenOutcome("nas.local", "Public", read, async () => {}, {
      pane: "left",
    });

    expect(claimed).toEqual(mine);
    expect(unclaimedSmbOpenCount()).toBe(1);
    clearUnclaimedSmbOpens();
  });

  it("drops an unclaimed attempt that has aged out instead of reporting it later", async () => {
    clearUnclaimedSmbOpens();
    let clock = 0;
    const now = () => clock;
    const wait = async (ms: number) => {
      clock += ms;
    };
    const stale = attempt("nas.local", "Public", "left", 1, "a refusal nobody claimed");
    // A waiter for a different share buffers the refusal and then gives up.
    await expect(
      awaitSmbOpenOutcome(
        "nas.local",
        "Other",
        vi.fn<() => Promise<OpenAttempt[]>>()
          .mockResolvedValueOnce([stale])
          .mockResolvedValue([]),
        wait,
        { budgetMs: OPEN_POLL_FAST_MS * 4, now },
      ),
    ).rejects.toThrow("did not answer");
    expect(unclaimedSmbOpenCount()).toBe(1);

    clock += UNCLAIMED_OPEN_TTL_MS + 1;
    const fresh = attempt("nas.local", "Public", "left", 2);
    const claimed = await awaitSmbOpenOutcome(
      "nas.local",
      "Public",
      vi.fn<() => Promise<OpenAttempt[]>>().mockResolvedValue([fresh]),
      wait,
      { pane: "left", now },
    );

    expect(claimed).toEqual(fresh);
    clearUnclaimedSmbOpens();
  });

  it("bounds the unclaimed buffer by count", async () => {
    clearUnclaimedSmbOpens();
    const overflow = Array.from({ length: MAX_UNCLAIMED_OPENS + 5 }, (_, index) =>
      attempt("nas.local", `Share${index}`, "left", index, "unclaimed"),
    );
    const wanted = attempt("nas.local", "Wanted", "left", 99);
    const read = vi.fn<() => Promise<OpenAttempt[]>>().mockResolvedValue([...overflow, wanted]);

    await awaitSmbOpenOutcome("nas.local", "Wanted", read, async () => {}, { pane: "left" });

    expect(unclaimedSmbOpenCount()).toBeLessThanOrEqual(MAX_UNCLAIMED_OPENS);
    clearUnclaimedSmbOpens();
  });

  it("backs off after the first seconds and still honours the total budget", async () => {
    clearUnclaimedSmbOpens();
    const delays: number[] = [];
    let clock = 0;
    const wait = async (ms: number) => {
      delays.push(ms);
      clock += ms;
    };
    const budgetMs = 30_000;

    await expect(
      awaitSmbOpenOutcome(
        "nas.local",
        "Public",
        vi.fn<() => Promise<OpenAttempt[]>>().mockResolvedValue([]),
        wait,
        { budgetMs, now: () => clock },
      ),
    ).rejects.toThrow("did not answer");

    const fast = delays.filter((ms) => ms === OPEN_POLL_FAST_MS).length;
    expect(fast).toBe(OPEN_POLL_FAST_WINDOW_MS / OPEN_POLL_FAST_MS);
    expect(delays.at(-1)).toBe(OPEN_POLL_SLOW_MS);
    expect(delays.reduce((total, ms) => total + ms, 0)).toBeLessThanOrEqual(budgetMs);
    clearUnclaimedSmbOpens();
  });
});
