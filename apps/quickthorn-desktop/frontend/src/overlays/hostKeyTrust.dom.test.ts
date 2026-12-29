/** @vitest-environment jsdom */
/**
 * Task 5.2 — one modal, one active step, real host-key evidence.
 *
 * The controller tests below prove the prompt is built from the typed error
 * payload (host, port, algorithm, complete fingerprint) and never from message
 * text. The rendered tests prove what the panel actually shows and does: the
 * trust step replaces the editor step inside the same single dialog, its Copy
 * control copies the complete received fingerprint, "Trust and connect"
 * re-dispatches the same attempt with `accept_new_host_key`, a changed key has
 * no accept affordance at all, and Escape aborts the innermost step back to its
 * invoker instead of closing the modal or stacking a second dialog.
 *
 * These claims cannot be made against the controller's snapshot alone: a
 * snapshot can carry every field while the step still renders behind a hidden
 * dialog, which is exactly the stacked-dialog regression this guards.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { render } from "solid-js/web";

import { CoreError } from "../api";
import type { ApiError, Command, QueryResult } from "../generated/api";
import {
  createAddNetworkLocationDialogController,
  defaultSftpNetworkLocationDraft,
} from "./addNetworkLocation";
import { AddNetworkLocationOverlay } from "./AddNetworkLocationOverlay";
import {
  canAcceptHostKey,
  createConnectionsController,
  hostKeyPromptFromError,
  type ConnectionsController,
} from "./connections";
import {
  createSmbMountActionGate,
  createSmbMountAssistanceController,
} from "./smbMount";

const HOST = "devbox.local";
const PORT = 22;
// The presented key exactly as core reports it — never a mockup byte string.
const ALGORITHM = "ssh-ed25519";
const FINGERPRINT =
  "SHA256:K7m9v2Q4n8R1s6T3u5W0x9Y2z4A7b1C6d8E0f3G5h2J";

function apiError(
  kind: ApiError["kind"],
  reason = "prose that must never be parsed as trust evidence",
): CoreError {
  return new CoreError({ kind, reason, target: null, action: null });
}

const untrustedKind = {
  HostKeyUntrusted: {
    host: HOST,
    port: PORT,
    algorithm: ALGORITHM,
    fingerprint: FINGERPRINT,
  },
} as const;

const mismatchKind = {
  HostKeyMismatch: {
    host: HOST,
    port: PORT,
    algorithm: ALGORITHM,
    fingerprint: FINGERPRINT,
  },
} as const;

describe("the typed host-key payload is the only trust evidence", () => {
  it("carries the actual algorithm and complete fingerprint off HostKeyUntrusted", () => {
    const prompt = hostKeyPromptFromError(apiError(untrustedKind));
    expect(prompt).toEqual({
      kind: "untrusted",
      host: HOST,
      port: PORT,
      algorithm: ALGORITHM,
      fingerprint: FINGERPRINT,
    });
    expect(canAcceptHostKey(prompt!)).toBe(true);
  });

  it("carries the received key off HostKeyMismatch and keeps it unacceptable", () => {
    const prompt = hostKeyPromptFromError(apiError(mismatchKind));
    expect(prompt).toEqual({
      kind: "mismatch",
      host: HOST,
      port: PORT,
      algorithm: ALGORITHM,
      fingerprint: FINGERPRINT,
    });
    expect(canAcceptHostKey(prompt!)).toBe(false);
  });

  it("does not mine a fingerprint or algorithm out of the reason text", () => {
    const err = apiError(
      "Vfs",
      `HostKeyUntrusted ${ALGORITHM} ${FINGERPRINT} accept-new`,
    );
    expect(hostKeyPromptFromError(err)).toBeNull();
  });
});

let dispose: (() => void) | undefined;

/**
 * jsdom 29's `HTMLDialogElement` ships only the `open` attribute — no
 * `showModal`/`close`. The component deliberately drives the native API (the
 * Playwright e2e owns the real webview path), so these rendered tests install
 * the minimal native-shaped shim only when it is missing: `showModal` opens the
 * element and `close` closes it and fires `close`, which is what the overlay's
 * `onClose` contract depends on.
 */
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

