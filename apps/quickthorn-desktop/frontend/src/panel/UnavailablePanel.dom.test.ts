/** @vitest-environment jsdom */
/**
 * Task 5.1 (workspace-network-recovery) — the N14 unavailable pane and the
 * N13 retry banner as they actually render: retained breadcrumbs with the
 * saved-nickname chip, cause-specific actions dispatching the exact typed
 * commands, the stale-context label, the honest capacity footer, and Stop
 * retrying addressed by the row's attempt ref. Pure-copy claims live in
 * `recoveryPane.test.ts`; this file guards the DOM wiring a source grep
 * could fake.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { render } from "solid-js/web";

import { CoreCommandGateway } from "../coreCommandGateway";
import type {
  Command,
  ConnectionInfo,
  LocationInfo,
  Query,
  QueryResult,
  RecoveryTabSnapshot,
  RemoteRouteIdentity,
} from "../generated/api";
import { RecoveryBanner } from "./RecoveryBanner";
import { UnavailablePanel } from "./UnavailablePanel";
import type { UnavailableRoute } from "./recoveryPane";

const SFTP: RemoteRouteIdentity = {
  protocol: "sftp",
  host: "devbox.local",
  port: 22,
  username: "irena",
  root: "/",
  relative_path: "projects/quickthorn",
};

const ROUTE: UnavailableRoute = {
  kind: "unavailable",
  cause: "unreachable_host",
  path: "/remote/sftp/devbox.local/22/irena/projects/quickthorn",
  remote: SFTP,
  has_cached_context: true,
};

const SAVED: ConnectionInfo = {
  id: "c-work",
  nickname: "Work server",
  kind: "sftp",
  host: "devbox.local",
  port: 22,
  username: "irena",
  remote_root: "/",
  auto_reconnect: true,
  availability: "Unavailable",
  location_id: "loc:sftp:irena@devbox.local:22/",
  connected: false,
  credential_present: true,
};

const HOME: LocationInfo = {
  id: "sys-home",
  label: "Home",
  kind: "System",
  root: "/home/irena",
  availability: "Available",
};

function retryRow(partial: Partial<RecoveryTabSnapshot> = {}): RecoveryTabSnapshot {
  return {
    pane: "left",
    tab: 3,
    path: ROUTE.path,
    remote: SFTP,
    cause: "unreachable_host",
    has_cached_context: true,
    generation: 4,
    retry: { attempt_id: 9, generation: 2, stage: "reconnecting", next_retry_in_ms: null },
    ...partial,
  };
}

const mounted: Array<() => void> = [];

afterEach(() => {
  while (mounted.length > 0) mounted.pop()!();
  document.body.innerHTML = "";
});

async function settle() {
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
}

function harness(options: {
  route?: UnavailableRoute;
  row?: RecoveryTabSnapshot | null;
  stopOutcome?: string | null;
  connections?: ConnectionInfo[];
  locations?: LocationInfo[];
}) {
  const commands: Command[] = [];
  const gateway = new CoreCommandGateway(async (command) => {
    commands.push(command);
    return null;
  });
  const queryCore = vi.fn(async (q: Query): Promise<QueryResult> => {
    if (q === "Connections") return { Connections: options.connections ?? [SAVED] };
    if (q === "Locations") return { Locations: options.locations ?? [HOME] };
    throw new Error(`unexpected query ${JSON.stringify(q)}`);
  });
  const refreshed = vi.fn(async (): Promise<unknown> => null);
  const opened = vi.fn();
  const stopped = vi.fn();
  const host = document.createElement("div");
  document.body.append(host);
  mounted.push(
    render(
      () =>
        UnavailablePanel({
          route: options.route ?? ROUTE,
          side: "left",
          tab: 3,
          row: options.row ?? null,
          stopOutcome: options.stopOutcome ?? null,
          commandGateway: gateway,
          refreshWorkspace: refreshed,
          onOpenConnections: opened,
          onStopRetrying: stopped,
          queryCore,
        }),
      host,
    ),
  );
  return { commands, gateway, refreshed, opened, stopped };
}

describe("UnavailablePanel — the N14 pane", () => {
  it("keeps the retained breadcrumb trail with the saved-nickname chip", async () => {
    harness({});
    await settle();

    const chip = document.querySelector('[data-testid="pane-left-provider"]');
    expect(chip?.textContent).toContain("Work server · SFTP");
    const crumbs = [...document.querySelectorAll('[data-testid="pane-left-breadcrumbs"] button')];
    expect(crumbs.map((crumb) => crumb.textContent?.trim())).toEqual([
      "Work server · SFTP",
      "projects",
      "quickthorn",
    ]);
    expect(crumbs[2]?.getAttribute("aria-current")).toBe("location");
  });

  it("renders the cause copy, the stale-context label and the honest capacity footer", async () => {
    harness({});
    await settle();

    const region = document.querySelector('[data-testid="pane-left-unavailable"]')!;
    expect(region.getAttribute("data-unavailable-cause")).toBe("unreachable_host");
    expect(region.textContent).toContain("Cannot reach devbox.local");
    expect(region.textContent).toContain("The reconnect attempts have stopped.");
    expect(
      document.querySelector('[data-testid="pane-left-stale-context"]')!.textContent,
    ).toBe("Last loaded listing kept · Not current");
    const capacity = document.querySelector('[data-testid="pane-left-capacity"]')!;
    expect(capacity.textContent).toContain("Capacity unavailable");
    expect(capacity.getAttribute("data-capacity-state")).toBe("unavailable");
    // No rows are ever invented for an Unavailable route.
    expect(document.querySelector('[data-testid="pane-left-rows"]')).toBeNull();
  });

  it("labels a credential-less interruption as an invitation, not an error", async () => {
    harness({ route: { ...ROUTE, cause: "missing_credentials", has_cached_context: false } });
    await settle();

    const region = document.querySelector('[data-testid="pane-left-unavailable"]')!;
    expect(region.classList.contains("empty-state--danger")).toBe(false);
    expect(region.textContent).toContain("Sign in required");
    expect(
      document.querySelector('[data-testid="pane-left-stale-context"]')!.textContent,
    ).toContain("No listing was cached");
  });

  it("dispatches Retry as the existing saved-connection connect command", async () => {
    const h = harness({});
    await settle();

    document.querySelector<HTMLButtonElement>('[data-testid="pane-left-unavailable-retry"]')!.click();
    await settle();

    expect(h.commands).toEqual([
      { Execute: { id: "connections.connect", args: { nickname: "Work server" } } },
    ]);
    expect(h.refreshed).toHaveBeenCalled();
  });

  it("falls back to the details surface when no saved endpoint matches", async () => {
    const h = harness({ connections: [] });
    await settle();

    document.querySelector<HTMLButtonElement>('[data-testid="pane-left-unavailable-retry"]')!.click();
    await settle();

    expect(h.commands).toEqual([]);
    expect(h.opened).toHaveBeenCalled();
  });

  it("dispatches Connection details straight to Saved connections", async () => {
    const h = harness({});
    await settle();

    document.querySelector<HTMLButtonElement>('[data-testid="pane-left-unavailable-details"]')!.click();
    await settle();
    expect(h.opened).toHaveBeenCalled();
  });

  it("dispatches Go to Home pane-addressed at the System location", async () => {
    const h = harness({});
    await settle();

    document.querySelector<HTMLButtonElement>('[data-testid="pane-left-unavailable-home"]')!.click();
    await settle();

    expect(h.commands).toEqual([
      { Execute: { id: "locations.open", args: { id: "sys-home", pane: "left" } } },
    ]);
  });

  it("navigates breadcrumb targets through this pane, never the sibling's tab", async () => {
    const h = harness({});
    await settle();

    const crumbs = [...document.querySelectorAll<HTMLButtonElement>('[data-testid="pane-left-breadcrumbs"] button')];
    crumbs[1]!.click();
    await settle();

    expect(h.commands).toEqual([
      { NavigateRoute: { pane: "left", route: { kind: "file", path: "/remote/sftp/devbox.local/22/irena/projects" } } },
    ]);
  });

  it("shows a missing folder without a reconnect Retry", async () => {
    harness({ route: { ...ROUTE, cause: "missing_folder" } });
    await settle();

    expect(document.querySelector('[data-testid="pane-left-unavailable-retry"]')).toBeNull();
    expect(document.querySelector('[data-testid="pane-left-unavailable-home"]')).not.toBeNull();
  });

  it("offers Stop retrying only while the row carries a live retry, and shows the outcome", async () => {
    const h = harness({ row: retryRow(), stopOutcome: "Retrying stopped. 1 job was waiting on it." });
    await settle();

    document.querySelector<HTMLButtonElement>('[data-testid="pane-left-stop-retry"]')!.click();
    await settle();
    expect(h.stopped).toHaveBeenCalledTimes(1);
    expect(h.stopped.mock.calls[0]![0].retry?.attempt_id).toBe(9);
    expect(
      document.querySelector('[data-testid="pane-left-recovery-outcome"]')!.textContent,
    ).toBe("Retrying stopped. 1 job was waiting on it.");
  });

  it("hides Stop retrying once the attempt has settled", async () => {
    harness({ row: retryRow({ retry: null }) });
    await settle();
    expect(document.querySelector('[data-testid="pane-left-stop-retry"]')).toBeNull();
  });

  it("shows an unresolved endpoint as retained static text, not a computed trail", async () => {
    harness({ route: { ...ROUTE, cause: "unresolved_endpoint", remote: null } });
    await settle();

    const nav = document.querySelector('[data-testid="pane-left-breadcrumbs"]')!;
    expect(nav.textContent).toContain(ROUTE.path);
    expect(nav.querySelector("button")).toBeNull();
  });
});

describe("RecoveryBanner — the N13 retry banner", () => {
  it("renders the provider stage and next-retry hint, and Stop addresses the attempt", async () => {
    const stopped = vi.fn();
    const host = document.createElement("div");
    document.body.append(host);
    mounted.push(
      render(
        () =>
          RecoveryBanner({
            side: "right",
            retry: { attempt_id: 9, generation: 2, stage: "waiting", next_retry_in_ms: 4200 },
            stopOutcome: null,
            onStopRetrying: stopped,
          }),
        host,
      ),
    );
    await settle();

    const banner = document.querySelector('[data-testid="pane-right-recovery"]')!;
    expect(banner.textContent).toContain("Connection interrupted · Waiting to retry…");
    expect(banner.textContent).toContain("Next retry in 5 s");
    document.querySelector<HTMLButtonElement>('[data-testid="pane-right-stop-retry"]')!.click();
    expect(stopped).toHaveBeenCalled();
  });
});
