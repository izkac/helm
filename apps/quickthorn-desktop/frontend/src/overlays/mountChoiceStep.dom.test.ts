/** @vitest-environment jsdom */
/**
 * RG-5 — an ambiguous SMB mount must not stack a second modal dialog behind
 * the open editor. The choice is a step of the one dialog: exactly one
 * `<dialog>` is open throughout, and dismissing it returns to the editor.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { render } from "solid-js/web";

import { CoreError } from "../api";
import type {
  ApiError,
  CatalogueMount,
  Command,
  Query,
  QueryResult,
} from "../generated/api";
import { AddNetworkLocationOverlay } from "./AddNetworkLocationOverlay";
import {
  createConnectionAttemptController,
  type ConnectionAttemptController,
} from "./connectionAttempt";
import {
  createConnectionsController,
  type ConnectionsController,
} from "./connections";

const CANDIDATES: CatalogueMount[] = [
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

function ambiguous(): CoreError {
  const kind = {
    AmbiguousMount: { candidates: CANDIDATES, host: "nas.local", share: "Team Files" },
  } as unknown as ApiError["kind"];
  return new CoreError({ kind, reason: "several mounts match", target: null, action: null });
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

function mount() {
  const dispatch = vi.fn(async (command: Command): Promise<QueryResult | null> => {
    const call = (command as { Execute?: { id: string } }).Execute;
    if (call?.id === "connections.attempt.begin") throw ambiguous();
    return null;
  });
  const connections: ConnectionsController = createConnectionsController({
    query: async () => ({ Connections: [] }),
    dispatch,
  });
  const attempts: ConnectionAttemptController = createConnectionAttemptController({
    dispatch,
    nextAttemptId: () => 11,
    query: async (q: Query): Promise<QueryResult> => {
      if (typeof q === "object" && "ConnectionAttempt" in q) {
        return { ConnectionAttempt: null };
      }
      throw new Error(`unexpected query ${JSON.stringify(q)}`);
    },
  });
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(
    () =>
      AddNetworkLocationOverlay({
        initialDraft: { type: "smb", host: "nas.local", share: "Team Files" },
        pane: "right",
        controller: connections,
        attempts,
        onClose: () => undefined,
      }),
    host,
  );
  return { host };
}

describe("RG-5 ambiguous mount stays inside the one dialog", () => {
  it("opens no second dialog and returns to the editor on dismiss", async () => {
    const run = mount();
    await settle();
    expect(run.host.querySelectorAll("dialog")).toHaveLength(1);

    run.host
      .querySelector<HTMLButtonElement>('[data-testid="network-location-connect"]')!
      .click();
    await settle();

    const choice = run.host.querySelector('[data-testid="mount-choice-overlay"]');
    expect(choice).not.toBeNull();
    // Exactly one modal throughout: the choice is a step, not a sibling dialog.
    expect(run.host.querySelectorAll("dialog")).toHaveLength(1);
    expect(choice!.tagName).toBe("DIV");
    expect(choice!.textContent).toContain("Team Files (session)");
    // The editor step is not sitting behind the choice.
    expect(
      run.host.querySelector('[data-testid="network-location-address"]'),
    ).toBeNull();

    run.host
      .querySelector<HTMLButtonElement>(
        '[data-testid="mount-choice-overlay"] .shell-overlay__btn',
      )!
      .click();
    await settle();

    expect(
      run.host.querySelector('[data-testid="mount-choice-overlay"]'),
    ).toBeNull();
    expect(
      run.host.querySelector('[data-testid="network-location-address"]'),
    ).not.toBeNull();
    expect(run.host.querySelectorAll("dialog")).toHaveLength(1);
  });
});