afterEach(() => {
  dispose?.();
  dispose = undefined;
  document.body.innerHTML = "";
});

/** Let the controller's dispatched promises and the panel's effects settle. */
async function settle(): Promise<void> {
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
  await new Promise((resolve) => {
    setTimeout(resolve, 0);
  });
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
}

function mountOverlay(
  onAttempt: (command: Command) => Promise<QueryResult | null>,
) {
  const commands: Command[] = [];
  const dispatch = vi.fn(async (command: Command): Promise<QueryResult | null> => {
    commands.push(command);
    return onAttempt(command);
  });
  const connections: ConnectionsController = createConnectionsController({
    query: async () => ({ Connections: [] }),
    dispatch,
  });
  const writeClipboard = vi.fn<(text: string) => Promise<void>>(
    async () => undefined,
  );
  const dialogController = createAddNetworkLocationDialogController(
    {
      ...defaultSftpNetworkLocationDraft(),
      host: HOST,
      username: "irena",
      nickname: "Work",
    },
    {
      connections,
      createSmbActionGate: createSmbMountActionGate,
      createSmbController: (host) =>
        createSmbMountAssistanceController(host, vi.fn()),
      executeCommand: vi.fn(async () => null),
      writeClipboard,
    },
  );
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(
    () =>
      AddNetworkLocationOverlay({
        controller: connections,
        dialogController,
        onClose: () => undefined,
      }),
    host,
  );
  return { commands, connections, dialogController, host, writeClipboard };
}

/** The dispatched `Execute` call, or null for a non-execute command. */
function executed(
  command: Command,
): { id: string; args?: Record<string, unknown> } | null {
  if (typeof command !== "object" || command === null || !("Execute" in command)) {
    return null;
  }
  return command.Execute;
}

/** Every attempt this dialog dispatched as `locations.connect`, in order. */
function connectAttempts(commands: Command[]) {
  const attempts: { id: string; args?: Record<string, unknown> }[] = [];
  for (const command of commands) {
    const call = executed(command);
    if (call?.id === "locations.connect") attempts.push(call);
  }
  return attempts;
}

/** An unknown key refuses the attempt, and trusting it then needs a password. */
function untrustedThenPassword(): (
  command: Command,
) => Promise<QueryResult | null> {
  return async (command) => {
    const args = executed(command)?.args ?? {};
    if (!args.accept_new_host_key) throw apiError(untrustedKind);
    throw apiError("CredentialMissing", "a password is required");
  };
}

async function openTrustStep() {
  const run = mountOverlay(untrustedThenPassword());
  await settle();
  run.host
    .querySelector<HTMLButtonElement>(
      '[data-testid="network-location-connect"]',
    )!
    .click();
  await settle();
  return run;
}

