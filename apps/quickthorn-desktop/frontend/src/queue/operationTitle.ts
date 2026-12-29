/**
 * One prose operation title, shared by the closed band, the expanded
 * drawer's Active/History rows and the transfer-details dialog (task 8.1).
 *
 * Before this module, `ActivityRow.tsx`/`JobPanel.tsx` rendered the wire
 * shorthand `` `${verb} job ${id}` `` while `transferDetails.ts` privately
 * built prose ("Copying 4 files to temp") from `Observation.route` — the
 * same dialog and band, disagreeing about the same job's name. This is the
 * one definition; `transferDetails.ts`'s `detailsPresentation` consumes it
 * rather than keeping its own copy.
 *
 * Fallback honesty: with no `Observation` resident yet for a job (or for a
 * job the caller does not currently fetch detail for — e.g. a queued row in
 * "many" mode), this returns the same `` `${verb} job ${id}` `` text every
 * surface already showed — never a destination guessed from `parked_on`.
 * `ActivityRow.tsx`'s own doc comment explains why `parked_on` is the wrong
 * source for a destination: it names the conflict target, not the
 * operation's real route.
 */
import type { JobInfo, Observation } from "../generated/api";

function basename(path: string): string {
  const segments = path.split(/[/\\]+/).filter((segment) => segment.length > 0);
  return segments[segments.length - 1] ?? path;
}

function capitalize(value: string): string {
  if (value.length === 0) return value;
  return value[0]!.toUpperCase() + value.slice(1);
}

function gerund(verb: string): string {
  if (verb.endsWith("e") && !verb.endsWith("ee")) return `${verb.slice(0, -1)}ing`;
  return `${verb}ing`;
}

/**
 * Wire verbs whose mechanical gerund is not English (UX-12: "Mkdiring",
 * "Create-filing", "Multi-renaming", "Trashing"). Everything else reads
 * fine as `gerund(verb)`.
 */
const PROSE_VERBS: Record<string, string> = {
  mkdir: "Creating folder",
  "create-file": "Creating file",
  "create-links": "Creating links",
  "multi-rename": "Renaming",
  trash: "Moving to Trash",
  "change-attributes": "Changing attributes",
  "split-file": "Splitting",
  "combine-files": "Combining",
  "test-archive": "Testing",
};

function proseVerb(verb: string): string {
  return PROSE_VERBS[verb] ?? capitalize(gerund(verb));
}

export function operationTitle(job: JobInfo, observation: Observation | undefined): string {
  if (!observation) return `${job.verb} job ${job.id}`;

  const verb = proseVerb(job.verb);
  const route = observation.route;
  if ("Transfer" in route) {
    // Sources can include directories. Only file outcomes count recursive files.
    return `${verb} to ${basename(route.Transfer.destination)}`;
  }
  if ("Rename" in route) return `${verb} ${basename(route.Rename.from)}`;
  if ("Remove" in route) {
    const count = route.Remove.targets.count;
    const items = `${count} ${count === 1 ? "item" : "items"}`;
    return job.verb === "trash" ? `Moving ${items} to Trash` : `${verb} ${items}`;
  }
  if ("Create" in route) return `${verb} ${basename(route.Create.path)}`;
  if ("MultiRename" in route) {
    const count = route.MultiRename.pairs.count;
    return `${verb} ${count} ${count === 1 ? "item" : "items"}`;
  }
  if ("Modify" in route) {
    const count = route.Modify.targets.count;
    return `${verb} ${count} ${count === 1 ? "item" : "items"}`;
  }
  return verb;
}
