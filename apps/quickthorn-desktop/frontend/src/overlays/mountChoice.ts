/**
 * Exact mount choice (N19).
 *
 * One endpoint can be mounted more than once — a desktop session mount and a
 * system mount of the same share are different places with different
 * lifetimes. Core refuses to guess: `locations.open` without an explicit
 * location id comes back as `ApiErrorKind::AmbiguousMount` naming every
 * candidate. This module turns that refusal into a question a person can
 * answer, and then acts on exactly one mount.
 */
import type { CoreCommandGateway } from "../coreCommandGateway";
import { CoreError } from "../coreError";
import type { CatalogueMount, PaneSide } from "../generated/api";

export interface MountChoiceOption {
  /** The opaque location id. It identifies the option; it never labels it. */
  id: string;
  label: string;
  /** The mount root as the OS reports it — details, not a primary label. */
  detail: string;
  disconnectSupported: boolean;
  disconnectReason: string | null;
  mount: CatalogueMount;
}

/** Present each mount instance with the meaningful name core gave it. */
export function mountChoiceOptions(candidates: readonly CatalogueMount[]): MountChoiceOption[] {
  return candidates.map((mount) => ({
    id: mount.location_id,
    // An id-only label is the failure this screen exists to prevent; it is
    // only reached when core itself has no human-facing name to offer.
    label: mount.label.trim() === "" ? mount.location_id : mount.label,
    detail: mount.root,
    disconnectSupported: mount.disconnect_supported,
    disconnectReason: mount.disconnect_reason ?? null,
    mount,
  }));
}

/** The candidates core named on an ambiguous-open refusal, if that is what this is. */
export function ambiguousMountCandidates(error: unknown): CatalogueMount[] | null {
  if (!(error instanceof CoreError)) return null;
  const kind = error.api.kind;
  if (typeof kind === "object" && kind !== null && "AmbiguousMount" in kind) {
    return kind.AmbiguousMount.candidates;
  }
  return null;
}

export interface MountChoiceDeps {
  pane: PaneSide;
  commandGateway: Pick<CoreCommandGateway, "execute">;
}

/** Act on one named mount, never on "the first one". */
export function createMountChoice(deps: MountChoiceDeps) {
  return {
    async open(mount: CatalogueMount): Promise<void> {
      await deps.commandGateway.execute("locations.open", { id: mount.location_id, pane: deps.pane });
    },
  };
}
