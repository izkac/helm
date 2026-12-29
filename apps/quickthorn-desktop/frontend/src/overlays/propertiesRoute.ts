/**
 * Properties route — one command, one dialog, never both.
 *
 * Core decides (`Query::PropertiesRoute`) from the same selection-or-cursor
 * snapshot every other file handoff uses, and this module performs the
 * decision: the operating system's own dialog when every chosen entry has an
 * OS path and the route is reachable, otherwise Quickthorn's own bounded dialog with
 * the reason core gave. A mixed set is never split and no entry is ever
 * dropped to make the system route apply — core answers with either every path
 * or none, so this module is never in a position to split one.
 *
 * Two rules earn their own guards:
 *
 * 1. **A failure still answers the question.** An absent, refusing or
 *    timed-out system route opens Quickthorn's dialog with the platform's own
 *    reason, rather than ending the command with nothing shown. This is also
 *    how the desktop learns the route is missing at all: the route query is
 *    answered under the shell's one workspace lock, so it deliberately does
 *    not probe availability, and the handoff — which runs off that lock —
 *    reports it instead.
 * 2. **A superseded request stays quiet.** Nothing is opened while the handoff
 *    is in flight, so the pane stays usable, and a late answer from a request
 *    the user has already replaced cannot open a second dialog.
 */
import type {
  FileSource,
  FolderTarget,
  PropertiesRoute,
  Query,
  QueryResult,
} from "../generated/api";

/** Prefix for every "the system dialog was not used" reason core also uses. */
export const SYSTEM_UNAVAILABLE_PREFIX = "System dialog unavailable for these files";

/**
 * What the shell's `show_system_properties` command rejects with.
 *
 * `kind` tells a refusal Quickthorn made itself from a route that is not there.
 * The router does not branch on it: core validates the same count and path
 * rules before it ever answers `System`, so only `Unavailable` can reach here,
 * and one sentence carrying the platform's own message is what the reader
 * needs either way. The kinds stay distinct on the wire because the shell
 * cannot know what its caller already checked.
 */
export interface PropertiesHandoffError {
  kind: "Refused" | "Unavailable";
  message: string;
}

/**
 * Which dialog this request ended at, that a newer one replaced it, or — for a
 * captured folder only — that core refused the folder (it is no longer shown).
 */
export type PropertiesOutcome = "system" | "fallback" | "superseded" | "refused";

export interface PropertiesRouterDeps {
  query: (request: Query) => Promise<QueryResult>;
  /** Hand the exact paths to the OS dialog; rejects with a handoff error. */
  handOff: (paths: string[]) => Promise<void>;
  /** The pane's rendered identity, read once per request. */
  source: () => FileSource | null;
  /**
   * Open Quickthorn's own bounded dialog for the whole captured set. `null` means
   * there is no route reason to show — the dialog reports its own problem.
   * `folder` is passed only for a folder request: the dialog must capture that
   * folder, not the pane's chosen set.
   */
  openFallback: (reason: string | null, folder?: FolderTarget) => void | Promise<void>;
  /** Show why core refused a captured folder; nothing else is opened. */
  refused?: (reason: string) => void;
}

export interface PropertiesRouter {
  /** Route one Properties invocation. */
  route: () => Promise<PropertiesOutcome>;
  /** Route Properties for a background menu's captured folder itself. */
  routeFolder: (folder: FolderTarget) => Promise<PropertiesOutcome>;
}

function isHandoffError(error: unknown): error is PropertiesHandoffError {
  return (
    typeof error === "object" &&
    error !== null &&
    "kind" in error &&
    "message" in error &&
    typeof (error as { message: unknown }).message === "string"
  );
}

/** The visible sentence for a handoff that did not happen. */
function handoffReason(error: unknown): string {
  const message = isHandoffError(error)
    ? error.message
    : error instanceof Error
      ? error.message
      : String(error);
  return `${SYSTEM_UNAVAILABLE_PREFIX}: ${message}`;
}

export function createPropertiesRouter(deps: PropertiesRouterDeps): PropertiesRouter {
  // Bumped by every request: the only thing a late answer may do is notice it
  // is late. Without this, a slow system route that fails after the user
  // pressed Properties again would open a dialog over the newer request.
  let generation = 0;

  async function route(): Promise<PropertiesOutcome> {
    const gen = ++generation;
    const fallback = async (reason: string | null): Promise<PropertiesOutcome> => {
      if (gen !== generation) return "superseded";
      await deps.openFallback(reason);
      return "fallback";
    };
    const source = deps.source();
    if (source === null || source.source_id === 0) {
      // No rendered identity to address: Quickthorn's dialog reports that itself
      // rather than the platform being asked about paths nobody captured.
      return fallback(null);
    }
    let decided;
    try {
      const result = await deps.query({ PropertiesRoute: { source } });
      if (!("PropertiesRoute" in result)) {
        throw new Error(`expected a properties route, got ${Object.keys(result)[0]}`);
      }
      decided = result.PropertiesRoute;
    } catch (error) {
      return fallback(error instanceof Error ? error.message : String(error));
    }
    return perform(gen, decided, fallback);
  }

  async function routeFolder(folder: FolderTarget): Promise<PropertiesOutcome> {
    const gen = ++generation;
    const fallback = async (reason: string | null): Promise<PropertiesOutcome> => {
      if (gen !== generation) return "superseded";
      await deps.openFallback(reason, folder);
      return "fallback";
    };
    let decided: PropertiesRoute;
    try {
      const result = await deps.query({ FolderPropertiesRoute: { folder } });
      if (!("PropertiesRoute" in result)) {
        throw new Error(`expected a properties route, got ${Object.keys(result)[0]}`);
      }
      decided = result.PropertiesRoute;
    } catch (error) {
      // A refused folder (the pane moved on) gets no dialog at all: Quickthorn's
      // dialog would only be refused again, and nothing may stand in for it.
      if (gen !== generation) return "superseded";
      deps.refused?.(error instanceof Error ? error.message : String(error));
      return "refused";
    }
    return perform(gen, decided, fallback);
  }

  async function perform(
    gen: number,
    decided: PropertiesRoute,
    fallback: (reason: string | null) => Promise<PropertiesOutcome>,
  ): Promise<PropertiesOutcome> {
    if (gen !== generation) return "superseded";
    if (decided.route !== "System") {
      return fallback(decided.reason ?? SYSTEM_UNAVAILABLE_PREFIX);
    }
    try {
      await deps.handOff(decided.paths);
    } catch (error) {
      return fallback(handoffReason(error));
    }
    // "system" even if a newer request has since started: the operating
    // system's dialog is on screen for this set, which is what this request
    // was asked to do. Superseding only silences what has NOT happened yet.
    return "system";
  }

  return { route, routeFolder };
}
