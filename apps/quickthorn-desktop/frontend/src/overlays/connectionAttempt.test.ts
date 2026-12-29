/**
 * Task 5.4 — observable connection attempts: typed connecting / OS-wait stages
 * and the distinct connection / open / save / keychain outcome surfaces.
 *
 * The discriminating assertions are the negative halves. A save-only begin must
 * carry `action: "save_only"` and no pane; Retry save and Retry keychain must
 * dispatch exactly one retry command and never a second `begin` (no duplicate
 * network work); Continue without saving must dispatch nothing at all; and a
 * denied folder must be reported as a folder failure rather than an offline
 * endpoint. Stages come off the typed snapshot, so the labels are derived from
 * the stage value and never carry an invented percentage.
 */
import { describe, expect, it, vi } from "vitest";

it("routed-ID regression: adopted core attempts never allocate a reserved caller ID and reopened dialogs use distinct IDs", async () => {
  const commands: Command[] = [];
  const make = (initialAttempt?: number) => createConnectionAttemptController({
    dispatch: async command => { commands.push(command); return null; },
    query: async () => ({ ConnectionAttempt: null }),
    initialAttempt,
  });
  const first = make(2 ** 40 + 8), second = make();
  await first.begin({ kind: "sftp", host: "fixture", username: "user" });
  await second.begin({ kind: "sftp", host: "fixture", username: "user" });
  const firstId = Number(executed(commands[0]!).args?.attempt), secondId = Number(executed(commands[1]!).args?.attempt);
  expect(firstId).toBeLessThan(2 ** 40);
  expect(secondId).toBeGreaterThan(firstId);
});

import { CoreError } from "../api";
import type {
  ApiError,
  CatalogueMount,
  Command,
  ConnectionAttemptAction,
  ConnectionAttemptFolderInfo,
  ConnectionAttemptOpen,
  ConnectionAttemptSnapshot,
  ConnectionAttemptStage,
  ConnectionEndpointInfo,
  ConnectionOutcome,
  KeychainOutcome,
  Query,
  QueryResult,
  SaveOutcome,
} from "../generated/api";
import { routeCoreEvent } from "../events";
import {
  attemptOutcomes,
  attemptStageView,
  connectionAttemptSurfaces,
  createConnectionAttemptController,
} from "./connectionAttempt";
import {
  createAddNetworkLocationDialogController,
  type NetworkLocationDraft,
} from "./addNetworkLocation";
import {
  createSmbMountActionGate,
  createSmbMountAssistanceController,
} from "./smbMount";

const ENDPOINT = {
  host: "nas.local",
  kind: "smb",
  port: 0,
  share: "Team Files",
  username: "",
} satisfies ConnectionEndpointInfo;

const LOCATION = "loc:smb:nas.local/Team Files";

function executed(command: Command): { id: string; args?: Record<string, unknown> } {
  const candidate = command as {
    Execute?: { id: string; args?: Record<string, unknown> };
  };
  if (candidate.Execute == null) {
    throw new Error(`not an Execute command: ${Object.keys(command as object)[0]}`);
  }
  return candidate.Execute;
}

function ids(commands: Command[]): string[] {
  return commands.map((command) => executed(command).id);
}

function apiError(kind: ApiError["kind"], reason = "test"): CoreError {
  return new CoreError({ action: null, kind, reason, target: null });
}

function pendingSnapshot(
  stage: ConnectionAttemptStage,
  attempt = 11,
): ConnectionAttemptSnapshot {
  return {
    action: "connect_and_open",
    attempt,
    endpoint: ENDPOINT,
    generation: 3,
    pending: { subscribers: 1 },
    registry_generation: 4,
    stage,
  };
}

function terminalSnapshot(
  partial: {
    action?: ConnectionAttemptAction;
    connection?: ConnectionOutcome;
    folder?: ConnectionAttemptFolderInfo | null;
    keychain?: KeychainOutcome | null;
    open?: ConnectionAttemptOpen;
    save?: SaveOutcome | null;
    stage?: ConnectionAttemptStage;
  } = {},
  attempt = 11,
): ConnectionAttemptSnapshot {
  const stage = partial.stage ?? "finished";
  return {
    action: partial.action ?? "connect_and_open",
    attempt,
    endpoint: ENDPOINT,
    generation: 3,
    registry_generation: 4,
    stage,
    terminal: {
      connection:
        partial.connection ?? { location: LOCATION, outcome: "connected" },
      ...(partial.folder !== undefined ? { folder: partial.folder } : {}),
      keychain: partial.keychain ?? null,
      open: partial.open ?? "navigated",
      save: partial.save ?? null,
      stage,
    },
  };
}

