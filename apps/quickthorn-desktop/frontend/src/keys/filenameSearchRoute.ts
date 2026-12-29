import type { PaneSide } from "../generated/api";
import type { FeedOutcome } from "./resolver";
import type { FilenameSearchInput } from "./quickSearchInput";

export interface FilenameSearchTarget { pane: PaneSide; tab: number; source_id: number }

/** Editing owns an open prefix. Printable text first gets normal chord resolution. */
export async function routeFilenameSearch(
  candidate: FilenameSearchInput | null,
  target: FilenameSearchTarget | null,
  deps: {
    feed: () => Promise<FeedOutcome>;
    executed: (pane: PaneSide) => FeedOutcome;
    current: () => boolean;
    execute: (args: FilenameSearchInput & FilenameSearchTarget) => Promise<unknown>;
    quickFilterSeed?: { seed: string; open: () => boolean } | null;
  },
): Promise<FeedOutcome> {
  const editing = candidate?.action === "backspace" || candidate?.action === "clear";
  const outcome = editing ? null : await deps.feed();
  if (
    outcome != null &&
    outcome.kind !== "unbound" &&
    !(deps.quickFilterSeed != null && (outcome.kind === "ignored" || outcome.kind === "failed"))
  ) {
    return outcome;
  }
  if (deps.quickFilterSeed != null && deps.current()) {
    return deps.quickFilterSeed.open() ? { kind: "ignored" } : (outcome ?? { kind: "ignored" });
  }
  if (candidate == null || target == null || !deps.current()) return outcome ?? { kind: "ignored" };
  try {
    await deps.execute({ ...candidate, ...target });
    return deps.executed(target.pane);
  } catch (error) {
    return { kind: "failed", message: error instanceof Error ? error.message : String(error), pane: target.pane };
  }
}
