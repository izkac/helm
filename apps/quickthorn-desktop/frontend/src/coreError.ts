import { displayPathText } from "./nativePath";
import type { ApiError } from "./generated/api";

/**
 * A core refusal, as it arrives from the bridge.
 *
 * Carries `target`, `reason` and `action` so callers retain the actionable
 * part of a refusal rather than displaying only its reason.
 */
export class CoreError extends Error {
  readonly api: ApiError;
  constructor(api: ApiError) {
    // Core sentences embed logical paths; people read them natively (UX-21).
    super(displayPathText(api.action ? `${api.reason} — ${api.action}` : api.reason));
    this.name = "CoreError";
    this.api = api;
  }
}

/** Convert a serialised ApiError or transport fault into the shared UI error. */
export function asCoreError(err: unknown): CoreError {
  if (typeof err === "object" && err !== null && "reason" in err) {
    return new CoreError(err as ApiError);
  }
  return new CoreError({
    kind: "Vfs",
    reason: `unexpected failure from the shell bridge: ${String(err)}`,
    target: null,
    action: null,
  } as ApiError);
}
