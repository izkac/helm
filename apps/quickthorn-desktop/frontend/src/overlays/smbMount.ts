/** State and request sequencing for the assisted SMB handoff dialog. */
import { writeClipboardText } from "../clipboard/text";
import type {
  OpenAttempt,
  Query,
  QueryResult,
  SmbMountAssistance,
} from "../generated/api";

export type SmbMountAssistanceStatus = "idle" | "loading" | "ready" | "error";

export interface SmbMountAssistanceSnapshot {
  host: string;
  share: string;
  plan: SmbMountAssistance | null;
  error: string | null;
  status: SmbMountAssistanceStatus;
}

export interface SmbMountAssistanceController {
  snapshot: () => SmbMountAssistanceSnapshot;
  setShare: (share: string) => void;
  preview: () => Promise<void>;
  dispose: () => void;
}

export type SmbMountQuery = (request: Query) => Promise<QueryResult>;
export type ClipboardWrite = (text: string) => Promise<void>;
export type SmbMountExecute = (
  id: string,
  args?: Record<string, unknown>,
) => Promise<unknown>;
export type SmbMountAction = "preview" | "copy" | "open";

export interface SmbMountActionSnapshot {
  share: string;
  busyAction: SmbMountAction | null;
  error: string | null;
  announcement: string;
}

export interface SmbMountActionGate {
  snapshot: () => SmbMountActionSnapshot;
  setShare: (share: string) => void;
  run: (
    action: SmbMountAction,
    operation: () => Promise<void>,
    success: string,
  ) => Promise<void>;
  dispose: () => void;
}

/**
 * Keep async action feedback attached to the share that started it. Changing
 * the share invalidates both success and failure from older work.
 */
export function createSmbMountActionGate(): SmbMountActionGate {
  let share = "";
  let busyAction: SmbMountAction | null = null;
  let error: string | null = null;
  let announcement = "";
  let generation = 0;
  let alive = true;

  return {
    snapshot: () => ({ announcement, busyAction, error, share }),
    setShare: (nextShare) => {
      if (nextShare === share) return;
      share = nextShare;
      generation += 1;
      busyAction = null;
      error = null;
      announcement = "";
    },
    run: async (action, operation, success) => {
      const actionGeneration = ++generation;
      const actionShare = share;
      busyAction = action;
      error = null;
      announcement = "";
      try {
        await operation();
        if (alive && actionGeneration === generation && actionShare === share) {
          announcement = success;
        }
      } catch (reason) {
        if (alive && actionGeneration === generation && actionShare === share) {
          error = reason instanceof Error ? reason.message : String(reason);
        }
      } finally {
        if (alive && actionGeneration === generation && actionShare === share) {
          busyAction = null;
        }
      }
    },
    dispose: () => {
      alive = false;
      generation += 1;
      busyAction = null;
    },
  };
}

/** Write only the exact copyable command returned by core. */
export async function copySmbMountCommand(
  command: string,
  writeText: ClipboardWrite = writeClipboardText,
): Promise<void> {
  await writeText(command);
}

/** Reads finished opens through `Query::OpenOutcomes` (report-once). */
export type SmbOpenOutcomeRead = () => Promise<OpenAttempt[]>;

/**
 * How an awaited open polls, and for how long.
 *
 * Core's interactive mount budget is 300 s — the operating system may be
 * showing an authentication dialog for all of it — so the total budget matches
 * it rather than giving up while the user is still typing a password. Each
 * poll is a query that takes the workspace lock, so the first few seconds are
 * sampled closely (a mount that is going to succeed usually does so there) and
 * the long tail is sampled once a second.
 */
export const OPEN_POLL_FAST_MS = 250;
export const OPEN_POLL_SLOW_MS = 1000;
export const OPEN_POLL_FAST_WINDOW_MS = 5000;
export const OPEN_POLL_BUDGET_MS = 300_000;

/**
 * Bounds on attempts read from core that no waiter has claimed yet.
 *
 * An unclaimed attempt is one whose waiter gave up, or never existed. Left
 * forever it would be handed to a *later* open of the same endpoint, which
 * would then report an error belonging to a request the user has forgotten.
 * `MAX_UNCLAIMED_OPENS` matches core's own retention bound.
 */
export const MAX_UNCLAIMED_OPENS = 32;
export const UNCLAIMED_OPEN_TTL_MS = 30_000;

interface BufferedOpen {
  attempt: OpenAttempt;
  readAtMs: number;
}

/** Attempts read from core but not yet claimed by their own waiter. */
const unclaimedOpens: BufferedOpen[] = [];

/** How many buffered attempts are waiting to be claimed (tests, diagnostics). */
export function unclaimedSmbOpenCount(): number {
  return unclaimedOpens.length;
}

/** Forget every buffered attempt. */
export function clearUnclaimedSmbOpens(): void {
  unclaimedOpens.length = 0;
}

function prune(nowMs: number): void {
  for (let index = unclaimedOpens.length - 1; index >= 0; index -= 1) {
    if (nowMs - (unclaimedOpens[index]?.readAtMs ?? 0) > UNCLAIMED_OPEN_TTL_MS) {
      unclaimedOpens.splice(index, 1);
    }
  }
  if (unclaimedOpens.length > MAX_UNCLAIMED_OPENS) {
    unclaimedOpens.splice(0, unclaimedOpens.length - MAX_UNCLAIMED_OPENS);
  }
}

