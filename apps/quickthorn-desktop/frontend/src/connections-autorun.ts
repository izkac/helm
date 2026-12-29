/**
 * Bridge calls for the connections product-loop autorun
 * (`QUICKTHORN_UI_AUTORUN=connections`) — phase-7-iii-deferred-chrome task 6.4:
 * save → first-time connect + TOFU → remote listing → disconnect → delete
 * plus host-key-mismatch refusal — not merely that the overlay opened.
 */
import { invoke } from "@tauri-apps/api/core";

import {
  connectionsAutorunSucceeded,
  type ConnectionsAutorunObservation,
} from "./overlays/autorun-proof";

export interface ConnectionsAutorunFixture {
  host: string;
  port: number;
  user: string;
  password: string;
  marker: string;
  nickname: string;
  knownHostsPath: string;
  mismatchKnownHostsPath: string;
  connectionsFile: string;
}

/** Is the shell asking the connections scenario to drive itself and exit? */
export async function connectionsAutorunRequested(): Promise<boolean> {
  try {
    return await invoke<boolean>("connections_autorun_requested");
  } catch {
    return false;
  }
}

/** Fixture host/port/user/pass + known_hosts paths prepared by the shell. */
export async function loadConnectionsAutorunFixture(): Promise<ConnectionsAutorunFixture> {
  return invoke<ConnectionsAutorunFixture>("connections_autorun_fixture");
}

/**
 * Tell the shell what the connections autorun observed so it can print the
 * machine-readable token and exit.
 */
export async function reportConnectionsResult(
  observed: ConnectionsAutorunObservation,
): Promise<void> {
  const ok = connectionsAutorunSucceeded(observed);
  await invoke("report_connections_result", {
    result: {
      ok,
      saved: observed.saved,
      connected: observed.connected,
      credentialPresent: observed.credentialPresent,
      remoteListingOk: observed.remoteListingOk,
      paneKind: observed.paneKind,
      paneLabel: observed.paneLabel,
      expectedPaneLabel: observed.expectedPaneLabel,
      disconnected: observed.disconnected,
      deleted: observed.deleted,
      mismatchRefused: observed.mismatchRefused,
      tofuAccepted: observed.tofuAccepted,
    },
  }).catch((err: unknown) => {
    console.error("could not deliver the connections autorun result", err);
  });
}
