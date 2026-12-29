/**
 * Correctness regressions from the group-5 review (workspace-network-connections):
 *
 * - RI-1: the keychain half is read from the **newest** retained attempt window.
 *   The registry vector is oldest-first, so an offset-less read can only ever
 *   see the oldest attempts once more than a window has settled — and could
 *   report `{stored: true}` for a write that actually failed.
 * - RI-2: declining Remember password performs exactly one connect and never
 *   reports failure for a mount that is live.
 * - RI-4: empty host-key evidence is not trust evidence — a prompt must never
 *   render a blank algorithm or fingerprint.
 */
import { describe, expect, it, vi } from "vitest";

import { CoreError } from "../api";
import type {
  ApiError,
  Command,
  ConnectionAttemptsResult,
  ConnectionInfo,
  Query,
  QueryResult,
} from "../generated/api";
import {
  createConnectionsController,
  hostKeyPromptFromError,
  type ConnectionsController,
} from "./connections";

function conn(
  partial: Partial<ConnectionInfo> & Pick<ConnectionInfo, "nickname">,
): ConnectionInfo {
  return {
    id: partial.id ?? `c-${partial.nickname}`,
    nickname: partial.nickname,
    kind: partial.kind ?? "sftp",
    host: partial.host ?? "cold.example",
    port: partial.port ?? 22,
    username: partial.username ?? "u",
    remote_root: partial.remote_root ?? "/",
    auto_reconnect: partial.auto_reconnect ?? false,
    availability: partial.availability ?? "Unknown",
    location_id:
      partial.location_id ?? `loc:sftp:${partial.username ?? "u"}@${partial.host ?? "cold.example"}:22/`,
    connected: partial.connected ?? false,
    credential_present: partial.credential_present ?? false,
  };
}

function apiError(kind: ApiError["kind"], reason = "test"): CoreError {
  return new CoreError({ kind, reason, target: null, action: null });
}

/** One settled attempt whose keychain write failed, for endpoint `cold.example`. */
function settledAttempt(attempt: number, reason: string) {
  return {
    action: "connect_and_open" as const,
    attempt,
    endpoint: {
      host: "cold.example",
      kind: "sftp" as const,
      port: 22,
      username: "u",
    },
    generation: 1,
    registry_generation: 1,
    stage: "finished" as const,
    terminal: {
      connection: { outcome: "connected" as const, location: "loc:cold" },
      keychain: { outcome: "failed" as const, reason },
      open: "not_requested" as const,
      stage: "finished" as const,
    },
  };
}

function window(
  terminal: ReturnType<typeof settledAttempt>[],
  overrides: { len: number; offset: number; terminal_total: number },
): ConnectionAttemptsResult {
  return {
    status: "window",
    generation: 1,
    len: overrides.len,
    offset: overrides.offset,
    pending: [],
    pending_total: 0,
    terminal,
    terminal_total: overrides.terminal_total,
    truncated: overrides.terminal_total > terminal.length,
  };
}

function harness(
  options: {
    connectFailsWith?: unknown;
    terminal?: ReturnType<typeof settledAttempt>[];
    terminalTotal?: number;
  } = {},
) {
  const list = [conn({ nickname: "cold" })];
  const commands: Command[] = [];
  const attemptWindows: Array<{ len?: number | null; offset?: number }> = [];

  const query = vi.fn(async (q: Query): Promise<QueryResult> => {
    if (q === "Connections") return { Connections: [...list] };
    if (typeof q === "object" && "ConnectionAttempts" in q) {
      const requested = q.ConnectionAttempts.query ?? {};
      attemptWindows.push(requested);
      const total = options.terminalTotal ?? 0;
      if ((requested.len ?? 0) === 0) {
        return { ConnectionAttempts: window([], { len: 0, offset: 0, terminal_total: total }) };
      }
      return {
        ConnectionAttempts: window(options.terminal ?? [], {
          len: requested.len ?? 0,
          offset: requested.offset ?? 0,
          terminal_total: total,
        }),
      };
    }
    throw new Error(`unexpected query ${JSON.stringify(q)}`);
  });

  const dispatch = vi.fn(async (c: Command): Promise<QueryResult | null> => {
    commands.push(c);
    if (typeof c === "object" && c !== null && "Execute" in c) {
      if (c.Execute.id === "connections.connect" && options.connectFailsWith != null) {
        throw options.connectFailsWith;
      }
    }
    return null;
  });

  return {
    attemptWindows,
    commands,
    controller: createConnectionsController({ query, dispatch }),
    dispatch,
  };
}

