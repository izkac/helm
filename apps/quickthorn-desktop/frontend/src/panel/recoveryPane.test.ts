import { describe, expect, it } from "vitest";

import type {
  ConnectionInfo,
  LocationInfo,
  ProviderRecoveryRef,
  RecoveryStopResult,
  RecoveryTabSnapshot,
  RemoteRouteIdentity,
  UnavailableCause,
} from "../generated/api";
import {
  connectionForRemote,
  findRecoveryRow,
  homeLocationId,
  liveRetryFor,
  planRecoveryRetry,
  recoveryStopCopy,
  remoteEndpointLabel,
  remoteHost,
  retryBannerCopy,
  staleContextCopy,
  unavailableBreadcrumbs,
  unavailablePresentation,
  unavailableRoute,
  visibleStopOutcome,
  type UnavailableRoute,
} from "./recoveryPane";

const SFTP: RemoteRouteIdentity = {
  protocol: "sftp",
  host: "devbox.local",
  port: 22,
  username: "irena",
  root: "/",
  relative_path: "projects/quickthorn",
};

const SMB: RemoteRouteIdentity = {
  protocol: "smb",
  host: "nas.local",
  share: "Team",
  relative_path: "docs",
};

function route(partial: Partial<UnavailableRoute> = {}): UnavailableRoute {
  return {
    kind: "unavailable",
    cause: "unreachable_host",
    path: "/remote/sftp/devbox.local/22/irena/projects/quickthorn",
    remote: SFTP,
    has_cached_context: true,
    ...partial,
  };
}

function conn(partial: Partial<ConnectionInfo> & Pick<ConnectionInfo, "nickname">): ConnectionInfo {
  return {
    id: partial.id ?? `id-${partial.nickname}`,
    nickname: partial.nickname,
    kind: partial.kind ?? "sftp",
    host: partial.host ?? "devbox.local",
    port: partial.port ?? 22,
    username: partial.username ?? "irena",
    remote_root: partial.remote_root ?? "/",
    share: partial.share,
    auto_reconnect: false,
    availability: "Unknown",
    location_id: partial.location_id ?? "loc:fixture",
    connected: partial.connected ?? false,
    credential_present: partial.credential_present ?? true,
  };
}

function row(partial: Partial<RecoveryTabSnapshot> = {}): RecoveryTabSnapshot {
  return {
    pane: "left",
    tab: 3,
    path: "/remote/sftp/devbox.local/22/irena/projects/quickthorn",
    remote: SFTP,
    cause: "unreachable_host",
    has_cached_context: true,
    generation: 4,
    retry: null,
    ...partial,
  };
}

function retry(partial: Partial<ProviderRecoveryRef> = {}): ProviderRecoveryRef {
  return { attempt_id: 9, generation: 2, stage: "reconnecting", next_retry_in_ms: null, ...partial };
}

describe("unavailableRoute narrowing", () => {
  it("narrows only the unavailable variant", () => {
    expect(unavailableRoute(route())?.kind).toBe("unavailable");
    expect(unavailableRoute({ kind: "file", path: "/tmp" })).toBeNull();
    expect(unavailableRoute({ kind: "network", view: "nearby" })).toBeNull();
    expect(unavailableRoute({ kind: "server", host: "nas" })).toBeNull();
  });
});

describe("findRecoveryRow / liveRetryFor", () => {
  it("addresses rows by pane AND tab, never by tab alone", () => {
    const rows = [row({ pane: "left", tab: 3 }), row({ pane: "right", tab: 3 })];
    expect(findRecoveryRow(rows, "right", 3)?.pane).toBe("right");
    expect(findRecoveryRow(rows, "left", 4)).toBeNull();
  });

  it("reads the retry ref off either row kind", () => {
    expect(liveRetryFor(null)).toBeNull();
    expect(liveRetryFor(row())).toBeNull();
    expect(liveRetryFor(row({ cause: null, retry: retry() }))?.attempt_id).toBe(9);
  });
});

describe("endpoint labels", () => {
  it("labels SFTP as user@host and SMB as host · share", () => {
    expect(remoteEndpointLabel(SFTP)).toBe("irena@devbox.local");
    expect(remoteEndpointLabel(SMB)).toBe("nas.local · Team");
  });

  it("names the host for the title, or null without an identity", () => {
    expect(remoteHost(SFTP)).toBe("devbox.local");
    expect(remoteHost(null)).toBeNull();
  });
});

