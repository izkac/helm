/**
 * Truthful destination summary from `Observation.route`, not from
 * `JobInfo.parked_on` (that field is the conflict target — OPERATIONS.md).
 *
 * Runtime caller: `JobPanel.tsx` Active/History rows (via
 * `historyRowPresentation` / Active row dest), mounted from `main.tsx`.
 */
import { displayPath } from "../nativePath";
import type { Observation } from "../generated/api";

export function routeDestination(observation: Observation | undefined): string {
  if (!observation) return "—";
  const route = observation.route;
  if ("Transfer" in route) return displayPath(route.Transfer.destination);
  if ("Rename" in route) return displayPath(route.Rename.to);
  if ("MultiRename" in route) return displayPath(route.MultiRename.representative_to);
  if ("Create" in route) return displayPath(route.Create.path);
  if ("Remove" in route) return displayPath(route.Remove.targets.representative);
  if ("Modify" in route) return displayPath(route.Modify.targets.representative);
  return "—";
}

/**
 * Target-pane cue while a transfer into `folder` is still being planned
 * ("Preparing" — the deferred scan). `null` once it starts transferring.
 * ponytail: reads only the band's featured observations (≤2); a queued
 * transfer behind them shows nothing, which is right — it is not preparing.
 */
export function preparingInto(
  observations: readonly (Observation | undefined)[],
  folder: string,
): string | null {
  for (const observation of observations) {
    if (observation?.phase !== "Preparing" || !("Transfer" in observation.route)) continue;
    const { destination, sources } = observation.route.Transfer;
    if (destination !== folder) continue;
    const n = sources.count.toLocaleString();
    return `Preparing ${n} incoming ${sources.count === 1 ? "item" : "items"}…`;
  }
  return null;
}
