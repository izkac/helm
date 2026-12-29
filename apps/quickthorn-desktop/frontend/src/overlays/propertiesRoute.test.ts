import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it, vi } from "vitest";

import type { FileSource, Query, QueryResult } from "../generated/api";
import {
  createPropertiesRouter,
  SYSTEM_UNAVAILABLE_PREFIX,
  type PropertiesRouterDeps,
} from "./propertiesRoute";

const SOURCE: FileSource = {
  source_id: 7,
  pane: "left",
  tab: 3,
  generation: 11,
  fallback_index: null,
};

const PATHS = ["/tmp/exact ü & name.txt", "/tmp/second 'quoted'.txt"];

function routeResult(route: QueryResult): (request: Query) => Promise<QueryResult> {
  return () => Promise.resolve(route);
}

function deps(overrides: Partial<PropertiesRouterDeps> = {}): {
  deps: PropertiesRouterDeps;
  handOff: ReturnType<typeof vi.fn>;
  openFallback: ReturnType<typeof vi.fn>;
  query: ReturnType<typeof vi.fn>;
} {
  const handOff = vi.fn(() => Promise.resolve());
  const openFallback = vi.fn();
  const query = vi.fn(
    routeResult({ PropertiesRoute: { route: "System", reason: null, paths: PATHS } }),
  );
  return {
    deps: {
      query: query as unknown as PropertiesRouterDeps["query"],
      handOff: handOff as unknown as PropertiesRouterDeps["handOff"],
      source: () => SOURCE,
      openFallback,
      ...overrides,
    },
    handOff,
    openFallback,
    query,
  };
}