function harness() {
  const commands: Command[] = [];
  const queries: Query[] = [];
  let snapshot: ConnectionAttemptSnapshot | null = null;
  let beginError: unknown = null;

  const dispatch = vi.fn(
    async (command: Command): Promise<QueryResult | null> => {
      commands.push(command);
      const call = executed(command);
      if (call.id === "connections.attempt.begin" && beginError != null) {
        throw beginError;
      }
      return null;
    },
  );

  const query = vi.fn(async (request: Query): Promise<QueryResult> => {
    queries.push(request);
    if (typeof request === "object" && "ConnectionAttempt" in request) {
      return { ConnectionAttempt: snapshot };
    }
    throw new Error(`unexpected query ${JSON.stringify(request)}`);
  });

  const controller = createConnectionAttemptController({
    dispatch,
    nextAttemptId: () => 11,
    query,
  });

  return {
    commands,
    controller,
    dispatch,
    queries,
    setBeginError: (err: unknown) => {
      beginError = err;
    },
    setSnapshot: (next: ConnectionAttemptSnapshot | null) => {
      snapshot = next;
    },
  };
}

const SFTP_SAVE_ONLY = {
  kind: "sftp" as const,
  host: "files.example",
  port: 2222,
  remote_root: "/work",
  username: "alice",
  save: {
    nickname: "alice@files.example",
    host: "files.example",
    port: 2222,
    remote_root: "/work",
    username: "alice",
  },
};

describe("typed attempt stages", () => {
  it("derives every stage label from the typed value, never a percentage or parsed text", () => {
    const stages: ConnectionAttemptStage[] = [
      "validating",
      "verifying_host",
      "credentials_required",
      "authenticating",
      "awaiting_os",
      "locating_mount",
      "opening",
      "finished",
    ];
    const labels = new Set<string>();
    for (const stage of stages) {
      const view = attemptStageView(stage);
      expect(view.stage).toBe(stage);
      expect(view.label.length).toBeGreaterThan(0);
      // An invented percentage or a number read out of a reason string is the
      // failure this screen exists to prevent.
      expect(view.label).not.toMatch(/[0-9%]/);
      expect(view.osWait).toBe(stage === "awaiting_os");
      labels.add(view.label);
    }
    expect(labels.size).toBe(stages.length);
  });

  it("reports the observed pending stage and offers Stop waiting only while the OS window is awaited", async () => {
    const test = harness();
    await test.controller.begin({
      host: ENDPOINT.host,
      kind: "smb",
      pane: "right",
      share: ENDPOINT.share,
    });

    test.setSnapshot(pendingSnapshot("awaiting_os"));
    await test.controller.observe();
    expect(test.controller.snapshot().stage).toEqual({
      label: "Waiting for the system",
      osWait: true,
      stage: "awaiting_os",
    });
    expect(test.controller.snapshot().pending).toBe(true);
    expect(test.controller.snapshot().canStopWaiting).toBe(true);
    expect(test.controller.snapshot().outcomes).toBeNull();

    test.setSnapshot(pendingSnapshot("locating_mount"));
    await test.controller.observe();
    expect(test.controller.snapshot().stage?.stage).toBe("locating_mount");
    expect(test.controller.snapshot().canStopWaiting).toBe(false);
  });

  it("reads the observed attempt through the attempt query, not a parsed message", async () => {
    const test = harness();
    await test.controller.begin({ host: ENDPOINT.host, kind: "smb", share: ENDPOINT.share });
    test.setSnapshot(pendingSnapshot("authenticating"));
    await test.controller.observe();
    expect(test.queries.at(-1)).toEqual({
      ConnectionAttempt: { attempt: 11 },
    });
  });
});

