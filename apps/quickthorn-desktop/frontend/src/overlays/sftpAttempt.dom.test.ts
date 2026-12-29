/** @vitest-environment jsdom */
/**
 * RG-6 — SFTP connect uses the observed attempt, so typed stages, the sign-in
 * step, the trust step and the outcome halves apply to both protocols. The
 * attempt's terminal carries a typed host-key failure with the real algorithm
 * and complete fingerprint; nothing is parsed out of prose.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { render } from "solid-js/web";

import type {
  Command,
  ConnectionAttemptSnapshot,
  ConnectionInfo,
  ConnectionOutcome,
  Query,
  QueryResult,
} from "../generated/api";
import {
  createAddNetworkLocationDialogController,
  defaultSftpNetworkLocationDraft,
  type AddNetworkLocationDialogController,
} from "./addNetworkLocation";
import { AddNetworkLocationOverlay } from "./AddNetworkLocationOverlay";
import { editLocationDraft } from "./savedLocationDrafts";
import {
  createConnectionAttemptController,
  type ConnectionAttemptController,
} from "./connectionAttempt";
import {
  createConnectionsController,
  type ConnectionsController,
} from "./connections";
import {
  createSmbMountActionGate,
  createSmbMountAssistanceController,
} from "./smbMount";

const HOST = "devbox.local";
const USERNAME = "irena";
const ALGORITHM = "ssh-ed25519";
const FINGERPRINT = "SHA256:K7m9v2Q4n8R1s6T3u5W0x9Y2z4A7b1C6d8E0f3G5h2J";

function snapshotWith(connection: ConnectionOutcome): ConnectionAttemptSnapshot {
  return {
    action: "connect_and_open",
    attempt: 11,
    endpoint: {
      host: HOST,
      kind: "sftp",
      port: 22,
      remote_root: "/",
      username: USERNAME,
    },
    generation: 1,
    registry_generation: 1,
    stage: "finished",
    terminal: {
      connection,
      open: "not_connected",
      stage: "finished",
    },
  };
}

const credentialsRequired = () =>
  snapshotWith({
    outcome: "failed",
    failure: "credentials_required",
    reason: "no credential for irena@devbox.local:22",
  });

const hostKeyUntrusted = () =>
  snapshotWith({
    outcome: "failed",
    failure: "host_key_untrusted",
    reason: "the SSH host key is not trusted yet",
    host_key: {
      host: HOST,
      port: 22,
      algorithm: ALGORITHM,
      fingerprint: FINGERPRINT,
    },
  });

const dialogPrototype = HTMLDialogElement.prototype as HTMLDialogElement & {
  showModal?: () => void;
  close?: () => void;
};
if (typeof dialogPrototype.showModal !== "function") {
  dialogPrototype.showModal = function showModal(this: HTMLDialogElement) {
    this.open = true;
  };
  dialogPrototype.close = function close(this: HTMLDialogElement) {
    this.open = false;
    this.dispatchEvent(new Event("close"));
  };
}

let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  dispose = undefined;
  document.body.innerHTML = "";
});

async function settle(): Promise<void> {
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
}

function harness() {
  const commands: Command[] = [];
  const writeClipboard = vi.fn(async () => undefined);
  let snapshot: ConnectionAttemptSnapshot | null = null;

  const dispatch = vi.fn(async (command: Command): Promise<QueryResult | null> => {
    commands.push(command);
    return null;
  });
  const query = vi.fn(async (request: Query): Promise<QueryResult> => {
    if (typeof request === "object" && "ConnectionAttempt" in request) {
      return { ConnectionAttempt: snapshot };
    }
    throw new Error(`unexpected query ${JSON.stringify(request)}`);
  });

  const attempts: ConnectionAttemptController = createConnectionAttemptController({
    dispatch,
    nextAttemptId: () => 11,
    query,
  });
  const connections: ConnectionsController = createConnectionsController({
    dispatch,
    query: async () => ({ Connections: [] }),
  });
  const dialogController: AddNetworkLocationDialogController =
    createAddNetworkLocationDialogController(
      {
        ...defaultSftpNetworkLocationDraft(),
        host: HOST,
        nickname: "Work",
        port: 22,
        username: USERNAME,
      },
      {
        attempts,
        connections,
        createSmbActionGate: createSmbMountActionGate,
        createSmbController: (host) => createSmbMountAssistanceController(host, vi.fn()),
        executeCommand: vi.fn(async () => null),
        pane: "left",
        writeClipboard,
      },
    );

  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(
    () =>
      AddNetworkLocationOverlay({
        attempts,
        controller: connections,
        dialogController,
        onClose: () => undefined,
        pane: "left",
      }),
    host,
  );
  return {
    commands,
    dialogController,
    host,
    setSnapshot: (next: ConnectionAttemptSnapshot | null) => {
      snapshot = next;
    },
    writeClipboard,
  };
}

function beginArgs(commands: Command[]) {
  return commands
    .map(
      (command) =>
        (command as { Execute?: { id: string; args?: Record<string, unknown> } })
          .Execute,
    )
    .filter((call): call is { id: string; args?: Record<string, unknown> } =>
      call?.id === "connections.attempt.begin",
    )
    .map((call) => call.args);
}

describe("RG-6 SFTP connect is an observed attempt", () => {
  it("begins the attempt instead of the routed connect and takes the password through it", async () => {
    const run = harness();
    await settle();
    run.host
      .querySelector<HTMLButtonElement>('[data-testid="network-location-connect"]')!
      .click();
    await settle();

    const first = beginArgs(run.commands);
    expect(first).toHaveLength(1);
    expect(first[0]).toMatchObject({
      action: "connect_and_open",
      host: HOST,
      kind: "sftp",
      pane: "left",
      port: 22,
      username: USERNAME,
    });
    expect(first[0]).not.toHaveProperty("password");

    // The terminal asks for a credential: the same dialog shows its sign-in
    // step. The mounted editor re-reads the typed attempt on its short poll.
    run.setSnapshot(credentialsRequired());
    await vi.waitFor(() => {
      expect(
        run.host.querySelector(
          '[data-testid="network-location-password-prompt"]',
        ),
      ).not.toBeNull();
    });

    const input = run.host.querySelector<HTMLInputElement>(
      '[data-testid="network-location-password"]',
    )!;
    input.value = "remembered";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    const remember = run.host.querySelector<HTMLInputElement>(
      '[data-testid="network-location-store-password"]',
    )!;
    remember.checked = true;
    remember.dispatchEvent(new Event("change", { bubbles: true }));
    await settle();
    run.host
      .querySelector<HTMLFormElement>(
        '[data-testid="network-location-password-prompt"]',
      )!
      .dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();

    const all = beginArgs(run.commands);
    expect(all).toHaveLength(2);
    expect(all[1]).toMatchObject({
      host: HOST,
      kind: "sftp",
      password: "remembered",
      store_secret: true,
      username: USERNAME,
    });
    // Never the routed synchronous connect: one lifecycle for both protocols.
    expect(
      run.commands.some(
        (command) =>
          (command as { Execute?: { id: string } }).Execute?.id === "locations.connect",
      ),
    ).toBe(false);
  });

  it("keeps a refused password in its own step without echoing the provider reason", async () => {
    const run = harness();
    await settle();
    run.host
      .querySelector<HTMLButtonElement>('[data-testid="network-location-connect"]')!
      .click();
    await settle();

    run.setSnapshot(credentialsRequired());
    await vi.waitFor(() => {
      expect(
        run.host.querySelector('[data-testid="network-location-password-prompt"]'),
      ).not.toBeNull();
    });
    const input = run.host.querySelector<HTMLInputElement>(
      '[data-testid="network-location-password"]',
    )!;
    input.value = "wrong-once";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    // The re-begun attempt settles as a provider refusal; the sign-in step owns
    // that answer.
    run.setSnapshot(
      snapshotWith({
        outcome: "failed",
        failure: "provider",
        reason: "authentication failed: server said wrong-once",
      }),
    );
    run.host
      .querySelector<HTMLFormElement>(
        '[data-testid="network-location-password-prompt"]',
      )!
      .dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();

    const prompt = run.host.querySelector(
      '[data-testid="network-location-password-prompt"]',
    )!;
    expect(prompt).not.toBeNull();
    expect(prompt.textContent).toMatch(/not accepted/i);
    expect(prompt.textContent).not.toMatch(/wrong-once|authentication failed/);
  });

  it("raises the trust step from the attempt's typed evidence and re-begins on trust", async () => {
    const run = harness();
    await settle();
    run.host
      .querySelector<HTMLButtonElement>('[data-testid="network-location-connect"]')!
      .click();
    await settle();

    run.setSnapshot(hostKeyUntrusted());
    await vi.waitFor(() => {
      expect(
        run.host.querySelector(
          '[data-testid="network-location-host-key-algorithm"]',
        )?.textContent,
      ).toBe(ALGORITHM);
    });
    await settle();

    expect(
      run.host.querySelector(
        '[data-testid="network-location-host-key-algorithm"]',
      )?.textContent,
    ).toBe(ALGORITHM);
    expect(
      run.host.querySelector(
        '[data-testid="network-location-host-key-fingerprint"]',
      )?.textContent,
    ).toBe(FINGERPRINT);
    expect(run.host.querySelectorAll("dialog")).toHaveLength(1);
    // Focus belongs to the step that owns the decision.
    expect(document.activeElement).toBe(
      run.host.querySelector('[data-testid="network-location-host-key-accept"]'),
    );

    run.host
      .querySelector<HTMLButtonElement>(
        '[data-testid="network-location-host-key-copy"]',
      )!
      .click();
    await settle();
    expect(run.writeClipboard).toHaveBeenCalledWith(FINGERPRINT);

    run.host
      .querySelector<HTMLButtonElement>(
        '[data-testid="network-location-host-key-accept"]',
      )!
      .click();
    await settle();

    const all = beginArgs(run.commands);
    expect(all).toHaveLength(2);
    expect(all[1]).toMatchObject({ accept_new_host_key: true, host: HOST, kind: "sftp" });
  });
});

/**
 * RG3-R2: an SFTP saved Edit opens the shared editor addressed by the stable
 * record id. The old `loadSaved` lookup filtered to `kind === "smb"`, so every
 * SFTP Edit showed a false "no longer exists" error; this pins the fix at the
 * user-visible surface and proves Save dispatches the id-addressed update.
 */