describe("Properties route", () => {
  it("hands the whole set to the system dialog and opens none of its own", async () => {
    const wired = deps();
    const outcome = await createPropertiesRouter(wired.deps).route();

    expect(outcome).toBe("system");
    // No `probe_support`: the shell answers this query holding its one
    // workspace lock, and the availability probe is a bounded native call that
    // would park navigation and the panel poll behind it. An absent route
    // surfaces from the handoff instead — see "still answers the question".
    expect(wired.query).toHaveBeenCalledWith({ PropertiesRoute: { source: SOURCE } });
    expect(wired.handOff).toHaveBeenCalledTimes(1);
    expect(wired.handOff).toHaveBeenCalledWith(PATHS);
    expect(wired.openFallback).not.toHaveBeenCalled();
  });

  it("opens exactly one dialog for a set core routed to the fallback, with core's reason", async () => {
    const reason = "System dialog unavailable for these files: inner.txt has no OS path";
    const wired = deps({
      query: routeResult({ PropertiesRoute: { route: "Fallback", reason, paths: [] } }),
    });

    const outcome = await createPropertiesRouter(wired.deps).route();

    expect(outcome).toBe("fallback");
    expect(wired.handOff).not.toHaveBeenCalled();
    expect(wired.openFallback).toHaveBeenCalledTimes(1);
    expect(wired.openFallback).toHaveBeenCalledWith(reason);
  });

  it("still answers the question when the system route fails", async () => {
    const wired = deps({
      handOff: () =>
        Promise.reject({ kind: "Unavailable", message: "the desktop did not answer in time" }),
    });

    const outcome = await createPropertiesRouter(wired.deps).route();

    expect(outcome).toBe("fallback");
    expect(wired.openFallback).toHaveBeenCalledTimes(1);
    const [reason] = wired.openFallback.mock.calls[0] as [string];
    expect(reason.startsWith(SYSTEM_UNAVAILABLE_PREFIX)).toBe(true);
    expect(reason).toContain("the desktop did not answer in time");
  });

  it("shows the platform's own words whichever kind of failure came back", async () => {
    const message = "Too many items for the system properties dialog; choose at most 32";
    const wired = deps({
      handOff: () => Promise.reject({ kind: "Refused", message }),
    });

    await createPropertiesRouter(wired.deps).route();

    // Core validates the same bounds before answering `System`, so a refusal
    // cannot actually arrive here — what must hold is that no failure is
    // swallowed or reworded into something the platform did not say.
    const [reason] = wired.openFallback.mock.calls[0] as [string];
    expect(reason).toBe(`${SYSTEM_UNAVAILABLE_PREFIX}: ${message}`);
  });

  it("lets a superseded request answer late without opening a second dialog", async () => {
    let failFirst: (error: unknown) => void = () => {};
    const first = new Promise<void>((_resolve, reject) => {
      failFirst = reject;
    });
    const handOff = vi.fn(() => first);
    const wired = deps({ handOff: handOff as unknown as PropertiesRouterDeps["handOff"] });
    const router = createPropertiesRouter(wired.deps);

    const pending = router.route();
    // Nothing is shown while the handoff is in flight: the pane stays usable.
    await Promise.resolve();
    expect(wired.openFallback).not.toHaveBeenCalled();

    wired.deps.query = routeResult({
      PropertiesRoute: { route: "Fallback", reason: "second request", paths: [] },
    });
    const second = await router.route();
    failFirst({ kind: "Unavailable", message: "too late" });

    expect(await pending).toBe("superseded");
    expect(second).toBe("fallback");
    expect(wired.openFallback).toHaveBeenCalledTimes(1);
    expect(wired.openFallback).toHaveBeenCalledWith("second request");
  });

  it("calls a system dialog it opened 'system', even once superseded", async () => {
    let finishFirst: () => void = () => {};
    const first = new Promise<void>((resolve) => {
      finishFirst = resolve;
    });
    const handOff = vi.fn(() => first);
    const wired = deps({ handOff: handOff as unknown as PropertiesRouterDeps["handOff"] });
    const router = createPropertiesRouter(wired.deps);

    const pending = router.route();
    // Let the first request get past its decision and into the handoff — a
    // request superseded BEFORE that never asks the platform at all.
    await vi.waitFor(() => expect(handOff).toHaveBeenCalledTimes(1));

    wired.deps.query = routeResult({
      PropertiesRoute: { route: "Fallback", reason: "second request", paths: [] },
    });
    await router.route();
    finishFirst();

    // The OS dialog is on screen for the first set; "superseded" would name it
    // as something that never happened.
    expect(await pending).toBe("system");
  });

  it("falls back rather than asking the platform when the pane has no rendered source", async () => {
    const wired = deps({ source: () => null });

    const outcome = await createPropertiesRouter(wired.deps).route();

    expect(outcome).toBe("fallback");
    expect(wired.query).not.toHaveBeenCalled();
    expect(wired.handOff).not.toHaveBeenCalled();
    expect(wired.openFallback).toHaveBeenCalledTimes(1);
    expect(wired.openFallback).toHaveBeenCalledWith(null);
  });

  it("falls back with the refusal when the route itself cannot be decided", async () => {
    const wired = deps({
      query: () => Promise.reject(new Error("The source tab changed; select the files again")),
    });

    const outcome = await createPropertiesRouter(wired.deps).route();

    expect(outcome).toBe("fallback");
    expect(wired.handOff).not.toHaveBeenCalled();
    expect(wired.openFallback).toHaveBeenCalledTimes(1);
    const [reason] = wired.openFallback.mock.calls[0] as [string];
    expect(reason).toContain("The source tab changed");
  });
});

describe("shell wiring", () => {
  const main = readFileSync(fileURLToPath(new URL("../main.tsx", import.meta.url)), "utf8");

  it("routes the Properties entry command through the decision, not straight to the dialog", () => {
    const branch = main.slice(main.indexOf('target === "file-properties"'));
    const line = branch.slice(0, branch.indexOf("\n"));
    expect(line).toContain("propertiesRouter");
    expect(line).not.toContain('setFileToolPurpose("Properties")');
  });

  it("shows the fallback reason on the dialog it opens", () => {
    expect(main).toContain("reason={fileToolReason()}");
  });
});
