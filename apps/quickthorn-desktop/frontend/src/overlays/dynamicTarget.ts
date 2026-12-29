import type { ApiError, DynamicResolveArgs, DynamicResolveSource, DynamicTargetError, DynamicTargetResolution, Query, QueryResult, ResolvedFolderDestination } from "../generated/api";
import { CoreError } from "../coreError";

export function resolvedDestination(result?: DynamicTargetResolution | null): ResolvedFolderDestination | null {
  return result?.status === "complete" && result.outcome?.kind === "resolved" ? result.outcome.destination : null;
}
export function dynamicError(error?: ApiError | null): DynamicTargetError | null {
  return error?.kind && typeof error.kind === "object" && "DynamicTarget" in error.kind ? error.kind.DynamicTarget.error : null;
}
/** Present the typed cause; diagnostics and native identities stay in core data. */
export function dynamicErrorText(error: ApiError): string {
  const cause = dynamicError(error);
  if (!cause) return error.reason;
  switch (cause.kind) {
    case "invalid_template": return `Invalid template${cause.token ? ` token ${cause.token}` : ""}.${cause.suggestion ? ` Use ${cause.suggestion}.` : ""}`;
    case "local_only_token": return `Token ${cause.token} is only available for local folders.`;
    case "undefined_variable": return `Variable ${cause.name} is undefined on this machine.`;
    case "empty_variable": return `Variable ${cause.name} is empty.`;
    case "environment_value_too_long": return `Variable ${cause.name} exceeds the ${cause.max}-byte limit.`;
    case "unavailable_known_folder": return `The ${cause.folder} folder is unavailable on this machine.`;
    case "local_date_unavailable": return "The local date is unavailable.";
    case "invalid_resolved_path": return `The resolved path is invalid${cause.token ? ` for ${cause.token}` : ""}.`;
    case "needs_resolution": return "Use Show target to resolve this template.";
    case "no_match": return `No folder matches ${cause.pattern}.`;
    case "too_many_entries": return `The folder contains more than ${cause.limit} entries.`;
    case "unsupported_location": return "This target is not supported in this location.";
    case "cancelled": return "Resolution cancelled.";
    case "resolution_expired": return "This preview expired. Show the target again.";
    case "no_repository": return "The current folder is outside a repository.";
    case "no_current_folder": return "Choose a current folder first.";
    case "missing_folder": return "This folder does not exist.";
  }
}
export interface DynamicDetail {
  resolving: boolean;
  resolution?: DynamicTargetResolution;
  error?: ApiError;
}
export function detailDestination(detail?: DynamicDetail): ResolvedFolderDestination | null {
  const error = dynamicError(detail?.error);
  return resolvedDestination(detail?.resolution) ?? (error?.kind === "missing_folder" ? error.plan.resolved : null);
}
interface PreviewWork { args: DynamicResolveArgs; retired: boolean; timer?: ReturnType<typeof setTimeout>; wake?: () => void }
function sameSource(a: DynamicResolveSource, b: DynamicResolveSource): boolean {
  if (a.kind === "favorite" && b.kind === "favorite") return a.id === b.id && a.side === b.side;
  if (a.kind !== "draft" || b.kind !== "draft") return false;
  const first = a.target, second = b.target;
  return first.kind === "template" && second.kind === "template" ? first.template === second.template
    : first.kind === "remote_template" && second.kind === "remote_template" && first.template === second.template && first.connection_id === second.connection_id;
}

/** One explicit detail request. Queries never enter the serialized command queue. */
export class DynamicTargetPreview {
  #work: PreviewWork | undefined;
  #generation = 0;
  constructor(private readonly query: (q: Query) => Promise<QueryResult>, private readonly cancel: (intent: string) => Promise<unknown>) {}

  retire(): void {
    const work = this.#work;
    this.#work = undefined;
    if (!work) return;
    work.retired = true; clearTimeout(work.timer); work.wake?.();
    void this.cancel(work.args.intent).catch(() => {});
  }

  async start(input: Omit<DynamicResolveArgs, "intent" | "generation">, publish: (detail: DynamicDetail) => void): Promise<DynamicTargetResolution | null> {
    this.retire();
    // Cancellation addresses an intent, not a generation. Distinct request intents
    // let us retire a late admission without cancelling its successor.
    const args = { ...input, intent: "favorite-detail-" + crypto.randomUUID(), generation: ++this.#generation };
    const work: PreviewWork = { args, retired: false };
    this.#work = work;
    publish({ resolving: true });
    try {
      let response = await this.query({ ResolveFavoriteTarget: { query: args } });
      for (;;) {
        if (work.retired) { await this.cancel(args.intent); return null; }
        if (!("FavoriteTargetResolution" in response)) throw new Error("Expected a favorite target resolution");
        const resolution = response.FavoriteTargetResolution;
        if (resolution.intent !== args.intent || resolution.generation !== args.generation
          || !sameSource(resolution.source, args.source)) throw new Error("The target resolution belongs to another request");
        publish({ resolving: resolution.status === "pending", resolution,
          error: resolution.outcome?.kind === "error" ? resolution.outcome.error : undefined });
        if (resolution.status !== "pending") return resolution;
        await new Promise<void>(resolve => { work.wake = resolve; work.timer = setTimeout(resolve, 20); });
        work.wake = undefined;
        if (work.retired) return null;
        response = await this.query({ FavoriteTargetResolution: { intent: args.intent, generation: args.generation } });
      }
    } catch (error) {
      if (work.retired) { await this.cancel(args.intent).catch(() => {}); return null; }
      publish({ resolving: false, error: error instanceof CoreError ? error.api : { kind: "Vfs", reason: String(error), action: null, target: null } });
      return null;
    }
  }
}
