/**
 * Task 5.3 — credential entry: unchecked-by-default Remember password, an
 * explicit consent flag on the connect payload, a rejected password that keeps
 * the prompt open with nothing stored, and a separate keychain-persistence
 * failure read off the attempt's terminal snapshot.
 *
 * The distinguishing assertions are the negative halves: a declined store must
 * dispatch `store_password: false` and must not read the keychain half at all,
 * and a rejected password must leave both the keychain and the connection
 * configuration untouched while the prompt stays open for another try.
 */
import { describe, expect, it, vi } from "vitest";

import { CoreError } from "../api";
import type {
  ApiError,
  Command,
  ConnectionAttemptSnapshot,
  ConnectionAttemptsResult,
  ConnectionInfo,
  KeychainOutcome,
  Query,
  QueryResult,
} from "../generated/api";
import {
  createConnectionsController,
  defaultConnectionForm,
  sftpLocationId,
} from "./connections";

const ENDPOINT = {
  ...defaultConnectionForm(),
  host: "files.example",
  nickname: "alice@files.example",
  remote_root: "/work",
  username: "alice",
};

const LOCATION_ID = sftpLocationId(
  ENDPOINT.username,
  ENDPOINT.host,
  ENDPOINT.port,
  ENDPOINT.remote_root,
);

function conn(partial: Partial<ConnectionInfo> = {}): ConnectionInfo {
  return {
    auto_reconnect: false,
    availability: "Unknown",
    connected: false,
    credential_present: false,
    host: ENDPOINT.host,
    id: "c-fixture-files",
    kind: "sftp",
    location_id: LOCATION_ID,
    nickname: ENDPOINT.nickname,
    port: ENDPOINT.port,
    remote_root: ENDPOINT.remote_root,
    username: ENDPOINT.username,
    ...partial,
  };
}

/** The dispatched `Execute` call's id and args, for a narrowed command. */
function executed(command: Command): { id: string; args?: Record<string, unknown> } {
  const candidate = command as {
    Execute?: { id: string; args?: Record<string, unknown> };
  };
  if (candidate.Execute == null) {
    throw new Error(`not an Execute command: ${Object.keys(command as object)[0]}`);
  }
  return candidate.Execute;
}

/** The last command this harness dispatched. */
function lastCommand(commands: Command[]) {
  return executed(commands.at(-1)!);
}

function apiError(kind: ApiError["kind"], reason = "test"): CoreError {
  return new CoreError({ action: null, kind, reason, target: null });
}

/** A settled attempt for the endpoint whose keychain half says `keychain`. */
function terminalAttempt(keychain: KeychainOutcome): ConnectionAttemptSnapshot {
  return {
    action: "connect_and_open",
    attempt: 7,
    endpoint: {
      host: ENDPOINT.host,
      kind: "sftp",
      port: ENDPOINT.port,
      remote_root: ENDPOINT.remote_root,
      username: ENDPOINT.username,
    },
    generation: 3,
    registry_generation: 4,
    stage: "finished",
    terminal: {
      connection: { location: LOCATION_ID, outcome: "connected" },
      keychain,
      open: "navigated",
      stage: "finished",
    },
  };
}

function windowOf(...terminal: ConnectionAttemptSnapshot[]): ConnectionAttemptsResult {
  return {
    generation: 4,
    len: 8,
    offset: 0,
    pending: [],
    pending_total: 0,
    status: "window",
    terminal,
    terminal_total: terminal.length,
    truncated: false,
  };
}

/**
 * Harness whose `Connections` query reports a credential on file only after a
 * store the attempt itself confirmed. `keychain` describes the terminal record
 * every `ConnectionAttempts` read answers with; `null` means no record.
 */
function harness(attempts: ConnectionAttemptsResult | null = null) {
  const commands: Command[] = [];
  const queries: Query[] = [];
  let list: ConnectionInfo[] = [];
  let connectError: CoreError | null = null;
  let keychain = attempts;
  /** Whether this run's terminal attempt reported a successful write. */
  const keychainStored = () =>
    keychain?.status === "window" &&
    keychain.terminal.some(
      (attempt) => attempt.terminal?.keychain?.outcome === "stored",
    );

  const dispatch = vi.fn(async (command: Command): Promise<QueryResult | null> => {
    commands.push(command);
    const call = executed(command);
    if (call.id === "locations.connect") {
      connectError = null;
      const password = call.args?.password;
      if (password === "" || password == null) {
        // First-time endpoint: the empty password means "no credential on
        // file", which opens the sign-in step.
        throw apiError("CredentialMissing", "a password is required");
      }
      if (password === "wrong-once") {
        connectError = apiError("Vfs", "authentication failed");
        throw connectError;
      }
      // The credential lands on file only when the keychain write that
      // consent asked for actually succeeded.
      const stored = Boolean(call.args?.store_password) && keychainStored();
      list = [conn({ connected: true, credential_present: stored })];
    }
    return null;
  });

  const query = vi.fn(async (request: Query): Promise<QueryResult> => {
    queries.push(request);
    if (request === "Connections") return { Connections: [...list] };
    if (typeof request === "object" && "ConnectionAttempts" in request) {
      return { ConnectionAttempts: keychain ?? windowOf() };
    }
    throw new Error(`unexpected query ${JSON.stringify(request)}`);
  });

  const controller = createConnectionsController({ dispatch, query });
  return {
    commands,
    controller,
    queries,
    setAttempts: (next: ConnectionAttemptsResult | null) => {
      keychain = next;
    },
  };
}