const fold = (value: string) => value.trim().replace(/\.$/, "").toLocaleLowerCase();

/**
 * Is this the attempt this waiter asked for?
 *
 * Endpoint *and* origin: core records the pane and tab the open was captured
 * from, so an attempt from another pane belongs to another waiter even when
 * the host and share match. A waiter that named no pane asked for an open
 * that navigates nothing, and matches only an attempt with no pane either.
 */
function claimable(
  buffered: BufferedOpen,
  host: string,
  share: string,
  pane?: "left" | "right",
): boolean {
  const { attempt } = buffered;
  return (
    fold(attempt.host) === fold(host)
    && fold(attempt.share) === fold(share)
    && (attempt.pane ?? null) === (pane ?? null)
  );
}

/** Claim this waiter's attempt, leaving another waiter's attempt alone. */
function claimOpen(
  host: string,
  share: string,
  pane: "left" | "right" | undefined,
  nowMs: number,
): OpenAttempt | null {
  prune(nowMs);
  const index = unclaimedOpens.findIndex((buffered) => claimable(buffered, host, share, pane));
  if (index < 0) return null;
  return unclaimedOpens.splice(index, 1)[0]?.attempt ?? null;
}

const sleep = (ms: number) => new Promise<void>((resolve) => { setTimeout(resolve, ms); });

/** Test seams: an injected clock and a shorter budget keep waits deterministic. */
export interface SmbOpenWaitOptions {
  /** Pane the open was requested from, matched against the captured attempt. */
  pane?: "left" | "right";
  /** Total time to wait before giving up. */
  budgetMs?: number;
  /** Monotonic millisecond reading. */
  now?: () => number;
}

/**
 * Wait for the off-lock OS mount an accepted open started, and raise its
 * refusal with the same words the synchronous command used to return.
 *
 * Core runs the mount helper on a worker, so `execute` resolves as soon as the
 * request is accepted. Without this, a cancelled authentication dialog would
 * read as a successful Open.
 */
export async function awaitSmbOpenOutcome(
  host: string,
  share: string,
  readOutcomes: SmbOpenOutcomeRead,
  wait: (ms: number) => Promise<void> = sleep,
  options: SmbOpenWaitOptions = {},
): Promise<OpenAttempt> {
  const now = options.now ?? (() => Date.now());
  const budgetMs = options.budgetMs ?? OPEN_POLL_BUDGET_MS;
  const startedMs = now();
  for (;;) {
    const readAtMs = now();
    for (const attempt of await readOutcomes()) unclaimedOpens.push({ attempt, readAtMs });
    const claimed = claimOpen(host, share, options.pane, now());
    if (claimed) {
      if (claimed.error != null) throw new Error(claimed.error);
      return claimed;
    }
    const elapsedMs = now() - startedMs;
    const delayMs = elapsedMs < OPEN_POLL_FAST_WINDOW_MS ? OPEN_POLL_FAST_MS : OPEN_POLL_SLOW_MS;
    if (elapsedMs + delayMs > budgetMs) break;
    await wait(delayMs);
  }
  throw new Error(`The operating system did not answer for ${host}/${share}. Try Refresh.`);
}

/** Ask core to rebuild and open the plan from host/share, targeting a pane when given. */
export async function openSmbMountAssistance(
  host: string,
  share: string,
  execute: SmbMountExecute,
  pane?: "left" | "right",
  readOutcomes?: SmbOpenOutcomeRead,
  /** Poll delay between outcome reads; a test collapses it. */
  wait?: (ms: number) => Promise<void>,
): Promise<void> {
  await execute(
    "locations.open_smb_assist",
    pane == null ? { host, share } : { host, share, pane },
  );
  if (readOutcomes) await awaitSmbOpenOutcome(host, share, readOutcomes, wait, { pane });
}

export function createSmbMountAssistanceController(
  host: string,
  runQuery: SmbMountQuery,
): SmbMountAssistanceController {
  let share = "";
  let plan: SmbMountAssistance | null = null;
  let error: string | null = null;
  let status: SmbMountAssistanceStatus = "idle";
  let newestRequest = 0;
  let alive = true;

  return {
    snapshot: () => ({ error, host, plan, share, status }),
    setShare: (nextShare) => {
      if (nextShare === share) return;
      share = nextShare;
      plan = null;
      error = null;
      status = "idle";
      newestRequest += 1;
    },
    preview: async () => {
      const request = ++newestRequest;
      const requestedShare = share;
      if (requestedShare.trim() === "") {
        plan = null;
        error = "Enter a share name to preview assistance.";
        status = "error";
        return;
      }

      plan = null;
      error = null;
      status = "loading";
      try {
        const result = await runQuery({
          SmbMountAssistance: { host, share: requestedShare },
        });
        if (!alive || request !== newestRequest) return;
        if (!("SmbMountAssistance" in result)) {
          throw new Error(
            `expected an SmbMountAssistance result, got ${Object.keys(result)[0]}`,
          );
        }
        plan = result.SmbMountAssistance;
        error = null;
        status = "ready";
      } catch (reason) {
        if (!alive || request !== newestRequest) return;
        plan = null;
        error = reason instanceof Error ? reason.message : String(reason);
        status = "error";
      }
    },
    dispose: () => {
      alive = false;
      newestRequest += 1;
    },
  };
}