async function openPasswordPrompt(controller: ConnectionsController): Promise<void> {
  await controller.refresh();
  await controller.connect("cold");
}

describe("RI-1 the keychain half comes from the newest attempt window", () => {
  it("reads the newest window and reports its failure instead of an older stored write", async () => {
    const h = harness({
      terminal: [settledAttempt(41, "keychain write refused")],
      terminalTotal: 40,
    });
    await openPasswordPrompt(h.controller);

    await h.controller.submitPassword("session-only", true);

    const windowed = h.attemptWindows.filter((w) => (w.len ?? 0) > 0);
    expect(windowed).toHaveLength(1);
    // The retained vector is oldest-first: without the offset this read can
    // only ever see the oldest attempts of the forty that settled.
    expect(windowed[0]).toEqual({ len: 8, offset: 32 });
    expect(h.controller.snapshot().credential).toEqual({
      stored: false,
      reason: "keychain write refused",
      attempt: 41,
    });
  });

  it("treats a short registry as offset zero without inventing rows", async () => {
    const h = harness({
      terminal: [settledAttempt(1, "keychain write refused")],
      terminalTotal: 1,
    });
    await openPasswordPrompt(h.controller);

    await h.controller.submitPassword("session-only", true);

    const windowed = h.attemptWindows.filter((w) => (w.len ?? 0) > 0);
    expect(windowed[0]).toEqual({ len: 8, offset: 0 });
  });
});

describe("RI-2 declining storage still connects exactly once", () => {
  it("does not re-dispatch connections.connect and never fails a live mount", async () => {
    const h = harness();
    await openPasswordPrompt(h.controller);

    await expect(
      h.controller.submitPassword("session-only", false),
    ).resolves.toBeUndefined();

    expect(h.commands.map((c) => (c as { Execute: { id: string } }).Execute.id)).toEqual([
      "locations.connect",
    ]);
    const snap = h.controller.snapshot();
    expect(snap.connectSucceeded).toBe(true);
    expect(snap.passwordPrompt).toBeNull();
    expect(snap.error).toBeNull();
    expect(snap.credential).toEqual({
      stored: false,
      reason: "Quickthorn was not asked to save this password.",
      attempt: null,
    });
  });

  it("does not report failure when the relabel connect finds no stored credential", async () => {
    const h = harness({
      connectFailsWith: apiError("CredentialMissing", "no credential for u@cold.example:22"),
    });
    await openPasswordPrompt(h.controller);

    // The consent path stores the password through locations.connect, then
    // re-enters connections.connect to relabel the live mount. A keychain write
    // that did not land must not turn that live mount into a reported failure.
    await expect(
      h.controller.submitPassword("remembered", true),
    ).resolves.toBeUndefined();
    expect(h.controller.snapshot().connectSucceeded).toBe(true);
    expect(h.controller.snapshot().error).toBeNull();
  });
});

describe("RI-4 empty trust evidence is not evidence", () => {
  it("refuses a host-key prompt with no algorithm", () => {
    const err = apiError(
      {
        HostKeyUntrusted: {
          host: "h",
          port: 22,
          algorithm: "",
          fingerprint: "SHA256:real",
        },
      },
      "untrusted",
    );
    expect(hostKeyPromptFromError(err)).toBeNull();
  });

  it("refuses a host-key prompt with no fingerprint", () => {
    const err = apiError(
      {
        HostKeyMismatch: {
          host: "h",
          port: 22,
          algorithm: "ssh-ed25519",
          fingerprint: "   ",
        },
      },
      "mismatch",
    );
    expect(hostKeyPromptFromError(err)).toBeNull();
  });
});