describe("distinct outcome surfaces", () => {
  it("keeps Connected but not saved separate from a failed connection", async () => {
    const test = harness();
    await test.controller.begin({ host: ENDPOINT.host, kind: "smb", share: ENDPOINT.share });
    test.setSnapshot(
      terminalSnapshot({
        connection: { location: LOCATION, outcome: "connected" },
        save: { outcome: "failed", reason: "shortcut store refused" },
      }),
    );
    await test.controller.observe();

    const surfaces = test.controller.snapshot().surfaces;
    expect(surfaces?.connected).toBe(true);
    expect(surfaces?.connectedButNotSaved).toBe(true);
    expect(surfaces?.saveFailure).toEqual({ reason: "shortcut store refused" });
    expect(surfaces?.connectionFailure).toBeNull();
    expect(surfaces?.saved).toBe(false);
  });

  it("classifies a refused connection from the typed failure kind, never the reason text", async () => {
    const test = harness();
    await test.controller.begin({ host: ENDPOINT.host, kind: "smb", share: ENDPOINT.share });
    test.setSnapshot(
      terminalSnapshot({
        connection: { failure: "provider", outcome: "failed", reason: "sign-in refused" },
        open: "not_connected",
      }),
    );
    await test.controller.observe();

    const surfaces = test.controller.snapshot().surfaces;
    expect(surfaces?.connected).toBe(false);
    expect(surfaces?.connectionFailure).toEqual({
      kind: "provider",
      reason: "sign-in refused",
    });
    expect(surfaces?.connectedButNotSaved).toBe(false);
    expect(surfaces?.folderDenied).toBeNull();
  });

  it("reports a denied starting folder as a folder failure, never an offline endpoint", async () => {
    const test = harness();
    await test.controller.begin({ host: ENDPOINT.host, kind: "smb", share: ENDPOINT.share });
    test.setSnapshot(
      terminalSnapshot({
        connection: { location: LOCATION, outcome: "connected" },
        folder: { location: LOCATION, root: "/work", unavailable: "permission denied" },
      }),
    );
    await test.controller.observe();

    const surfaces = test.controller.snapshot().surfaces;
    expect(surfaces?.folderDenied).toEqual({
      reason: "permission denied",
      root: "/work",
    });
    expect(surfaces?.connectionFailure).toBeNull();
    expect(surfaces?.connected).toBe(true);
  });

  it("keeps a keychain write failure separate from the usable connection", async () => {
    const test = harness();
    await test.controller.begin({ host: ENDPOINT.host, kind: "smb", share: ENDPOINT.share });
    test.setSnapshot(
      terminalSnapshot({
        keychain: { outcome: "failed", reason: "the system keychain refused the write" },
      }),
    );
    await test.controller.observe();

    const surfaces = test.controller.snapshot().surfaces;
    expect(surfaces?.connected).toBe(true);
    expect(surfaces?.keychainStored).toBe(false);
    expect(surfaces?.keychainFailure).toEqual({
      reason: "the system keychain refused the write",
    });
    expect(surfaces?.connectionFailure).toBeNull();
  });

  it("offers an explicit Open when the captured navigation is no longer valid", async () => {
    const test = harness();
    await test.controller.begin({ host: ENDPOINT.host, kind: "smb", share: ENDPOINT.share });
    test.setSnapshot(
      terminalSnapshot({
        connection: { location: LOCATION, outcome: "connected" },
        open: "intent_stale",
      }),
    );
    await test.controller.observe();

    const surfaces = test.controller.snapshot().surfaces;
    expect(surfaces?.connected).toBe(true);
    expect(surfaces?.opened).toBe(false);
    expect(surfaces?.canOpen).toBe(true);
  });

  it("derives the same surfaces from a bare snapshot", () => {
    const snapshot = terminalSnapshot({
      save: { id: "c-1", outcome: "saved" },
    });
    expect(attemptOutcomes(snapshot)?.save).toEqual({ id: "c-1", outcome: "saved" });
    expect(connectionAttemptSurfaces(snapshot)?.saved).toBe(true);
    expect(connectionAttemptSurfaces(snapshot)?.connected).toBe(true);
  });
});

