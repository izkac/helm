/**
 * Observable connection attempts — the typed stage a pending `begin` is in and
 * the distinct connection/open/save/keychain halves of its terminal snapshot.
 *
 * Core owns the attempt (`connections.attempt.begin` names it, `.cancel`
 * abandons the observed one, `.retry_save` / `.retry_keychain` /
 * `.retry_listing` / `.retry_open` repeat exactly one failed operation). This
 * module owns none of that: it reads the typed stage and the separate outcome
 * halves off `Query::ConnectionAttempt` and turns them into the surfaces the
 * editor renders. Nothing here parses a reason string or invents a percentage;
 * a label comes from the typed stage value alone (`connection-attempts` spec,
 * "Typed stages").
 *
 * Retries are deliberately dumb dispatches: a retry command carries only the
 * attempt id (plus the keychain consent that never inherits), so Retry save and
 * Retry keychain can never repeat the successful connection they followed.
 */
import type {
  CatalogueMount,
  Command,
  ConnectionAttemptAction,
  ConnectionAttemptFailureKind,
  ConnectionAttemptFolderInfo,
  ConnectionAttemptOpen,
  ConnectionAttemptSnapshot,
  ConnectionAttemptStage,
  ConnectionEndpointInfo,
  ConnectionOutcome,
  KeychainOutcome,
  PaneSide,
  Query,
  QueryResult,
  SaveOutcome,
} from "../generated/api";
import { ambiguousMountCandidates } from "./mountChoice";
import type { HostKeyEvidence, HostKeyPrompt } from "./connections";

export type AttemptQueryFn = (query: Query) => Promise<QueryResult>;
export type AttemptDispatchFn = (command: Command) => Promise<QueryResult | null>;

/** The typed stage plus the one label derived from it. */
export interface AttemptStageView {
  stage: ConnectionAttemptStage;
  /** Human label for the stage value; never parsed text, never a percentage. */
  label: string;
  /** The OS owns the wait and cannot be cancelled — Stop waiting applies. */
  osWait: boolean;
}

const STAGE_LABELS: Record<ConnectionAttemptStage, string> = {
  authenticating: "Signing in",
  awaiting_os: "Waiting for the system",
  credentials_required: "Sign-in required",
  finished: "Finished",
  locating_mount: "Locating the mount",
  opening: "Opening the folder",
  validating: "Checking the address",
  verifying_host: "Verifying the server",
};

export function attemptStageView(stage: ConnectionAttemptStage): AttemptStageView {
  return {
    label: STAGE_LABELS[stage],
    osWait: stage === "awaiting_os",
    stage,
  };
}

/** The terminal halves exactly as the wire reported them, kept separate. */
export interface ConnectionAttemptOutcomes {
  connection: ConnectionOutcome;
  open: ConnectionAttemptOpen;
  save: SaveOutcome | null;
  keychain: KeychainOutcome | null;
  folder: ConnectionAttemptFolderInfo | null;
}

export function attemptOutcomes(
  snapshot: ConnectionAttemptSnapshot,
): ConnectionAttemptOutcomes | null {
  const terminal = snapshot.terminal;
  if (terminal == null) return null;
  return {
    connection: terminal.connection,
    folder: terminal.folder ?? null,
    keychain: terminal.keychain ?? null,
    open: terminal.open,
    save: terminal.save ?? null,
  };
}

/**
 * The distinct things a person may need to act on, derived from the terminal
 * halves. "Connected but not saved" (`connected` true, `saveFailure` set) is a
 * different state from "not connected" (`connectionFailure` set); a denied
 * folder is a folder failure over a usable connection, never an offline
 * endpoint; and a failed keychain write leaves the connection usable.
 */