describe("RG3-R2 SFTP saved Edit loads its record and updates by id", () => {
  it("shows no missing-record error and dispatches connections.update {id}", async () => {
    const commands: Command[] = [];
    const saved: ConnectionInfo = {
      auto_reconnect: false,
      availability: "Unknown",
      connected: false,
      credential_present: true,
      host: HOST,
      id: "c-record-sftp",
      kind: "sftp",
      location_id: `loc:sftp:${USERNAME}@${HOST}:22/`,
      nickname: "Work",
      port: 22,
      remote_root: "/",
      username: USERNAME,
    };
    const dispatch = vi.fn(
      async (command: Command): Promise<QueryResult | null> => {
        commands.push(command);
        return null;
      },
    );
    const connections: ConnectionsController = createConnectionsController({
      dispatch,
      query: async () => ({ Connections: [saved] }) as QueryResult,
    });
    const attempts: ConnectionAttemptController = createConnectionAttemptController({
      dispatch,
      nextAttemptId: () => 11,
      query: async () => ({ ConnectionAttempt: null }) as QueryResult,
    });
    const dialogController = createAddNetworkLocationDialogController(
      editLocationDraft(saved),
      {
        attempts,
        connections,
        createSmbActionGate: createSmbMountActionGate,
        createSmbController: (host) =>
          createSmbMountAssistanceController(host, vi.fn()),
        executeCommand: async (id: string, args?: Record<string, unknown>) => {
          commands.push({ Execute: { id, args } } as Command);
          return null;
        },
        pane: "left",
        writeClipboard: vi.fn(async () => undefined),
      },
    );

    const host = document.createElement("div");
    document.body.append(host);
    const dispose = render(
      () =>
        AddNetworkLocationOverlay({
          attempts,
          controller: connections,
          dialogController,
          onClose: () => undefined,
          pane: "left",
        }),
      host,
    );
    try {
      await settle();
      expect(host.textContent).not.toContain("no longer exists");
      expect(
        host.querySelector('[data-testid="network-location-address"]'),
      ).not.toBeNull();

      const saveLocation = host.querySelector<HTMLInputElement>(
        '[data-testid="network-location-save-location"]',
      );
      if (saveLocation && !saveLocation.checked) {
        saveLocation.click();
        await settle();
      }
      host
        .querySelector<HTMLButtonElement>(
          '[data-testid="network-location-save-only"]',
        )!
        .click();
      await settle();

      const update = commands.find(
        (command) =>
          (command as { Execute?: { id: string } }).Execute?.id ===
          "connections.update",
      ) as { Execute: { args: { id: string } } } | undefined;
      expect(update?.Execute.args.id).toBe(saved.id);
      expect(
        commands.some(
          (command) =>
            (command as { Execute?: { id: string } }).Execute?.id ===
            "connections.save",
        ),
      ).toBe(false);
    } finally {
      dispose();
      host.remove();
    }
  });
});