describe("Save only", () => {
  it("dispatches one save_only attempt without a pane and without connecting", async () => {
    const test = harness();
    await test.controller.saveOnly(SFTP_SAVE_ONLY);

    expect(test.commands).toEqual([
      {
        Execute: {
          args: {
            action: "save_only",
            attempt: 11,
            host: "files.example",
            kind: "sftp",
            port: 2222,
            remote_root: "/work",
            save: {
              host: "files.example",
              nickname: "alice@files.example",
              port: 2222,
              remote_root: "/work",
              username: "alice",
            },
            username: "alice",
          },
          id: "connections.attempt.begin",
        },
      },
    ]);
    expect(executed(test.commands[0]!).args).not.toHaveProperty("pane");
    expect(JSON.stringify(test.commands)).not.toMatch(/password/i);
  });

  it("never forwards insecure_accept_any_host_key on a production begin", async () => {
    const test = harness();
    await test.controller.begin({
      accept_new_host_key: true,
      host: "files.example",
      kind: "sftp",
      username: "alice",
    });

    const args = executed(test.commands[0]!).args;
    expect(args).not.toHaveProperty("insecure_accept_any_host_key");
    expect(JSON.stringify(test.commands)).not.toMatch(/insecure_accept_any_host_key/);
    expect(args).toMatchObject({
      accept_new_host_key: true,
      host: "files.example",
      kind: "sftp",
    });
  });

  it("confirms Saved. Not connected. and never claims a connection", async () => {
    const test = harness();
    await test.controller.saveOnly(SFTP_SAVE_ONLY);
    test.setSnapshot(
      terminalSnapshot({
        action: "save_only",
        connection: {
          failure: "not_connected",
          outcome: "failed",
          reason: "Saved without connecting",
        },
        open: "not_requested",
        save: { id: "c-1", outcome: "saved" },
      }),
    );
    await test.controller.observe();

    const surfaces = test.controller.snapshot().surfaces;
    expect(surfaces?.saved).toBe(true);
    expect(surfaces?.savedNotConnected).toBe(true);
    expect(surfaces?.connected).toBe(false);
    expect(surfaces?.connectedButNotSaved).toBe(false);
    // Save-only's own "not connected" half is expected, never an error surface.
    expect(surfaces?.connectionFailure).toBeNull();
    expect(ids(test.commands)).toEqual(["connections.attempt.begin"]);
  });
});

describe("retries never repeat a successful connection", () => {
  async function connectedButNotSaved(test: ReturnType<typeof harness>) {
    await test.controller.begin({
      host: ENDPOINT.host,
      kind: "smb",
      pane: "right",
      share: ENDPOINT.share,
    });
    test.setSnapshot(
      terminalSnapshot({
        connection: { location: LOCATION, outcome: "connected" },
        save: { outcome: "failed", reason: "shortcut store refused" },
      }),
    );
    await test.controller.observe();
  }

  it("Retry save dispatches only retry_save for the observed attempt", async () => {
    const test = harness();
    await connectedButNotSaved(test);

    await test.controller.retrySave();

    expect(ids(test.commands)).toEqual([
      "connections.attempt.begin",
      "connections.attempt.retry_save",
    ]);
    expect(executed(test.commands.at(-1)!).args).toEqual({ attempt: 11 });
    const network = ids(test.commands).filter(
      (id) => id === "connections.connect" || id === "locations.connect",
    );
    expect(network).toEqual([]);
  });

  it("Retry keychain carries explicit consent and does not reconnect", async () => {
    const test = harness();
    await connectedButNotSaved(test);

    await test.controller.retryKeychain(true);

    expect(ids(test.commands)).toEqual([
      "connections.attempt.begin",
      "connections.attempt.retry_keychain",
    ]);
    expect(executed(test.commands.at(-1)!).args).toEqual({
      attempt: 11,
      store_secret: true,
    });
    expect(ids(test.commands)).not.toContain("connections.connect");
  });

  it("Retry listing and Retry open target the observed attempt only", async () => {
    const test = harness();
    await connectedButNotSaved(test);
    await test.controller.retryListing();
    await test.controller.retryOpen();

    expect(ids(test.commands)).toEqual([
      "connections.attempt.begin",
      "connections.attempt.retry_listing",
      "connections.attempt.retry_open",
    ]);
    expect(executed(test.commands[1]!).args).toEqual({ attempt: 11 });
    expect(executed(test.commands[2]!).args).toEqual({ attempt: 11 });
    expect(
      ids(test.commands).filter((id) => id === "connections.attempt.begin"),
    ).toHaveLength(1);
  });

  it("explicit Open addresses the connected location without a new attempt", async () => {
    const test = harness();
    await connectedButNotSaved(test);
    await test.controller.open();

    expect(ids(test.commands)).toEqual([
      "connections.attempt.begin",
      "connections.attempt.open",
    ]);
    expect(executed(test.commands.at(-1)!).args).toEqual({ attempt: 11 });
  });

  it("Continue without saving dispatches nothing and drops the outcome surface", async () => {
    const test = harness();
    await connectedButNotSaved(test);
    const before = test.commands.length;

    test.controller.continueWithoutSaving();

    expect(test.commands).toHaveLength(before);
    expect(test.controller.snapshot().surfaces?.connectedButNotSaved).toBe(false);
    expect(test.controller.snapshot().surfaces?.saveFailure).toBeNull();
    // The usable connection itself is not discarded by declining the save.
    expect(test.controller.snapshot().surfaces?.connected).toBe(true);
  });
});

