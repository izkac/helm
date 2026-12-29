/** Active windows already follow worker order, including user moves.
 * Stable grouping preserves the order of plain waiters within the window.
 * Recovered jobs require consent and cannot be next. */
import type { JobInfo } from "../generated/api";
import { splitQueue } from "./queueOrdering";

/** The id of the first plain-Queued job in Active order, or undefined when none. */
export function upNextJobId(jobs: readonly JobInfo[]): number | undefined {
  const { active } = splitQueue(jobs);
  return active.find((job) => job.state === "Queued" && !job.awaiting_resume)?.id;
}