export interface AttemptOutcomeSurfaces {
  connected: boolean;
  opened: boolean;
  saved: boolean;
  keychainStored: boolean;
  /** The mount is usable but the shortcut was refused: Retry save / Continue. */
  connectedButNotSaved: boolean;
  /** A `save_only` attempt: the record was written and nothing connected. */
  savedNotConnected: boolean;
  /** A usable connection whose captured navigation is gone: offer Open. */
  canOpen: boolean;
  folderDenied: { root: string; reason: string } | null;
  connectionFailure: { kind: ConnectionAttemptFailureKind; reason: string } | null;
  saveFailure: { reason: string } | null;
  keychainFailure: { reason: string } | null;
  /**
   * The presented SSH host key when the connect was refused for trust. The
   * typed terminal carries the real algorithm and complete fingerprint, so an
   * SFTP attempt can raise the same TOFU/mismatch step the routed command does
   * (group-5 review RG-6). Never mined from the reason text.
   */
  hostKeyPrompt: HostKeyPrompt | null;
}

export function connectionAttemptSurfaces(
  snapshot: ConnectionAttemptSnapshot,
): AttemptOutcomeSurfaces | null {
  const terminal = snapshot.terminal;
  if (terminal == null) return null;
  const connection = terminal.connection;
  const connected = connection.outcome === "connected";
  // Save only's own "not connected" half is the point of the action, not a
  // connection failure to report.
  const saveOnly = snapshot.action === "save_only";
  const save = terminal.save ?? null;
  const keychain = terminal.keychain ?? null;
  const folder = terminal.folder ?? null;
  const saveFailure =
    save?.outcome === "failed" ? { reason: save.reason } : null;
  const keychainFailure =
    keychain?.outcome === "failed" ? { reason: keychain.reason } : null;
  const unavailable = folder?.unavailable;
  const folderDenied =
    folder != null && unavailable != null && unavailable !== ""
      ? { reason: unavailable, root: folder.root }
      : null;
  let connectionFailure: { kind: ConnectionAttemptFailureKind; reason: string } | null =
    null;
  let hostKeyPrompt: HostKeyPrompt | null = null;
  if (connection.outcome === "failed" && !saveOnly) {
    connectionFailure = { kind: connection.failure, reason: connection.reason };
    hostKeyPrompt = attemptHostKeyPrompt(connectionFailure, connection.host_key);
  }
  return {
    canOpen: connected && terminal.open !== "navigated",
    connected,
    connectedButNotSaved: connected && saveFailure != null,
    connectionFailure,
    folderDenied,
    hostKeyPrompt,
    keychainFailure,
    keychainStored: keychain?.outcome === "stored",
    opened: terminal.open === "navigated",
    saveFailure,
    saved: save?.outcome === "saved",
    savedNotConnected: saveOnly && !connected && save?.outcome === "saved",
  };
}

/**
 * The trust step a settled attempt asks for, built only from the typed failure
 * kind and the presented-key evidence the wire carried. Blank evidence is not
 * evidence, so it refuses the step rather than rendering an empty fingerprint.
 */
function attemptHostKeyPrompt(
  failure: { kind: ConnectionAttemptFailureKind } | null,
  evidence: HostKeyEvidence | null | undefined,
): HostKeyPrompt | null {
  if (failure == null || evidence == null) return null;
  const kind =
    failure.kind === "host_key_untrusted"
      ? ("untrusted" as const)
      : failure.kind === "host_key_mismatch"
        ? ("mismatch" as const)
        : null;
  if (kind == null) return null;
  const algorithm = evidence.algorithm?.trim() ?? "";
  const fingerprint = evidence.fingerprint?.trim() ?? "";
  if (algorithm === "" || fingerprint === "") return null;
  return {
    algorithm,
    fingerprint,
    host: evidence.host,
    kind,
    port: evidence.port,
  };
}

/** Secret-free shortcut the attempt persists when a save was requested. */
export interface AttemptSaveIntent {
  nickname: string;
  kind?: "sftp" | "smb" | "ftps" | "ftp" | "webdav";
  unencrypted?: boolean;
  tls_mode?: "explicit" | "implicit" | "none";
  bearer?: boolean;
  host: string;
  port?: number;
  username?: string;
  remote_root?: string;
  share?: string;
  auto_reconnect?: boolean;
}