describe("task 5.3 consent drives the connect payload", () => {
  it("declining storage connects with store_password false and never asks the keychain", async () => {
    const test = harness();
    await test.controller.connectEndpoint(ENDPOINT, "right").catch(() => undefined);
    expect(test.controller.snapshot().passwordPrompt).not.toBeNull();

    await test.controller.submitPassword("session-only", false);
    // The password-bearing connect is the last dispatch of the direct route.
    expect(lastCommand(test.commands).args).toMatchObject({
      password: "session-only",
      store_password: false,
    });

    expect(test.controller.snapshot().connectSucceeded).toBe(true);
    expect(
      test.queries.some(
        (request) =>
          typeof request === "object" && "ConnectionAttempts" in request,
      ),
    ).toBe(false);
    expect(test.controller.snapshot().credential).toEqual({
      stored: false,
      reason: "Quickthorn was not asked to save this password.",
      attempt: null,
    });
  });

  it("explicit consent stores the credential and reports the keychain half as stored", async () => {
    const test = harness(windowOf(terminalAttempt({ outcome: "stored" })));
    await test.controller.connectEndpoint(ENDPOINT, "right").catch(() => undefined);
    await test.controller.submitPassword("remembered", true);

    expect(lastCommand(test.commands).args).toMatchObject({
      password: "remembered",
      store_password: true,
    });
    expect(test.controller.snapshot().credential).toEqual({ stored: true });
  });

  it("a keychain write failure keeps the connection usable with a separate reason", async () => {
    const test = harness(
      windowOf(
        terminalAttempt({
          outcome: "failed",
          reason: "the system keychain refused the write",
        }),
      ),
    );
    await test.controller.connectEndpoint(ENDPOINT, "right").catch(() => undefined);
    await test.controller.submitPassword("remembered", true);

    const snapshot = test.controller.snapshot();
    // The connection half succeeded: the mount is usable.
    expect(snapshot.connectSucceeded).toBe(true);
    expect(snapshot.error).toBeNull();
    // The credential half did not, and says so separately.
    expect(snapshot.credential).toEqual({
      stored: false,
      reason: "the system keychain refused the write",
      attempt: 7,
    });
    expect(
      snapshot.connections.find((entry) => entry.nickname === ENDPOINT.nickname)
        ?.credential_present,
    ).toBe(false);
  });

  it("a rejected password keeps the prompt open, stores nothing and invites a retry", async () => {
    const test = harness();
    await test.controller.connectEndpoint(ENDPOINT, "right").catch(() => undefined);
    // The refusal is reported to the caller, exactly as the overlay's
    // `authAction` expects, without closing the prompt.
    const refusal: unknown = await test
      .controller
      .submitPassword("wrong-once", true)
      .then(() => null, (reason: unknown) => reason);
    expect(refusal).toBeInstanceOf(CoreError);

    const snapshot = test.controller.snapshot();
    expect(snapshot.passwordPrompt).not.toBeNull();
    expect(snapshot.credentialRejected).toBe(true);
    expect(snapshot.connectSucceeded).toBe(false);
    // No keychain write was even attempted, and no attempt was consulted.
    expect(
      test.queries.some(
        (request) =>
          typeof request === "object" && "ConnectionAttempts" in request,
      ),
    ).toBe(false);
    expect(test.controller.snapshot().credential).toBeNull();

    // A second try without consent still connects without a keychain write.
    await test.controller.submitPassword("session-only", false);
    expect(test.controller.snapshot().credentialRejected).toBe(false);
    expect(test.controller.snapshot().connectSucceeded).toBe(true);
  });

  it("never puts the password in a query or in an attempt observation", async () => {
    const test = harness(windowOf(terminalAttempt({ outcome: "stored" })));
    await test.controller.connectEndpoint(ENDPOINT, "right").catch(() => undefined);
    await test.controller.submitPassword("top-secret", true);

    const queries = JSON.stringify(test.queries);
    expect(queries).not.toMatch(/top-secret/);
    const observations = test.queries.filter(
      (request) =>
        typeof request === "object" && "ConnectionAttempts" in request,
    );
    expect(JSON.stringify(observations)).not.toMatch(/top-secret/);
  });
});