describe("Stop waiting", () => {
  it("cancels only the observed attempt", async () => {
    const test = harness();
    await test.controller.begin({
      host: ENDPOINT.host,
      kind: "smb",
      pane: "right",
      share: ENDPOINT.share,
    });
    test.setSnapshot(pendingSnapshot("awaiting_os"));
    await test.controller.observe();

    await test.controller.stopWaiting();

    expect(ids(test.commands)).toEqual([
      "connections.attempt.begin",
      "connections.attempt.cancel",
    ]);
    expect(executed(test.commands.at(-1)!).args).toEqual({ attempt: 11 });
  });
});

describe("ambiguous mount", () => {
  const candidates: CatalogueMount[] = [
    {
      disconnect_reason: null,
      disconnect_supported: true,
      label: "Team Files (session)",
      location_id: "loc:session-team",
      root: "/run/user/1000/gvfs/smb-share:server=nas.local,share=Team Files",
    },
    {
      disconnect_reason: "The system mount is owned by the desktop session.",
      disconnect_supported: false,
      label: "Team Files (system)",
      location_id: "loc:system-team",
      root: "/mnt/Team Files",
    },
  ];

  it("hands the typed candidates to the existing mount-choice overlay", async () => {
    const test = harness();
    test.setBeginError(
      apiError({ AmbiguousMount: { candidates } }, "several mounts match"),
    );

    await test.controller.begin({
      host: ENDPOINT.host,
      kind: "smb",
      pane: "right",
      share: ENDPOINT.share,
    });

    expect(test.controller.snapshot().mountChoice).toEqual(candidates);
    expect(test.controller.snapshot().error).toBeNull();

    test.controller.dismissMountChoice();
    expect(test.controller.snapshot().mountChoice).toBeNull();
  });
});

describe("attempts-changed notification", () => {
  it("accepts the attempt invalidation without disturbing another route", () => {
    // The mounted editor polls `Query::ConnectionAttempt` while connecting, so
    // the shell consumes the invalidation by ignoring it — and must not treat
    // it as a listing, job or locations change.
    const seen: string[] = [];
    routeCoreEvent(
      { ConnectionAttemptsChanged: { generation: 7 } },
      {
        onJob: () => seen.push("job"),
        onListing: () => seen.push("listing"),
        onLocations: () => seen.push("locations"),
      },
    );
    expect(seen).toEqual([]);
  });
});