export interface AttemptBeginRequest {
  kind: "sftp" | "smb" | "ftps" | "ftp" | "webdav";
  unencrypted?: boolean;
  tls_mode?: "explicit" | "implicit" | "none";
  bearer?: boolean;
  host: string;
  port?: number;
  username?: string;
  /** Session password, or the key's passphrase when `auth` is `key`. */
  password?: string;
  /** SFTP sign-in method; omitted means password. */
  auth?: "password" | "key" | "agent";
  key_file?: string;
  remote_root?: string;
  share?: string;
  pane?: PaneSide;
  store_secret?: boolean;
  accept_new_host_key?: boolean;
  save?: AttemptSaveIntent;
}

export interface ConnectionAttemptObservation {
  attempt: number | null;
  action: ConnectionAttemptAction | null;
  endpoint: ConnectionEndpointInfo | null;
  /** The typed stage currently observed; null before any observation. */
  stage: AttemptStageView | null;
  pending: boolean;
  /** Stop waiting is offered only while an uncancellable OS window is awaited. */
  canStopWaiting: boolean;
  outcomes: ConnectionAttemptOutcomes | null;
  surfaces: AttemptOutcomeSurfaces | null;
  /** Typed `AmbiguousMount` candidates for the existing mount-choice overlay. */
  mountChoice: CatalogueMount[] | null;
  error: string | null;
}

export interface ConnectionAttemptController {
  snapshot: () => ConnectionAttemptObservation;
  begin: (request: AttemptBeginRequest) => Promise<void>;
  saveOnly: (request: AttemptBeginRequest) => Promise<void>;
  observe: () => Promise<void>;
  /** The `ConnectionAttemptsChanged` invalidation names an address, not data. */
  notifyAttemptsChanged: () => Promise<void>;
  stopWaiting: () => Promise<void>;
  open: () => Promise<void>;
  retrySave: () => Promise<void>;
  retryKeychain: (storeSecret: boolean) => Promise<void>;
  retryListing: () => Promise<void>;
  retryOpen: () => Promise<void>;
  continueWithoutSaving: () => void;
  dismissMountChoice: () => void;
}

function errorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

function emptyObservation(): ConnectionAttemptObservation {
  return {
    action: null,
    attempt: null,
    canStopWaiting: false,
    endpoint: null,
    error: null,
    mountChoice: null,
    outcomes: null,
    pending: false,
    stage: null,
    surfaces: null,
  };
}

function beginArgs(
  attempt: number,
  action: ConnectionAttemptAction,
  request: AttemptBeginRequest,
): Record<string, unknown> {
  const args: Record<string, unknown> = {
    action,
    attempt,
    host: request.host,
    kind: request.kind,
  };
  if (request.unencrypted !== undefined) args.unencrypted = request.unencrypted;
  if (request.tls_mode !== undefined) args.tls_mode = request.tls_mode;
  if (request.bearer !== undefined) args.bearer = request.bearer;
  if (request.port !== undefined) args.port = request.port;
  if (request.username !== undefined) args.username = request.username;
  if (request.password !== undefined) args.password = request.password;
  if (request.auth !== undefined) args.auth = request.auth;
  if (request.key_file !== undefined) args.key_file = request.key_file;
  if (request.remote_root !== undefined) args.remote_root = request.remote_root;
  if (request.share !== undefined) args.share = request.share;
  if (request.store_secret !== undefined) args.store_secret = request.store_secret;
  if (request.accept_new_host_key !== undefined) {
    args.accept_new_host_key = request.accept_new_host_key;
  }
  if (request.save !== undefined) args.save = request.save;
  // Save only never touches a pane; that is the whole difference between
  // saving a shortcut and connecting it.
  if (action === "connect_and_open" && request.pane !== undefined) {
    args.pane = request.pane;
  }
  return args;
}

/**
 * Stateful attempt observer over injected query/dispatch.
 *
 * `nextAttemptId` is injectable so a caller (and a test) can name the attempt
 * deterministically; production mints increasing ids.
 */
let nextUiAttempt = 0;

