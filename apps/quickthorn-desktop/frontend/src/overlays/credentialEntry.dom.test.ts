/** @vitest-environment jsdom */
/**
 * Task 5.3 — the rendered sign-in step: Remember password arrives unchecked,
 * a rejected password keeps the one modal open with a retry and shows the
 * refusal in the step itself, and declining storage still connects.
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
  createConnectionsController,
  type ConnectionsController,
} from "./connections";
import {
  createSmbMountActionGate,
  createSmbMountAssistanceController,
} from "./smbMount";

const HOST = "files.example";
const USERNAME = "alice";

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

let dispose: (() => void) | undefined;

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

async function settle(): Promise<void> {
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
  await new Promise((resolve) => {
    setTimeout(resolve, 0);
  });
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
}

/** An endpoint whose empty password needs sign-in; `remembered` succeeds. */
function firstTimeEndpoint() {
  return async (command: Command): Promise<QueryResult | null> => {
    const call = executed(command);
    if (call.id !== "locations.connect") return null;
    const password = call.args?.password;
    if (password === "" || password == null) {
      throw apiError("CredentialMissing", "a password is required");
    }
    return null;
  };
}

function mountOverlay(onAttempt: (command: Command) => Promise<QueryResult | null>) {
  const commands: Command[] = [];
  const dispatch = vi.fn(async (command: Command): Promise<QueryResult | null> => {
    commands.push(command);
    return onAttempt(command);
  });
  const connections: ConnectionsController = createConnectionsController({
    query: async () => ({ Connections: [] }),
    dispatch,
  });
  const dialogController = createAddNetworkLocationDialogController(
    {
      ...defaultSftpNetworkLocationDraft(),
      host: HOST,
      nickname: "Files",
      username: USERNAME,
    },
    {
      connections,
      createSmbActionGate: createSmbMountActionGate,
      createSmbController: (host) =>
        createSmbMountAssistanceController(host, vi.fn()),
      executeCommand: vi.fn(async () => null),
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
  return { commands, connections, host };
}

/** Open the endpoint once so its sign-in step replaces the editor. */
async function openSignInStep() {
  const run = mountOverlay(firstTimeEndpoint());
  await settle();
  run.host
    .querySelector<HTMLButtonElement>('[data-testid="network-location-connect"]')!
    .click();
  await settle();
  return run;
}

function passwordInput(run: ReturnType<typeof mountOverlay>) {
  return run.host.querySelector<HTMLInputElement>(
    '[data-testid="network-location-password"]',
  )!;
}

function rememberBox(run: ReturnType<typeof mountOverlay>) {
  return run.host.querySelector<HTMLInputElement>(
    '[data-testid="network-location-store-password"]',
  )!;
}

function typePassword(run: ReturnType<typeof mountOverlay>, value: string) {
  const input = passwordInput(run);
  input.value = value;
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

function submit(run: ReturnType<typeof mountOverlay>) {
  run.host
    .querySelector<HTMLFormElement>(
      '[data-testid="network-location-password-prompt"]',
    )!
    .dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
}

describe("task 5.3 rendered sign-in step", () => {
  it("Remember password arrives unchecked and a declined store still connects", async () => {
    const run = await openSignInStep();
    expect(
      run.host.querySelector('[data-testid="network-location-password-prompt"]'),
    ).not.toBeNull();
    expect(rememberBox(run).checked).toBe(false);

    typePassword(run, "session-only");
    submit(run);
    await settle();

    expect(lastCommand(run.commands).args).toMatchObject({
      password: "session-only",
      store_password: false,
    });
    expect(
      run.host.querySelector('[data-testid="network-location-password-prompt"]'),
    ).toBeNull();
  });

  it("an explicit Remember password sends the consent flag", async () => {
    const run = await openSignInStep();
    const remember = rememberBox(run);
    remember.checked = true;
    remember.dispatchEvent(new Event("change", { bubbles: true }));
    typePassword(run, "remembered");
    submit(run);
    await settle();

    expect(lastCommand(run.commands).args).toMatchObject({
      password: "remembered",
      store_password: true,
    });
  });

  it("a rejected password keeps the same modal open with a retry and a cleared draft", async () => {
    const run = mountOverlay(async (command) => {
      const call = executed(command);
      if (call.id !== "locations.connect") return null;
      const password = call.args?.password;
      if (password === "" || password == null) {
        throw apiError("CredentialMissing", "a password is required");
      }
      throw apiError("Vfs", "authentication failed");
    });
    await settle();
    run.host
      .querySelector<HTMLButtonElement>('[data-testid="network-location-connect"]')!
      .click();
    await settle();

    typePassword(run, "wrong-once");
    submit(run);
    await settle();

    const step = run.host.querySelector(
      '[data-testid="network-location-password-prompt"]',
    );
    expect(step).not.toBeNull();
    expect(step!.textContent).toMatch(/not accepted/i);
    expect(run.host.querySelectorAll("dialog")).toHaveLength(1);
    // The refusal owns its message: neither the submitted secret nor the
    // provider's reason text is echoed into the step.
    expect(step!.textContent).not.toMatch(/wrong-once|authentication failed/);
    expect(
      run.host.querySelector(
        '[data-testid="network-location-password-rejected"]',
      ),
    ).not.toBeNull();
    // The secret leaves the field; the non-secret endpoint stays editable.
    expect(passwordInput(run).value).toBe("");
    expect(
      run.host.querySelector('[data-testid="network-location-password-submit"]'),
    ).not.toBeNull();
  });
});