describe("connectionForRemote — exact endpoint matching only", () => {
  it("matches an SFTP record on host/port/username/root", () => {
    const saved = conn({ nickname: "Work server" });
    expect(connectionForRemote(SFTP, [saved])?.nickname).toBe("Work server");
  });

  it("normalizes the saved remote root before comparing", () => {
    const saved = conn({ nickname: "nested", remote_root: null });
    expect(connectionForRemote(SFTP, [saved])?.nickname).toBe("nested");
    const rooted = conn({ nickname: "rooted", remote_root: "/srv/data/" });
    expect(connectionForRemote({ ...SFTP, root: "/srv/data" }, [rooted])?.nickname).toBe("rooted");
  });

  it("never matches a near endpoint", () => {
    expect(connectionForRemote(SFTP, [conn({ nickname: "other", host: "other.local" })])).toBeNull();
    expect(connectionForRemote(SFTP, [conn({ nickname: "port", port: 2222 })])).toBeNull();
    expect(connectionForRemote(SFTP, [conn({ nickname: "user", username: "root" })])).toBeNull();
  });

  it("matches SMB on host and share, and never crosses protocols", () => {
    const smb = conn({ nickname: "team", kind: "smb", host: "nas.local", share: "Team" });
    expect(connectionForRemote(SMB, [smb])?.nickname).toBe("team");
    expect(connectionForRemote(SMB, [conn({ nickname: "sftp-one" })])).toBeNull();
    expect(connectionForRemote(SFTP, [smb])).toBeNull();
  });
});

describe("planRecoveryRetry", () => {
  it("connects SFTP through the saved nickname", () => {
    expect(planRecoveryRetry(SFTP, [conn({ nickname: "Work server" })])).toEqual({
      kind: "connect",
      nickname: "Work server",
    });
  });

  it("remounts SMB explicitly through host and share", () => {
    expect(planRecoveryRetry(SMB, [])).toEqual({ kind: "smb-remount", host: "nas.local", share: "Team" });
  });

  it("falls back to the details surface when nothing saved matches", () => {
    expect(planRecoveryRetry(SFTP, [])).toEqual({ kind: "details" });
    expect(planRecoveryRetry(null, [])).toEqual({ kind: "details" });
  });
});

describe("unavailablePresentation — one arm per cause", () => {
  const causes: UnavailableCause[] = [
    "deliberate_disconnect",
    "missing_credentials",
    "rejected_trust",
    "unreachable_host",
    "missing_folder",
    "access_denied",
    "unresolved_endpoint",
    "transport_other",
  ];

  it("covers every wire cause with a title, detail and at least one action", () => {
    for (const cause of causes) {
      const presentation = unavailablePresentation(cause, "devbox.local");
      expect(presentation.title.length).toBeGreaterThan(0);
      expect(presentation.detail.length).toBeGreaterThan(0);
      expect(presentation.actions.length).toBeGreaterThan(0);
      expect(presentation.actions.filter((action) => action.primary)).toHaveLength(1);
    }
    expect(new Set(causes.map((cause) => unavailablePresentation(cause, null).title)).size).toBe(causes.length);
  });

  it("offers reconnect Retry only where reconnecting can help", () => {
    const withRetry: UnavailableCause[] = ["deliberate_disconnect", "missing_credentials", "unreachable_host", "transport_other"];
    const withoutRetry: UnavailableCause[] = ["rejected_trust", "missing_folder", "access_denied", "unresolved_endpoint"];
    for (const cause of withRetry) {
      expect(unavailablePresentation(cause, null).actions.some((action) => action.id === "retry")).toBe(true);
    }
    for (const cause of withoutRetry) {
      expect(unavailablePresentation(cause, null).actions.some((action) => action.id === "retry")).toBe(false);
    }
  });

  it("reads missing credentials and deliberate disconnect as invitations, not errors", () => {
    expect(unavailablePresentation("missing_credentials", null).tone).toBe("info");
    expect(unavailablePresentation("deliberate_disconnect", null).tone).toBe("info");
    expect(unavailablePresentation("unreachable_host", null).tone).toBe("error");
  });

  it("names the host for an unreachable endpoint and labels Sign in for credentials", () => {
    expect(unavailablePresentation("unreachable_host", "devbox.local").title).toBe("Cannot reach devbox.local");
    expect(unavailablePresentation("unreachable_host", null).title).toBe("Cannot reach this location");
    expect(unavailablePresentation("missing_credentials", null).actions[0]).toEqual({ id: "retry", label: "Sign in", primary: true });
  });
});

describe("staleContextCopy", () => {
  it("labels retained context as not current, and says when nothing was cached", () => {
    expect(staleContextCopy(true)).toBe("Last loaded listing kept · Not current");
    expect(staleContextCopy(false)).toContain("No listing was cached");
  });
});