describe("sftp-key-agent-sign-in: the connect form offers the sign-in method", () => {
  function setValue(run: ReturnType<typeof harness>, testid: string, value: string, event: string) {
    const field = run.host.querySelector<HTMLInputElement | HTMLSelectElement>(
      `[data-testid="${testid}"]`,
    )!;
    field.value = value;
    field.dispatchEvent(new Event(event, { bubbles: true }));
  }
  const connect = (run: ReturnType<typeof harness>) =>
    run.host
      .querySelector<HTMLButtonElement>('[data-testid="network-location-connect"]')!
      .click();

  it("agent sign-in begins with auth=agent and carries no secret or consent", async () => {
    const run = harness();
    await settle();
    setValue(run, "network-location-auth", "agent", "change");
    await settle();
    expect(
      run.host.querySelector('[data-testid="network-location-key-file"]'),
    ).toBeNull();
    connect(run);
    await settle();

    const begins = beginArgs(run.commands);
    expect(begins).toHaveLength(1);
    expect(begins[0]).toMatchObject({ auth: "agent", host: HOST, kind: "sftp" });
    expect(begins[0]).not.toHaveProperty("password");
    expect(begins[0]).not.toHaveProperty("store_secret");
    expect(begins[0]).not.toHaveProperty("key_file");
  });

  it("key sign-in needs the key file, sends it, and asks for a passphrase", async () => {
    const run = harness();
    await settle();
    setValue(run, "network-location-auth", "key", "change");
    await settle();

    // No key file yet: nothing is dispatched.
    connect(run);
    await settle();
    expect(beginArgs(run.commands)).toHaveLength(0);

    setValue(run, "network-location-key-file", "/home/irena/.ssh/id_ed25519", "input");
    await settle();
    connect(run);
    await settle();
    const first = beginArgs(run.commands);
    expect(first).toHaveLength(1);
    expect(first[0]).toMatchObject({
      auth: "key",
      key_file: "/home/irena/.ssh/id_ed25519",
    });
    expect(first[0]).not.toHaveProperty("password");

    // An encrypted key: the sign-in step asks for the passphrase by name.
    run.setSnapshot(credentialsRequired());
    await vi.waitFor(() => {
      expect(
        run.host.querySelector('[data-testid="network-location-password-prompt"]'),
      ).not.toBeNull();
    });
    const prompt = run.host.querySelector<HTMLFormElement>(
      '[data-testid="network-location-password-prompt"]',
    )!;
    expect(prompt.textContent).toContain("Passphrase for key file");
    expect(prompt.textContent).not.toContain("Password");

    setValue(run, "network-location-password", "unlock", "input");
    await settle();
    prompt.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    const all = beginArgs(run.commands);
    expect(all).toHaveLength(2);
    expect(all[1]).toMatchObject({
      auth: "key",
      key_file: "/home/irena/.ssh/id_ed25519",
      password: "unlock",
    });
  });
});
