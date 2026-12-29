/** @vitest-environment jsdom */
/**
 * Group-5 review fixes on the saved manager's own surfaces:
 *
 * - RG-1: the SFTP password prompt carries an unchecked-by-default Remember
 *   password choice; the dispatched command's `store_password` reflects it and
 *   is never a hardcoded consent.
 * - RG-4: a first-seen (or changed) host key shows the real algorithm and the
 *   complete fingerprint with Copy.
 * - The manager's rejected-password step says a password was refused.
 * - RG-2: a connect whose keychain write failed keeps the mount usable and
 *   reports the credential as **not stored** with its own reason and a Retry
 *   that writes only the keychain half.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { render } from "solid-js/web";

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
  type ConnectionsController,
} from "./connections";
import { ConnectionsOverlay } from "./ConnectionsOverlay";

const HOST = "cold.example";
const ALGORITHM = "ssh-ed25519";
const FINGERPRINT = "SHA256:K7m9v2Q4n8R1s6T3u5W0x9Y2z4A7b1C6d8E0f3G5h2J";

function conn(
  partial: Partial<ConnectionInfo> & Pick<ConnectionInfo, "nickname">,
): ConnectionInfo {
  return {
    id: partial.id ?? `c-${partial.nickname}`,
    nickname: partial.nickname,
    kind: partial.kind ?? "sftp",
    host: partial.host ?? HOST,
    port: partial.port ?? 22,
    username: partial.username ?? "u",
    remote_root: partial.remote_root ?? "/",
    auto_reconnect: partial.auto_reconnect ?? false,
    availability: partial.availability ?? "Unknown",
    location_id: partial.location_id ?? "loc:sftp:u@cold.example:22/",
    connected: partial.connected ?? false,
    credential_present: partial.credential_present ?? false,
  };
}

function apiError(kind: ApiError["kind"], reason = "test"): CoreError {
  return new CoreError({ kind, reason, target: null, action: null });
}

function failedKeychain(reason: string) {
  return {
    action: "connect_and_open" as const,
    attempt: 41,
    endpoint: { host: HOST, kind: "sftp" as const, port: 22, username: "u" },
    generation: 1,
    registry_generation: 1,
    stage: "finished" as const,
    terminal: {
      connection: { outcome: "connected" as const, location: "loc:sftp:u@cold.example:22/" },
      keychain: { outcome: "failed" as const, reason },
      open: "not_requested" as const,
      stage: "finished" as const,
    },
  };
}

function windowResult(
  terminal: ReturnType<typeof failedKeychain>[],
): ConnectionAttemptsResult {
  return {
    status: "window",
    generation: 1,
    len: 8,
    offset: 0,
    pending: [],
    pending_total: 0,
    terminal,
    terminal_total: terminal.length,
    truncated: false,
  };
}

function harness(
  options: {
    record?: ConnectionInfo;
    connectError?: unknown;
    keychainFailure?: string | null;
  } = {},
) {
  const record = options.record ?? conn({ nickname: "cold" });
  const commands: Command[] = [];
  let keychainFailure = options.keychainFailure ?? null;

  const query = vi.fn(async (q: Query): Promise<QueryResult> => {
    if (q === "Connections") return { Connections: [{ ...record }] };
    if (typeof q === "object" && "ConnectionAttempts" in q) {
      const requested = q.ConnectionAttempts.query ?? {};
      return {
        ConnectionAttempts: windowResult(
          keychainFailure != null && (requested.len ?? 0) > 0
            ? [failedKeychain(keychainFailure)]
            : [],
        ),
      };
    }
    throw new Error(`unexpected query ${JSON.stringify(q)}`);
  });

  const dispatch = vi.fn(async (c: Command): Promise<QueryResult | null> => {
    commands.push(c);
    const call = (c as { Execute?: { id: string; args?: Record<string, unknown> } })
      .Execute;
    if (call == null) return null;
    if (call.id === "connections.connect" && options.connectError != null) {
      throw options.connectError;
    }
    if (call.id === "locations.connect" && options.connectError != null) {
      throw options.connectError;
    }
    if (call.id === "connections.attempt.retry_keychain") {
      keychainFailure = null;
    }
    return null;
  });

  return { commands, dispatch, query, controller: createConnectionsController({ dispatch, query }) };
}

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

const mounted: Array<() => void> = [];
afterEach(() => {
  while (mounted.length > 0) mounted.pop()!();
  document.body.innerHTML = "";
});

function mount(controller: ConnectionsController, writeClipboard?: (t: string) => Promise<void>) {
  const host = document.createElement("div");
  document.body.append(host);
  mounted.push(
    render(
      () =>
        ConnectionsOverlay({
          controller,
          onClose: () => undefined,
          writeClipboard,
        }),
      host,
    ),
  );
  return host;
}

async function settle(): Promise<void> {
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
}

async function click(testid: string): Promise<void> {
  const el = document.querySelector<HTMLElement>(`[data-testid="${testid}"]`);
  expect(el, `missing ${testid}`).not.toBeNull();
  el!.click();
  await settle();
}

function setValue(testid: string, value: string): void {
  const input = document.querySelector<HTMLInputElement>(
    `[data-testid="${testid}"]`,
  )!;
  input.value = value;
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

function toggle(testid: string, checked: boolean): void {
  const input = document.querySelector<HTMLInputElement>(
    `[data-testid="${testid}"]`,
  )!;
  input.checked = checked;
  input.dispatchEvent(new Event("change", { bubbles: true }));
}

function submittedCommand(commands: Command[], id: string) {
  return commands
    .map((c) => (c as { Execute?: { id: string; args?: Record<string, unknown> } }).Execute)
    .find((call) => call?.id === id);
}

async function openPasswordPrompt() {
  const h = harness({ keychainFailure: "injected keychain write failure" });
  mount(h.controller);
  await h.controller.refresh();
  await settle();
  await click("connections-connect-cold");
  return h;
}

describe("RG-1 the manager's password prompt asks before storing", () => {
  it("sends store_password:false while Remember password stays unchecked", async () => {
    const h = await openPasswordPrompt();
    const remember = document.querySelector<HTMLInputElement>(
      '[data-testid="connections-remember-password"]',
    );
    expect(remember, "Remember password control").not.toBeNull();
    expect(remember!.checked).toBe(false);

    setValue("connections-password-input", "session-only");
    await settle();
    await click("connections-password-submit");

    expect(submittedCommand(h.commands, "locations.connect")?.args).toMatchObject({
      password: "session-only",
      store_password: false,
    });
  });

  it("sends store_password:true only when Remember password is ticked", async () => {
    const h = await openPasswordPrompt();
    toggle("connections-remember-password", true);
    setValue("connections-password-input", "remembered");
    await settle();
    await click("connections-password-submit");

    expect(submittedCommand(h.commands, "locations.connect")?.args).toMatchObject({
      password: "remembered",
      store_password: true,
    });
  });
});

describe("RG-4 the manager's trust step shows the evidence", () => {
  it("renders the real algorithm and complete fingerprint with Copy", async () => {
    const writeClipboard = vi.fn(async () => undefined);
    const h = harness({
      record: conn({ nickname: "cold", credential_present: true }),
      connectError: apiError({
        HostKeyUntrusted: {
          host: HOST,
          port: 22,
          algorithm: ALGORITHM,
          fingerprint: FINGERPRINT,
        },
      }),
    });
    mount(h.controller, writeClipboard);
    await h.controller.refresh();
    await settle();
    await click("connections-connect-cold");

    expect(
      document.querySelector('[data-testid="connections-hostkey-tofu"]'),
    ).not.toBeNull();
    expect(
      document.querySelector('[data-testid="connections-hostkey-algorithm"]')
        ?.textContent,
    ).toBe(ALGORITHM);
    expect(
      document.querySelector('[data-testid="connections-hostkey-fingerprint"]')
        ?.textContent,
    ).toBe(FINGERPRINT);
    expect(
      document.querySelector('[data-testid="connections-hostkey-accept"]'),
    ).not.toBeNull();

    await click("connections-hostkey-copy");
    expect(writeClipboard).toHaveBeenCalledWith(FINGERPRINT);
  });

  it("shows the received evidence on a mismatch and offers no accept action", async () => {
    const h = harness({
      record: conn({ nickname: "cold", credential_present: true }),
      connectError: apiError(
        {
          HostKeyMismatch: {
            host: HOST,
            port: 22,
            algorithm: ALGORITHM,
            fingerprint: FINGERPRINT,
          },
        },
        "REMOTE HOST IDENTIFICATION HAS CHANGED",
      ),
    });
    mount(h.controller);
    await h.controller.refresh();
    await settle();
    await click("connections-connect-cold");

    expect(
      document.querySelector('[data-testid="connections-hostkey-mismatch"]'),
    ).not.toBeNull();
    expect(
      document.querySelector('[data-testid="connections-hostkey-mismatch-fingerprint"]')
        ?.textContent,
    ).toBe(FINGERPRINT);
    expect(
      document.querySelector('[data-testid="connections-hostkey-accept"]'),
    ).toBeNull();
  });
});

describe("the manager's rejected-password step", () => {
  it("says the password was refused and keeps the prompt open", async () => {
    const h = harness({
      connectError: apiError("Vfs", "authentication failed"),
    });
    mount(h.controller);
    await h.controller.refresh();
    await settle();
    await click("connections-connect-cold");
    setValue("connections-password-input", "wrong-once");
    await settle();
    await click("connections-password-submit");

    const prompt = document.querySelector(
      '[data-testid="connections-password-prompt"]',
    );
    expect(prompt).not.toBeNull();
    expect(
      document.querySelector('[data-testid="connections-password-rejected"]'),
    ).not.toBeNull();
    expect(prompt!.textContent).toMatch(/not accepted/i);
    expect(prompt!.textContent).not.toMatch(/wrong-once|authentication failed/);
  });
});

describe("RG-2 a failed keychain write is reported where the connect happened", () => {
  it("keeps the mount usable, names the separate reason and retries only the keychain", async () => {
    const h = await openPasswordPrompt();
    toggle("connections-remember-password", true);
    setValue("connections-password-input", "remembered");
    await settle();
    await click("connections-password-submit");

    const surface = document.querySelector(
      '[data-testid="connections-keychain-failed"]',
    );
    expect(surface, "keychain failure surface").not.toBeNull();
    expect(surface!.textContent).toContain("injected keychain write failure");
    expect(h.controller.snapshot().connectSucceeded).toBe(true);
    expect(
      document.querySelector('[data-testid="connections-row-cold"]'),
    ).not.toBeNull();

    await click("connections-keychain-retry");

    const retry = submittedCommand(h.commands, "connections.attempt.retry_keychain");
    expect(retry?.args).toEqual({ attempt: 41, store_secret: true });
    expect(
      document.querySelector('[data-testid="connections-keychain-failed"]'),
    ).toBeNull();
  });

  it("does not offer a retry when nothing was ever asked of the keychain", async () => {
    const h = harness({ keychainFailure: null });
    mount(h.controller);
    await h.controller.refresh();
    await settle();
    await click("connections-connect-cold");
    setValue("connections-password-input", "session-only");
    await settle();
    await click("connections-password-submit");

    const surface = document.querySelector(
      '[data-testid="connections-keychain-failed"]',
    );
    expect(surface).not.toBeNull();
    expect(surface!.textContent).toMatch(/not asked to save/i);
    expect(
      document.querySelector('[data-testid="connections-keychain-retry"]'),
    ).toBeNull();
  });
});