export function createConnectionAttemptController(deps: {
  query: AttemptQueryFn;
  dispatch: AttemptDispatchFn;
  nextAttemptId?: () => number;
  /** Observe an attempt already started by a folder intent, without reconnecting. */
  initialAttempt?: number;
}): ConnectionAttemptController {
  // Observing a core-minted routed ID never advances the caller-owned ID space.
  const nextAttemptId = deps.nextAttemptId ?? (() => ++nextUiAttempt);
  let state = { ...emptyObservation(), attempt: deps.initialAttempt ?? null };
  let dismissSaveFailure = false;

  function apply(snapshot: ConnectionAttemptSnapshot): void {
    const terminal = snapshot.terminal ?? null;
    let surfaces = terminal ? connectionAttemptSurfaces(snapshot) : null;
    if (dismissSaveFailure && surfaces) {
      surfaces = { ...surfaces, connectedButNotSaved: false, saveFailure: null };
    }
    state = {
      action: snapshot.action,
      attempt: snapshot.attempt,
      canStopWaiting:
        terminal == null &&
        snapshot.pending != null &&
        snapshot.stage === "awaiting_os",
      endpoint: snapshot.endpoint,
      error: state.error,
      mountChoice: state.mountChoice,
      outcomes: terminal ? attemptOutcomes(snapshot) : null,
      pending: terminal == null && snapshot.pending != null,
      stage: attemptStageView(snapshot.stage),
      surfaces,
    };
  }

  function handleRefusal(err: unknown): void {
    const candidates = ambiguousMountCandidates(err);
    if (candidates) {
      state = { ...state, error: null, mountChoice: candidates };
      return;
    }
    state = { ...state, error: errorMessage(err) };
  }

  async function observe(): Promise<void> {
    const attempt = state.attempt;
    if (attempt == null) return;
    let snapshot: ConnectionAttemptSnapshot | null = null;
    try {
      const result = await deps.query({ ConnectionAttempt: { attempt } });
      if (!("ConnectionAttempt" in result)) return;
      snapshot = result.ConnectionAttempt;
    } catch (err) {
      state = { ...state, error: errorMessage(err) };
      return;
    }
    if (snapshot == null) return;
    apply(snapshot);
  }

  async function start(
    action: ConnectionAttemptAction,
    request: AttemptBeginRequest,
  ): Promise<void> {
    const attempt = nextAttemptId();
    state = {
      ...emptyObservation(),
      action,
      attempt,
    };
    dismissSaveFailure = false;
    try {
      await deps.dispatch({
        Execute: {
          args: beginArgs(attempt, action, request),
          id: "connections.attempt.begin",
        },
      });
    } catch (err) {
      handleRefusal(err);
      return;
    }
    await observe();
  }

  /** Dispatch one attempt-addressed command, then re-read the attempt. */
  async function runOnObserved(
    id: string,
    args: Record<string, unknown>,
  ): Promise<void> {
    const attempt = state.attempt;
    if (attempt == null) {
      throw new Error("no observed connection attempt");
    }
    try {
      await deps.dispatch({ Execute: { args: { attempt, ...args }, id } });
    } catch (err) {
      handleRefusal(err);
      return;
    }
    await observe();
  }

  return {
    begin: (request) => start("connect_and_open", request),
    continueWithoutSaving: () => {
      // Declining the save is a local choice: nothing is dispatched and the
      // usable connection stays exactly as it landed.
      dismissSaveFailure = true;
      if (state.surfaces) {
        state = {
          ...state,
          surfaces: {
            ...state.surfaces,
            connectedButNotSaved: false,
            saveFailure: null,
          },
        };
      }
    },
    dismissMountChoice: () => {
      state = { ...state, mountChoice: null };
    },
    notifyAttemptsChanged: observe,
    observe,
    open: () => runOnObserved("connections.attempt.open", {}),
    retryKeychain: (storeSecret) =>
      runOnObserved("connections.attempt.retry_keychain", {
        store_secret: storeSecret,
      }),
    retryListing: () => runOnObserved("connections.attempt.retry_listing", {}),
    retryOpen: () => runOnObserved("connections.attempt.retry_open", {}),
    retrySave: () => runOnObserved("connections.attempt.retry_save", {}),
    saveOnly: (request) => start("save_only", request),
    snapshot: () => ({ ...state }),
    stopWaiting: () => runOnObserved("connections.attempt.cancel", {}),
  };
}