describe("unavailableBreadcrumbs", () => {
  it("leads with the saved nickname chip and follows the relative path", () => {
    const crumbs = unavailableBreadcrumbs(route(), "Work server");
    expect(crumbs).toEqual([
      { label: "Work server · SFTP", target: "/remote/sftp/devbox.local/22/irena" },
      { label: "projects", target: "/remote/sftp/devbox.local/22/irena/projects" },
      { label: "quickthorn", target: "/remote/sftp/devbox.local/22/irena/projects/quickthorn" },
    ]);
  });

  it("falls back to the endpoint label when no saved record matches", () => {
    const crumbs = unavailableBreadcrumbs(route(), null);
    expect(crumbs[0]).toEqual({
      label: "irena@devbox.local · SFTP",
      target: "/remote/sftp/devbox.local/22/irena",
    });
  });

  it("collapses to the chip alone at the endpoint root", () => {
    const atRoot = route({ path: "/remote/sftp/devbox.local/22/irena", remote: { ...SFTP, relative_path: "" } });
    expect(unavailableBreadcrumbs(atRoot, "Work server")).toEqual([
      { label: "Work server · SFTP", target: "/remote/sftp/devbox.local/22/irena" },
    ]);
  });

  it("labels SMB chips with the share and protocol", () => {
    const smb = route({ path: "/mnt/team/docs", remote: SMB });
    expect(unavailableBreadcrumbs(smb, null)).toEqual([
      { label: "nas.local · Team · SMB", target: "/mnt/team" },
      { label: "docs", target: "/mnt/team/docs" },
    ]);
  });

  it("shows the raw path as static text when no identity is retained", () => {
    expect(unavailableBreadcrumbs(route({ remote: null }), null)).toEqual([
      { label: "/remote/sftp/devbox.local/22/irena/projects/quickthorn", target: null },
    ]);
  });

  it("refuses to invent a trail when identity and path disagree", () => {
    const disagreeing = route({ path: "/short", remote: SFTP });
    expect(unavailableBreadcrumbs(disagreeing, null)).toEqual([{ label: "/short", target: null }]);
  });
});

describe("retryBannerCopy", () => {
  it("names the reconnecting stage", () => {
    expect(retryBannerCopy(retry()).stage).toBe("Connection interrupted · Reconnecting…");
    expect(retryBannerCopy(retry({ stage: "waiting" })).stage).toBe("Connection interrupted · Waiting to retry…");
  });

  it("surfaces the provider's next-retry hint, rounded up, and stays silent without one", () => {
    expect(retryBannerCopy(retry({ next_retry_in_ms: 4200 })).hint).toBe("Next retry in 5 s");
    expect(retryBannerCopy(retry({ next_retry_in_ms: 200 })).hint).toBe("Next retry in 1 s");
    expect(retryBannerCopy(retry()).hint).toBeNull();
  });
});

describe("recoveryStopCopy — the shared scope is part of the outcome", () => {
  function stop(partial: Partial<RecoveryStopResult> = {}): RecoveryStopResult {
    return {
      outcome: "stopped",
      generation: 7,
      affected_jobs: { jobs: [], len: 0, offset: 0, total: 0 },
      affected_tabs: { tabs: [], len: 0, offset: 0, total: 0 },
      ...partial,
    };
  }

  it("names affected jobs and tabs when a stop lands", () => {
    expect(recoveryStopCopy(stop({
      affected_jobs: { jobs: [1, 2], len: 2, offset: 0, total: 2 },
      affected_tabs: { tabs: [5], len: 1, offset: 0, total: 1 },
    }))).toBe("Retrying stopped. 2 jobs were waiting on it. 1 other tab shares this connection and stays unavailable.");
  });

  it("uses singular grammar and omits empty halves", () => {
    expect(recoveryStopCopy(stop({
      affected_jobs: { jobs: [1], len: 1, offset: 0, total: 1 },
    }))).toBe("Retrying stopped. 1 job was waiting on it.");
    expect(recoveryStopCopy(stop())).toBe("Retrying stopped.");
  });

  it("reports settled non-outcomes truthfully", () => {
    expect(recoveryStopCopy(stop({ outcome: "already_reconnected" }))).toContain("Already reconnected");
    expect(recoveryStopCopy(stop({ outcome: "already_exhausted" }))).toContain("already stopped on its own");
    expect(recoveryStopCopy(stop({ outcome: "already_stopped" }))).toContain("already stopped");
    expect(recoveryStopCopy(stop({ outcome: "unknown_or_stale" }))).toContain("no longer known");
  });
});

describe("visibleStopOutcome", () => {
  const stored = { attempt: 9, text: "Retrying stopped." };

  it("shows while the row still names the same (settled) attempt", () => {
    expect(visibleStopOutcome(stored, row())).toBe("Retrying stopped.");
    expect(visibleStopOutcome(stored, row({ retry: retry() }))).toBe("Retrying stopped.");
  });

  it("clears once the tab leaves the recovery set or a newer attempt starts", () => {
    expect(visibleStopOutcome(stored, null)).toBeNull();
    expect(visibleStopOutcome(stored, row({ retry: retry({ attempt_id: 10 }) }))).toBeNull();
    expect(visibleStopOutcome(null, row())).toBeNull();
  });
});

describe("homeLocationId", () => {
  it("picks the System location and only that one", () => {
    const locations = [
      { id: "loc:local:/", label: "Root", kind: "Local", root: "/", availability: "Available" },
      { id: "sys-home", label: "Home", kind: "System", root: "/home/irena", availability: "Available" },
    ] as LocationInfo[];
    expect(homeLocationId(locations)).toBe("sys-home");
    expect(homeLocationId([])).toBeNull();
  });
});
