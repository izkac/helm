/**
 * Task 5.6 — exact-mount Disconnect.
 *
 * Core is the authority: it refuses a mount an active job is using (naming the
 * operation and the tabs it would disturb) and an OS mount it cannot detach
 * (naming the platform's own reason). These helpers keep that refusal typed so
 * the manager can keep the row exactly as core reported it and point at the
 * existing queue instead of force-unmounting or cancelling work.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

import { CoreError } from "../coreError";
import type {
  ApiError,
  Command,
  ConnectionInfo,
  Query,
  QueryResult,
} from "../generated/api";
import { createConnectionsController } from "./connections";
import {
  affectedTabsCopy,
  busyDisconnectRefusal,
  mountDisconnectRefusal,
} from "./mountDisconnect";

function opsError(reason: string): CoreError {
  return new CoreError({
    kind: "Ops",
    reason,
    target: null,
    action: null,
  } as ApiError);
}

/** The workspace's own busy refusal, in quickthorn-core's composed words. */
function busyReason(job: number, tabs: string): string {
  return `Job ${job} uses this share; finish or cancel it in the queue panel `
    + `(\`queue.panel_open\`) before disconnecting (${tabs} would be disturbed)`;
}

describe("reading the workspace's busy refusal", () => {
  it("names the operation still using the mount and the tabs it would disturb", () => {
    const refusal = busyDisconnectRefusal(
      opsError(busyReason(3, "left and right pane tab(s)")),
    );

    expect(refusal).toEqual({
      kind: "busy",
      jobId: 3,
      affectedTabs: "left and right pane tab(s)",
      reason: busyReason(3, "left and right pane tab(s)"),
    });
  });

  it("still reads the superseded 'Job job N' spelling", () => {
    // A frontend built against the older core keeps linking to the exact job.
    const refusal = busyDisconnectRefusal(
      opsError(busyReason(3, "right pane tab(s)").replace("Job 3", "Job job 3")),
    );
    expect(refusal?.jobId).toBe(3);
    expect(refusal?.affectedTabs).toBe("right pane tab(s)");
  });

  it("keeps a different operation distinct instead of reporting the first one", () => {
    const refusal = busyDisconnectRefusal(opsError(busyReason(41, "no open tab")));

    expect(refusal?.jobId).toBe(41);
    expect(refusal?.affectedTabs).toBe("no open tab");
  });

  it("is null for any refusal that is not the workspace naming a job using the share", () => {
    expect(busyDisconnectRefusal(opsError("OS disconnect is unavailable for this mount"))).toBeNull();
    expect(busyDisconnectRefusal(new Error("transport down"))).toBeNull();
    expect(busyDisconnectRefusal(undefined)).toBeNull();
  });

  it("classifies any other disconnect refusal with its own words", () => {
    expect(mountDisconnectRefusal(opsError("Disconnect managed by system"))).toEqual({
      kind: "failed",
      reason: "Disconnect managed by system",
      jobId: null,
      affectedTabs: null,
    });
    expect(mountDisconnectRefusal(undefined)).toBeNull();
  });

  it("says which tabs would be disturbed, and stays quiet when none would be", () => {
    expect(affectedTabsCopy(busyDisconnectRefusal(opsError(busyReason(3, "right pane tab(s)")))!)).toBe(
      "Also open in right pane tab(s).",
    );
    expect(affectedTabsCopy(busyDisconnectRefusal(opsError(busyReason(3, "no open tab")))!)).toBeNull();
    expect(affectedTabsCopy(mountDisconnectRefusal(opsError("Disconnect managed by system"))!)).toBeNull();
  });
});

describe("a refused Disconnect keeps the mount as core reported it", () => {
  const connected: ConnectionInfo = {
    auto_reconnect: false,
    availability: "Available",
    connected: true,
    credential_present: true,
    host: "atheneum.local.",
    id: "c-fixture-storage",
    kind: "smb",
    location_id: "loc:smb:session",
    nickname: "Storage",
    port: 0,
    remote_root: null,
    share: "multimedia",
    username: "",
  };

  function harness(disconnectError: unknown) {
    const commands: Command[] = [];
    const query = vi.fn(async (q: Query): Promise<QueryResult> => {
      if (q === "Connections") return { Connections: [connected] };
      throw new Error(`unexpected query ${JSON.stringify(q)}`);
    });
    const dispatch = vi.fn(async (command: Command): Promise<QueryResult | null> => {
      commands.push(command);
      if (typeof command === "object" && command !== null && "Execute" in command) {
        if (command.Execute.id === "locations.disconnect") throw disconnectError;
      }
      return null;
    });
    return { controller: createConnectionsController({ query, dispatch }), commands };
  }

  it("records the typed refusal and never claims the mount disconnected", async () => {
    const h = harness(opsError(busyReason(7, "right pane tab(s)")));
    await h.controller.refresh();

    await expect(h.controller.disconnect("Storage")).rejects.toThrow(/uses this share/);

    const snap = h.controller.snapshot();
    expect(snap.disconnectRefusal).toEqual({
      kind: "busy",
      jobId: 7,
      affectedTabs: "right pane tab(s)",
      reason: busyReason(7, "right pane tab(s)"),
    });
    // The row still says connected: core did not detach anything.
    expect(snap.connections[0]?.connected).toBe(true);
    expect(snap.focusId).toBe("c-fixture-storage");
  });

  it("dispatches only locations.disconnect — no unmount, no job cancellation", async () => {
    const h = harness(opsError(busyReason(9, "left pane tab(s)")));
    await h.controller.refresh();

    await expect(h.controller.disconnect("Storage")).rejects.toThrow();

    expect(h.commands).toEqual([
      { Execute: { id: "locations.disconnect", args: { id: "loc:smb:session" } } },
    ]);
    expect(JSON.stringify(h.commands)).not.toMatch(/cancel|unmount|jobs\.|connections\.forget/i);
  });

  it("dismissing the refusal clears it without touching the connection", async () => {
    const h = harness(opsError(busyReason(11, "no open tab")));
    await h.controller.refresh();
    await expect(h.controller.disconnect("Storage")).rejects.toThrow();

    h.controller.dismissDisconnectRefusal();

    expect(h.controller.snapshot().disconnectRefusal).toBeNull();
    expect(h.controller.snapshot().connections[0]?.connected).toBe(true);
  });
});

beforeEach(() => {
  vi.restoreAllMocks();
});