describe("a first-seen key is a real trust step", () => {
  it("shows the actual algorithm and complete fingerprint with Copy before any credential is used", async () => {
    const run = await openTrustStep();

    const root = run.host.querySelector(
      '[data-testid="network-location-host-key"]',
    );
    expect(root).not.toBeNull();
    expect(root!.textContent).toContain(HOST);
    expect(root!.textContent).toContain(String(PORT));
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

    // One dialog, one active step: the editor is not sitting behind the prompt.
    expect(run.host.querySelectorAll("dialog")).toHaveLength(1);
    expect(
      run.host.querySelector('[data-testid="network-location-address"]'),
    ).toBeNull();

    const accept = run.host.querySelector<HTMLButtonElement>(
      '[data-testid="network-location-host-key-accept"]',
    );
    expect(accept?.textContent).toContain("Trust and connect");
    // Focus belongs to the step that owns the decision.
    expect(document.activeElement).toBe(accept);
  });

  it("Copy copies the complete received fingerprint, not a shortened form", async () => {
    const run = await openTrustStep();

    run.host
      .querySelector<HTMLButtonElement>(
        '[data-testid="network-location-host-key-copy"]',
      )!
      .click();
    await settle();

    expect(run.writeClipboard).toHaveBeenCalledTimes(1);
    expect(run.writeClipboard).toHaveBeenCalledWith(FINGERPRINT);
  });

  it("Trust and connect re-dispatches the same attempt with accept_new_host_key and the same modal changes step", async () => {
    const run = await openTrustStep();

    const before = connectAttempts(run.commands);
    expect(before).toHaveLength(1);
    expect(before[0]!.args).toMatchObject({
      accept_new_host_key: false,
      host: HOST,
      password: "",
      store_password: false,
      username: "irena",
    });

    run.host
      .querySelector<HTMLButtonElement>(
        '[data-testid="network-location-host-key-accept"]',
      )!
      .click();
    await settle();

    const attempts = connectAttempts(run.commands);
    expect(attempts).toHaveLength(2);
    expect(attempts[1]!.args).toMatchObject({
      accept_new_host_key: true,
      host: HOST,
      password: "",
      store_password: false,
      username: "irena",
    });

    // The same modal, now on its sign-in step — no hidden trust step retained.
    expect(
      run.host.querySelector('[data-testid="network-location-host-key"]'),
    ).toBeNull();
    expect(
      run.host.querySelector(
        '[data-testid="network-location-password-prompt"]',
      ),
    ).not.toBeNull();
    expect(run.host.querySelectorAll("dialog")).toHaveLength(1);
    expect(run.connections.snapshot().hostKeyPrompt).toBeNull();
    expect(document.activeElement).toBe(
      run.host.querySelector('[data-testid="network-location-password"]'),
    );
  });

  it("Escape aborts the trust step back to the editor, keeps the dialog open and returns focus to the invoker", async () => {
    const run = await openTrustStep();
    const dialog = run.host.querySelector("dialog")!;

    const cancel = new Event("cancel", { cancelable: true });
    dialog.dispatchEvent(cancel);
    await settle();

    expect(cancel.defaultPrevented).toBe(true);
    expect(dialog.open).toBe(true);
    expect(run.connections.snapshot().hostKeyPrompt).toBeNull();
    expect(
      run.host.querySelector('[data-testid="network-location-host-key"]'),
    ).toBeNull();
    expect(
      run.host.querySelector('[data-testid="network-location-address"]'),
    ).not.toBeNull();
    expect(document.activeElement).toBe(
      run.host.querySelector('[data-testid="network-location-connect"]'),
    );
    // Aborting must not silently retry the attempt.
    expect(run.commands).toHaveLength(1);
  });
});

describe("a changed key is a refusal with no accept affordance", () => {
  it("renders the refusal and only a close action", async () => {
    const run = mountOverlay(async () => {
      throw apiError(mismatchKind, "REMOTE HOST IDENTIFICATION HAS CHANGED");
    });
    await settle();
    run.host
      .querySelector<HTMLButtonElement>(
        '[data-testid="network-location-connect"]',
      )!
      .click();
    await settle();

    const root = run.host.querySelector(
      '[data-testid="network-location-host-key"]',
    );
    expect(root).not.toBeNull();
    expect(root!.textContent).toContain(HOST);
    expect(root!.textContent).toMatch(/Connection\s+refused/);
    expect(
      run.host.querySelector(
        '[data-testid="network-location-host-key-fingerprint"]',
      )?.textContent,
    ).toBe(FINGERPRINT);

    expect(
      run.host.querySelector('[data-testid="network-location-host-key-accept"]'),
    ).toBeNull();
    expect(
      run.host.querySelector(
        '[data-testid="network-location-host-key-close"]',
      ),
    ).not.toBeNull();
    // One refusal, no retry: a mismatch must never re-dispatch by itself.
    expect(run.commands).toHaveLength(1);
    expect(executed(run.commands[0]!)!.args).toMatchObject({
      accept_new_host_key: false,
    });
  });

  it("Escape on the editor step still lets the native dialog close", async () => {
    const run = mountOverlay(async () => null);
    await settle();
    const dialog = run.host.querySelector("dialog")!;

    const cancel = new Event("cancel", { cancelable: true });
    dialog.dispatchEvent(cancel);

    expect(cancel.defaultPrevented).toBe(false);
  });
});