describe("the editor surfaces the observed attempt", () => {
  const candidates: CatalogueMount[] = [
    {
      disconnect_reason: null,
      disconnect_supported: true,
      label: "Team Files (session)",
      location_id: "loc:session-team",
      root: "/run/user/1000/gvfs/smb-share:server=nas.local,share=Team Files",
    },
  ];

  function editorHarness(
    initial: NetworkLocationDraft = {
      host: "nas.local",
      share: "Team Files",
      type: "smb",
    },
    options: { deferOpen?: boolean; initialAttempt?: number } = {},
  ) {
    const commands: Command[] = [];
    const queries: Query[] = [];
    let snapshot: ConnectionAttemptSnapshot | null = null;
    let beginError: unknown = null;

    const dispatch = vi.fn(async (command: Command): Promise<QueryResult | null> => {
      commands.push(command);
      const call = executed(command);
      if (call.id === "connections.attempt.begin" && beginError != null) {
        throw beginError;
      }
      return null;
    });
    const query = vi.fn(async (request: Query): Promise<QueryResult> => {
      queries.push(request);
      if (typeof request === "object" && "ConnectionAttempt" in request) {
        return { ConnectionAttempt: snapshot };
      }
      if (typeof request === "object" && "SmbMountAssistance" in request) {
        return {
          SmbMountAssistance: {
            command: "gio mount smb://nas.local/Team%20Files",
            os: "linux",
            url: "smb://nas.local/Team%20Files",
          },
        };
      }
      throw new Error(`unexpected query ${JSON.stringify(request)}`);
    });

    const attempts = createConnectionAttemptController({
      dispatch,
      nextAttemptId: () => 11,
      query,
      initialAttempt: options.initialAttempt,
    });
    const onOpened = vi.fn();
    const onSaved = vi.fn();
    const controller = createAddNetworkLocationDialogController(initial, {
      attempts,
      connections: { clearForm: vi.fn(), save: vi.fn(), setForm: vi.fn() },
      createSmbActionGate: createSmbMountActionGate,
      createSmbController: (host) =>
        createSmbMountAssistanceController(host, query),
      executeCommand: vi.fn(async () => null),
      onOpened,
      onSaved,
      deferOpen: options.deferOpen,
      pane: "right",
    });

    return {
      attempts,
      commands,
      controller,
      onOpened,
      onSaved,
      queries,
      setBeginError: (err: unknown) => {
        beginError = err;
      },
      setSnapshot: (next: ConnectionAttemptSnapshot | null) => {
        snapshot = next;
      },
    };
  }

  it("reports the stable Save-only receipt without connecting or guessing a missing ID", async () => {
    const test = editorHarness({ type: "sftp", intent: "save", nickname: "Work", host: "files.local", port: 22, username: "alice", remote_root: "/base", auto_reconnect: false });
    test.setSnapshot(terminalSnapshot({ action: "save_only", connection: { outcome: "failed", failure: "not_connected", reason: "Save only" }, open: "not_requested", save: { outcome: "saved", id: "saved-42" } }));
    await test.controller.saveOnly();
    expect(test.onSaved).toHaveBeenCalledWith("saved-42");
    expect(executed(test.commands[0]!).args).not.toHaveProperty("pane");
    test.setSnapshot(terminalSnapshot({ action: "save_only", save: { outcome: "saved" } }));
    await test.controller.saveOnly();
    expect(test.onSaved).toHaveBeenLastCalledWith(null);
    expect(ids(test.commands)).toEqual(["connections.attempt.begin", "connections.attempt.begin"]);
  });

  it("preserves WebDAV token and HTTP choices when a favorite prompts for credentials", async () => {
    const endpoint = { kind: "webdav" as const, host: "files.local", port: 80, username: "alice",
      remote_root: "/dav", unencrypted: true, bearer: true };
    const test = editorHarness({ ...endpoint, type: "webdav", intent: "connect", nickname: "Work",
      auto_reconnect: false }, { deferOpen: true, initialAttempt: 42 });
    test.setSnapshot({ ...terminalSnapshot({ connection: { outcome: "failed",
      failure: "credentials_required", reason: "Sign in" }, open: "not_connected" }, 42), endpoint });
    await test.controller.observeAttempt();
    expect(test.controller.snapshot().step).toBe("password");
    await test.controller.submitPassword("test token", false);
    const args = executed(test.commands[0]!).args!;
    expect(args).toMatchObject({ ...endpoint, password: "test token", store_secret: false });
    expect(args).not.toHaveProperty("save");
  });

  it("adopts favorite sign-in and reconnects without opening a root or saving another shortcut", async () => {
    const test = editorHarness({ type: "sftp", intent: "connect", nickname: "Work", host: "files.local", port: 22, username: "alice", remote_root: "/base", auto_reconnect: false }, { deferOpen: true, initialAttempt: 42 });
    test.setSnapshot({ ...terminalSnapshot({ connection: { outcome: "failed", failure: "credentials_required", reason: "Sign in" }, open: "not_connected" }, 42), endpoint: { kind: "sftp", host: "files.local", port: 22, username: "alice", remote_root: "/base" } });
    await test.controller.observeAttempt();
    expect(test.controller.snapshot().step).toBe("password");
    expect(test.commands).toHaveLength(0);
    await test.controller.submitPassword("fixture password", false);
    const args = executed(test.commands[0]!).args!;
    expect(args).toMatchObject({ action: "connect_and_open", remote_root: "/base", password: "fixture password", store_secret: false });
    expect(args).not.toHaveProperty("pane");
    expect(args).not.toHaveProperty("save");
    test.setSnapshot(terminalSnapshot({ open: "not_requested" }));
    await test.controller.observeAttempt();
    await test.controller.observeAttempt();
    expect(test.onOpened).toHaveBeenCalledTimes(1);
  });

  it("starts one connect attempt for SMB and shows the typed stage instead of a percentage", async () => {
    const test = editorHarness();
    await test.controller.openSmb();

    expect(ids(test.commands)).toEqual(["connections.attempt.begin"]);
    expect(executed(test.commands[0]!).args).toMatchObject({
      action: "connect_and_open",
      host: "nas.local",
      kind: "smb",
      pane: "right",
      share: "Team Files",
    });
    expect(test.controller.snapshot().step).toBe("connecting");

    test.setSnapshot(pendingSnapshot("awaiting_os"));
    await test.controller.observeAttempt();
    expect(test.controller.snapshot().attempt?.stage).toEqual({
      label: "Waiting for the system",
      osWait: true,
      stage: "awaiting_os",
    });
    expect(test.controller.snapshot().attempt?.canStopWaiting).toBe(true);
    // The worker is still running; the editor has not claimed success.
    expect(test.onOpened).not.toHaveBeenCalled();
  });

  it("offers Retry save and Continue without saving on the observed outcome", async () => {
    const test = editorHarness();
    await test.controller.openSmb();
    test.setSnapshot(
      terminalSnapshot({
        connection: { location: LOCATION, outcome: "connected" },
        save: { outcome: "failed", reason: "shortcut store refused" },
      }),
    );
    await test.controller.observeAttempt();

    expect(test.controller.snapshot().attempt?.surfaces?.connectedButNotSaved).toBe(
      true,
    );
    expect(test.onOpened).not.toHaveBeenCalled();

    await test.controller.retryAttemptSave();
    expect(ids(test.commands)).toEqual([
      "connections.attempt.begin",
      "connections.attempt.retry_save",
    ]);
    expect(
      ids(test.commands).filter((id) => id === "connections.attempt.begin"),
    ).toHaveLength(1);

    test.controller.continueWithoutSaving();
    expect(test.onOpened).toHaveBeenCalledTimes(1);
    expect(
      ids(test.commands).filter((id) => id === "connections.attempt.begin"),
    ).toHaveLength(1);
  });

  it("keeps a denied folder on screen with Retry listing and Choose folder, never offline", async () => {
    const test = editorHarness();
    await test.controller.openSmb();
    test.setSnapshot(
      terminalSnapshot({
        folder: { location: LOCATION, root: "/work", unavailable: "permission denied" },
      }),
    );
    await test.controller.observeAttempt();

    const surfaces = test.controller.snapshot().attempt?.surfaces;
    expect(surfaces?.folderDenied).toEqual({
      reason: "permission denied",
      root: "/work",
    });
    expect(surfaces?.connectionFailure).toBeNull();
    expect(test.onOpened).not.toHaveBeenCalled();

    await test.controller.retryAttemptListing();
    expect(ids(test.commands).at(-1)).toBe("connections.attempt.retry_listing");

    test.controller.chooseFolder();
    expect(test.controller.snapshot().step).toBe("editor");
  });

  it("Save only writes the shortcut through one save_only attempt and stays in the editor", async () => {
    const test = editorHarness({
      auto_reconnect: false,
      host: "files.example",
      nickname: "alice@files.example",
      port: 2222,
      remote_root: "/work",
      type: "sftp",
      username: "alice",
    });
    test.controller.setSaveLocation(true);
    test.setSnapshot(
      terminalSnapshot(
        {
          action: "save_only",
          connection: {
            failure: "not_connected",
            outcome: "failed",
            reason: "Saved without connecting",
          },
          open: "not_requested",
          save: { id: "c-1", outcome: "saved" },
        },
        11,
      ),
    );

    await test.controller.saveOnly();

    expect(ids(test.commands)).toEqual(["connections.attempt.begin"]);
    expect(executed(test.commands[0]!).args).toMatchObject({
      action: "save_only",
      host: "files.example",
      kind: "sftp",
    });
    expect(executed(test.commands[0]!).args).not.toHaveProperty("pane");
    expect(test.controller.snapshot().announcement).toBe("Saved. Not connected.");
    expect(test.controller.snapshot().step).toBe("editor");
    expect(test.onOpened).not.toHaveBeenCalled();
  });

  it("hands an ambiguous mount to the existing choice overlay without a second connect", async () => {
    const test = editorHarness();
    test.setBeginError(
      apiError({ AmbiguousMount: { candidates } }, "several mounts match"),
    );

    await test.controller.openSmb();

    expect(test.controller.snapshot().mountChoice).toEqual(candidates);
    expect(ids(test.commands)).toEqual(["connections.attempt.begin"]);
    test.controller.dismissMountChoice();
    expect(test.controller.snapshot().mountChoice).toBeNull();
  });
});
