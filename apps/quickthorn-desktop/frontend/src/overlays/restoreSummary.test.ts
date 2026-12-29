import { describe, expect, it } from "vitest";

import type { ConnectionInfo, RestoreSnapshotResult } from "../generated/api";
import { restoreSummaryText, summarizeRestore } from "./restoreSummary";

function conn(partial: Partial<ConnectionInfo> & Pick<ConnectionInfo, "nickname">): ConnectionInfo {
  return {
    id: partial.id ?? `id-${partial.nickname}`,
    nickname: partial.nickname,
    kind: partial.kind ?? "sftp",
    host: partial.host ?? "box.test",
    port: partial.port ?? 22,
    username: partial.username ?? "me",
    remote_root: partial.remote_root ?? "/",
    share: partial.share,
    auto_reconnect: true,
    availability: "Unknown",
    location_id: partial.location_id ?? "loc:fixture",
    connected: partial.connected ?? false,
    credential_present: partial.credential_present ?? true,
  };
}

function report(partial: Partial<RestoreSnapshotResult> = {}): RestoreSnapshotResult {
  return {
    generation: 3,
    connected: [],
    reconnect_failures: [],
    tab_failures: [],
    pending: 0,
    ...partial,
  };
}

describe("summarizeRestore", () => {
  it("counts connected, failures, tab failures and pending from the report", () => {
    const summary = summarizeRestore(report({
      connected: ["a", "b"],
      reconnect_failures: [{ nickname: "dead", reason: "host unreachable" }],
      tab_failures: [{ pane: "left", tab_index: 0, saved_path: "/remote/sftp/x", reason: "denied" }],
      pending: 2,
    }), [conn({ nickname: "dead" })]);

    expect(summary).toEqual({ connected: 2, needsCredentials: 0, failed: 1, tabFailures: 1, pending: 2 });
  });

  it("classifies a credential-less SFTP record as needing credentials, not failing", () => {
    const summary = summarizeRestore(report({
      reconnect_failures: [{ nickname: "fresh", reason: "no credential" }],
    }), [conn({ nickname: "fresh", credential_present: false })]);

    expect(summary.needsCredentials).toBe(1);
    expect(summary.failed).toBe(0);
  });

  it("never classifies SMB or an unknown record as a credential invitation", () => {
    const smb = summarizeRestore(report({
      reconnect_failures: [{ nickname: "nas", reason: "mount failed" }],
    }), [conn({ nickname: "nas", kind: "smb", share: "Team", credential_present: false })]);
    expect(smb.failed).toBe(1);
    expect(smb.needsCredentials).toBe(0);

    const unknown = summarizeRestore(report({
      reconnect_failures: [{ nickname: "gone", reason: "unknown" }],
    }), []);
    expect(unknown.failed).toBe(1);
  });
});

describe("restoreSummaryText", () => {
  it("is silent on a clean startup and on pending-only reports", () => {
    expect(restoreSummaryText({ connected: 0, needsCredentials: 0, failed: 0, tabFailures: 0, pending: 0 })).toBeNull();
    expect(restoreSummaryText({ connected: 2, needsCredentials: 0, failed: 0, tabFailures: 0, pending: 0 })).toBeNull();
    expect(restoreSummaryText({ connected: 0, needsCredentials: 0, failed: 0, tabFailures: 0, pending: 3 })).toBeNull();
  });

  it("composes one count line with product language", () => {
    const text = restoreSummaryText({ connected: 2, needsCredentials: 1, failed: 1, tabFailures: 1, pending: 0 });
    expect(text).toBe("2 reconnected · 1 connection needs credentials · 1 connection could not reconnect · 1 remote tab could not be restored");
    expect(text).not.toContain("nickname=");
  });

  it("pluralizes each count independently", () => {
    expect(restoreSummaryText({ connected: 0, needsCredentials: 2, failed: 3, tabFailures: 2, pending: 0 }))
      .toBe("2 connections need credentials · 3 connections could not reconnect · 2 remote tabs could not be restored");
  });

  it("omits the connected count when nothing reconnected", () => {
    expect(restoreSummaryText({ connected: 0, needsCredentials: 0, failed: 1, tabFailures: 0, pending: 0 }))
      .toBe("1 connection could not reconnect");
  });
});
