import { describe, expect, it, vi } from "vitest";

import type { FileSource, FolderTarget, Query, QueryResult } from "../generated/api";
import { createPropertiesRouter, type PropertiesRouterDeps } from "./propertiesRoute";

/** The pane's rendered marked-file source: folder Properties must never use it. */
const MARKED_SOURCE: FileSource = { source_id: 7, pane: "left", tab: 3, generation: 11, fallback_index: null };
const FOLDER: FolderTarget = { pane: "left", tab: 3, source_id: 7, path: "/home/user/projects" };
const FOLDER_OS_PATH = "/home/user/projects";

function harness(result: QueryResult | Error) {
  const query = vi.fn((_request: Query) =>
    result instanceof Error ? Promise.reject(result) : Promise.resolve(result),
  );
  const handOff = vi.fn((_paths: string[]) => Promise.resolve());
  const openFallback = vi.fn();
  const source = vi.fn(() => MARKED_SOURCE);
  const refused = vi.fn();
  const deps: PropertiesRouterDeps = {
    query: query as unknown as PropertiesRouterDeps["query"],
    handOff,
    source,
    openFallback,
    refused,
  };
  return { router: createPropertiesRouter(deps), query, handOff, openFallback, source, refused };
}

describe("folder Properties route", () => {
  it("asks core about the captured folder and hands its own path to the system dialog", async () => {
    const h = harness({ PropertiesRoute: { route: "System", reason: null, paths: [FOLDER_OS_PATH] } });

    await expect(h.router.routeFolder(FOLDER)).resolves.toBe("system");

    expect(h.query).toHaveBeenCalledWith({ FolderPropertiesRoute: { folder: FOLDER } });
    expect(h.handOff).toHaveBeenCalledWith([FOLDER_OS_PATH]);
    expect(h.source).not.toHaveBeenCalled();
    expect(
      h.query.mock.calls.some(([request]) => typeof request === "object" && "PropertiesRoute" in request),
    ).toBe(false);
  });

  it("opens Quickthorn's dialog for the same folder when the system route is not taken", async () => {
    const h = harness({ PropertiesRoute: { route: "Fallback", reason: "no OS path", paths: [] } });

    await expect(h.router.routeFolder(FOLDER)).resolves.toBe("fallback");

    expect(h.openFallback).toHaveBeenCalledWith("no OS path", FOLDER);
    expect(h.handOff).not.toHaveBeenCalled();
  });

  it("does not redirect a stale folder: the refusal is shown and nothing is handed off", async () => {
    const h = harness(new Error("close the menu and choose the files again"));

    await expect(h.router.routeFolder(FOLDER)).resolves.toBe("refused");

    expect(h.refused).toHaveBeenCalledWith("close the menu and choose the files again");
    expect(h.handOff).not.toHaveBeenCalled();
    expect(h.openFallback).not.toHaveBeenCalled();
  });
});
