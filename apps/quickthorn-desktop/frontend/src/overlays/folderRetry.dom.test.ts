/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import { render } from "solid-js/web";
import type { Command, ConnectionAttemptSnapshot, QueryResult } from "../generated/api";
import { AddNetworkLocationOverlay } from "./AddNetworkLocationOverlay";
import { createAddNetworkLocationDialogController, defaultSftpNetworkLocationDraft } from "./addNetworkLocation";
import { createConnectionAttemptController } from "./connectionAttempt";
import { createConnectionsController } from "./connections";
import { createSmbMountActionGate, createSmbMountAssistanceController } from "./smbMount";

let dispose: (() => void) | undefined;
HTMLDialogElement.prototype.showModal ??= function () { this.open = true; };
HTMLDialogElement.prototype.close ??= function () { this.open = false; };
afterEach(() => { dispose?.(); dispose = undefined; document.body.innerHTML = ""; vi.useRealTimers(); });

async function settle() { for (let turn = 0; turn < 24; turn++) await Promise.resolve(); }

const denied: ConnectionAttemptSnapshot = {
  attempt: 701, generation: 9, registry_generation: 12, action: "connect_and_open", stage: "finished",
  endpoint: { kind: "sftp", host: "files.test", port: 22, username: "user", remote_root: "/denied" },
  terminal: { stage: "finished", connection: { outcome: "connected", location: "owned-mount" }, open: "intent_stale", folder: { location: "owned-mount", root: "/denied", unavailable: "folder denied" } },
};

function mountRetry() {
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
  let snapshot = structuredClone(denied);
  const commands: Command[] = [];
  const replies: (() => void)[] = [];
  const dispatch = async (command: Command): Promise<QueryResult | null> => {
    commands.push(command);
    await new Promise<void>(resolve => replies.push(resolve));
    snapshot = { ...denied, registry_generation: 13, stage: "opening", pending: { subscribers: 1 }, terminal: undefined };
    return null;
  };
  const query = vi.fn(async (): Promise<QueryResult> => ({ ConnectionAttempt: snapshot }));
  const attempts = createConnectionAttemptController({ dispatch, query, initialAttempt: denied.attempt });
  const connections = createConnectionsController({ dispatch, query: async () => ({ Connections: [] }) });
  const onOpened = vi.fn();
  const initialDraft = { ...defaultSftpNetworkLocationDraft(), host: "files.test", username: "user" };
  const dialog = createAddNetworkLocationDialogController(initialDraft, {
    attempts, connections, onOpened,
    createSmbActionGate: createSmbMountActionGate,
    createSmbController: host => createSmbMountAssistanceController(host, vi.fn()),
    executeCommand: vi.fn(async () => null),
  });
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => AddNetworkLocationOverlay({ controller: connections, attempts, dialogController: dialog, initialAttempt: denied.attempt, initialDraft, onClose: () => undefined }), host);
  return { host, dialog, commands, onOpened, query, reply: () => replies.splice(0).forEach(resolve => resolve()), setSnapshot: (next: ConnectionAttemptSnapshot) => { snapshot = next; } };
}

it("rendered Retry listing disables duplicate admission and the actual overlay poll observes the folder outcome", async () => {
  const test = mountRetry(); await settle();
  const button = test.host.querySelector<HTMLButtonElement>('[data-testid="network-location-retry-listing"]')!;
  expect(button).not.toBeNull();
  button.click(); await settle();
  const disabledDuringAdmission = button.disabled;
  // Exercise the same actual adapter while its first dispatch is held.
  const duplicate = test.dialog.retryAttemptListing();
  test.reply(); await duplicate; await settle();
  const pending = test.dialog.snapshot();
  const openedWhilePending = test.onOpened.mock.calls.length;
  const pendingDuplicate = test.dialog.retryAttemptListing();
  test.reply(); await pendingDuplicate; await settle();
  test.setSnapshot({ ...denied, registry_generation: 14, terminal: { ...denied.terminal!, folder: { location: "owned-mount", root: "/denied", unavailable: "still denied by provider" } } });
  await vi.advanceTimersByTimeAsync(200); await settle();
  expect(disabledDuringAdmission).toBe(true);
  expect(test.commands).toEqual([{ Execute: { id: "connections.attempt.retry_listing", args: { attempt: denied.attempt } } }]);
  expect(pending.step).toBe("connecting");
  expect(pending.attempt?.pending).toBe(true);
  expect(pending.attempt?.outcomes).toBeNull();
  expect(openedWhilePending).toBe(0);
  expect(test.host.querySelector('[data-testid="network-location-folder-denied"]')?.textContent).toContain("still denied by provider");
  expect(test.onOpened).not.toHaveBeenCalled();
  expect(test.dialog.snapshot().attempt?.surfaces?.connectionFailure).toBeNull();
});

it("the existing connecting poll observes recovery without another begin or opening the stale tab", async () => {
  const test = mountRetry(); await settle();
  test.host.querySelector<HTMLButtonElement>('[data-testid="network-location-retry-listing"]')!.click();
  test.reply(); await settle();
  expect(test.onOpened).not.toHaveBeenCalled();
  test.setSnapshot({ ...denied, registry_generation: 14, terminal: { ...denied.terminal!, folder: { location: "owned-mount", root: "/denied" } } });
  await vi.advanceTimersByTimeAsync(200); await settle();
  expect(test.onOpened).toHaveBeenCalledTimes(1);
  expect(test.commands).toEqual([{ Execute: { id: "connections.attempt.retry_listing", args: { attempt: denied.attempt } } }]);
  expect(test.dialog.snapshot().attempt?.outcomes?.open).toBe("intent_stale");
  expect(test.dialog.snapshot().attempt?.outcomes?.connection).toEqual(denied.terminal!.connection);
});
