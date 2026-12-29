/**
 * Pure connection-manager controller — Query::Connections list with a
 * selected-record detail (stable record id is the mutation identity),
 * create/update-by-id, addresed rename and Forget, connect routing (keychain vs
 * first-time password → locations.connect + store_password), TOFU / mismatch
 * prompts keyed off typed ApiErrorKind. No DOM; overlay chrome is
 * ConnectionsOverlay.tsx (task 6.2).
 */
import { CoreError } from "../api";
import type {
  ApiErrorKind,
  Command,
  ConnectionAttemptsResult,
  ConnectionAttemptSnapshot,
  ConnectionInfo,
  Query,
  QueryResult,
  RestoreSnapshotResult,
} from "../generated/api";
import {
  mountDisconnectRefusal,
  type MountDisconnectRefusal,
} from "./mountDisconnect";

/** How an SFTP connection signs in (core `SftpAuthMethod`). */
export type SftpAuthMethod = "password" | "key" | "agent";

/**
 * Wire fields for a chosen sign-in method. Empty when the source never chose
 * one, so an update that does not know the method keeps the stored one.
 */
interface TransportFields {
  tls_mode?: "explicit" | "implicit" | "none";
  unencrypted?: boolean;
  bearer?: boolean;
}

export function sftpAuthArgs(source: Pick<ConnectionInfo, "tls_mode" | "unencrypted" | "bearer"> & {
  auth?: SftpAuthMethod;
  key_file?: string | null;
}): TransportFields & { auth?: SftpAuthMethod; key_file?: string } {
  if (source.unencrypted != null || source.tls_mode || source.bearer) {
    return {
      unencrypted: source.unencrypted ?? false,
      ...(source.tls_mode ? { tls_mode: source.tls_mode } : {}),
      ...(source.bearer != null ? { bearer: source.bearer } : {}),
    };
  }
  if (source.auth === undefined) return {};
  return source.auth === "key"
    ? { auth: "key", key_file: source.key_file ?? "" }
    : { auth: source.auth };
}

export interface ConnectionFormState extends TransportFields {
  nickname: string;
  host: string;
  port: number;
  username: string;
  remote_root: string;
  auto_reconnect: boolean;
  kind: "sftp" | "ftps" | "ftp" | "webdav";
  auth?: SftpAuthMethod;
  key_file?: string;
}

/** First-time password entry — never persisted into the form/store. */
export interface PasswordPrompt {
  nickname: string;
  host: string;
  port: number;
  username: string;
  remote_root: string;
  /** Set for a key sign-in: the secret asked for is this key's passphrase. */
  key_file?: string;
}

/**
 * Non-secret evidence of the key a server actually presented, straight off the
 * typed `ApiErrorKind` payload. `fingerprint` is the complete SHA256 string and
 * `algorithm` the OpenSSH key type — a prompt shows these instead of inventing
 * or shortening anything.
 */
export interface HostKeyEvidence {
  host: string;
  port: number;
  /** OpenSSH key-type name of the presented key (`ssh-ed25519`, `ssh-rsa`, …). */
  algorithm: string;
  /** Complete SHA256 fingerprint of the presented key (`SHA256:…`). */
  fingerprint: string;
}

export type HostKeyPrompt =
  | ({ kind: "untrusted" } & HostKeyEvidence)
  | ({ kind: "mismatch" } & HostKeyEvidence);

/**
 * The credential half of one authenticated attempt, read off the attempt's
 * terminal snapshot — never off `locations.connect`, which reports only whether
 * the connection succeeded. `stored: false` is a usable connection whose
 * credential was declined or refused, never a failed connect.
 */
export type CredentialStorage =
  | { stored: true }
  | {
      stored: false;
      reason: string;
      /**
       * The settled attempt the failed write belongs to, when there was one.
       * `null` when the keychain was never asked (declined consent), so a Retry
       * can address exactly that attempt.
       */
      attempt: number | null;
    };

/**
 * Terminal attempts the keychain half is read from. Core retains a bounded,
 * oldest-first vector, so the read pages a small window from its newest end
 * rather than asking for the first rows.
 */
const CREDENTIAL_ATTEMPT_WINDOW = 8;

/**
 * What a pending dirty-edit confirmation would do once the edit is resolved:
 * switch the editor to another record, or leave the manager.
 */
export type DiscardAction =
  | { kind: "select"; id: string }
  | { kind: "close" };

export interface ConnectionsSnapshot {
  connectSucceeded: boolean;
  connections: ConnectionInfo[];
  form: ConnectionFormState;
  /** Selected-record detail: the stable id of the shown record, or null. */
  selectedId: string | null;
  /** Record the detail form belongs to; null while the detail is a create. */
  editingId: string | null;
  /** Nickname being edited, or null when the form is for create. */
  editingNickname: string | null;
  /**
   * The detail form differs from the stored record. Every save/rename path
   * compares against the wire record, so a value typed and then undone is
   * clean again.
   */
  dirty: boolean;
  /** Open dirty-edit confirmation — discard vs continue editing. */
  discard: DiscardAction | null;
  /** Record awaiting confirmed Forget, or null when no confirmation is open. */
  pendingForgetId: string | null;
  /**
   * Stable id DOM focus belongs to after the next render. It survives a
   * refresh/row change and only falls to a neighbour when the record is gone.
   */
  focusId: string | null;
  /**
   * The person asked for this focus move (selected a row, saved a create), so
   * the overlay claims the row even if focus was on a form control.
   */
  focusIntent: boolean;
  loading: boolean;
  /** Load/mutation failure reason — never silently empty on malformed store. */
  error: string | null;
  open: boolean;
  passwordPrompt: PasswordPrompt | null;
  hostKeyPrompt: HostKeyPrompt | null;
  deleteConfirmNickname: string | null;
  /** Credential half of the last authenticated attempt; null when none ran. */
  credential: CredentialStorage | null;
  /** A submitted password was refused; the prompt stays open for another try. */
  credentialRejected: boolean;
  /**
   * A refused Disconnect. The workspace is authoritative: while this is set the
   * mount stays exactly as core last reported it, and the surface offers the
   * queue link instead of a force option.
   */
  disconnectRefusal: MountDisconnectRefusal | null;
  /**
   * Startup auto-reconnect failures by nickname, from `Query::RestoreSnapshot`
   * (workspace-network-recovery task 5.2): the per-record reason the dismissed
   * count summary never erases. Sanitized core text, never a secret.
   */
  startupFailures: Record<string, string>;
}

export type ConnectionsQueryFn = (q: Query) => Promise<QueryResult>;
export type ConnectionsDispatchFn = (
  command: Command,
) => Promise<QueryResult | null>;

export interface ConnectionsController {
  snapshot: () => ConnectionsSnapshot;
  /**
   * Observe state changes (used by the overlay to re-render a controller it
   * did not dispatch through). Returns the unsubscribe function.
   */
  subscribe: (listener: () => void) => () => void;
  setOpen: (open: boolean) => void;
  setForm: (partial: Partial<ConnectionFormState>) => void;
  /** Load the detail for a stable record id (dirty edit prompts first). */
  selectConnection: (id: string) => Promise<void>;
  /** Start a create detail, discarding nothing — callers confirm dirty first. */
  newConnection: () => void;
  /** Cancel: revert the detail form to the stored record. */
  cancelEdit: () => void;
  /** Save changes — `connections.update` by id, or `connections.create`. */
  save: () => Promise<void>;
  /** Rename the addressed record's label only (id and endpoint survive). */
  renameRecord: (id: string, name: string) => Promise<void>;
  /** Ask for Forget confirmation for the stable id. */
  requestForget: (id: string) => void;
  cancelForget: () => void;
  /** Confirmed Forget — `connections.forget { id }`; files/mounts/creds stay. */
  confirmForget: () => Promise<void>;
  /** Resolve an open dirty-edit prompt by discarding the edit. */
  confirmDiscard: () => Promise<boolean>;
  /** Resolve an open dirty-edit prompt by keeping the edit. */
  continueEditing: () => void;
  /**
   * Ask to leave the manager. Returns true when nothing was dirty (the caller
   * may close); false opens the discard/continue-editing confirmation instead.
   */
  requestClose: () => boolean;
  /** True while the detail form differs from its stored record. */
  hasUnsavedChanges: () => boolean;
  clearForm: () => void;
  /**
   * Optional OpenSSH known_hosts path for connect/TOFU (autorun / tests).
   * Omitted → core default (`~/.ssh/known_hosts`).
   */
  setKnownHostsPath: (path: string | null) => void;
  refresh: () => Promise<void>;
  connect: (nickname: string) => Promise<void>;
  connectEndpoint: (endpoint: ConnectionFormState, pane?: "left" | "right") => Promise<void>;
  submitPassword: (password: string, storePassword?: boolean) => Promise<void>;
  /**
   * Retry only the keychain half of the failed write the last connect reported.
   * It carries explicit consent and never repeats the connect.
   */
  retryCredentialStorage: () => Promise<void>;
  abortPassword: () => void;
  acceptHostKey: () => Promise<void>;
  abortHostKey: () => void;
  disconnect: (nickname: string) => Promise<void>;
  /** Dismiss a refused-Disconnect surface without touching the mount. */
  dismissDisconnectRefusal: () => void;
}

export function defaultConnectionForm(): ConnectionFormState {
  return {
    nickname: "",
    host: "",
    port: 22,
    username: "",
    remote_root: "/",
    auto_reconnect: false,
    kind: "sftp",
  };
}

export function formFromConnection(c: ConnectionInfo): ConnectionFormState {
  return {
    nickname: c.nickname,
    host: c.host,
    port: c.port,
    username: c.username,
    remote_root: c.remote_root ?? "/",
    auto_reconnect: c.auto_reconnect,
    kind: c.kind === "smb" ? "sftp" : c.kind,
    ...sftpAuthArgs(c),
  };
}

/**
 * Does the detail form still describe this stored record exactly? Dirty is a
 * comparison against the wire record — not a write latch — so a field edited
 * and then restored reads clean again.
 */
export function formMatchesConnection(
  form: ConnectionFormState,
  c: ConnectionInfo,
): boolean {
  return formStatesEqual(form, formFromConnection(c));
}

function formStatesEqual(
  a: ConnectionFormState,
  b: ConnectionFormState,
): boolean {
  return (
    a.nickname === b.nickname &&
    a.host === b.host &&
    a.port === b.port &&
    a.username === b.username &&
    a.remote_root === b.remote_root &&
    a.auto_reconnect === b.auto_reconnect &&
    a.kind === b.kind
  );
}

/** Mirror of `quickthorn_core::sftp_location_id` for disconnect args. */
export function sftpLocationId(
  username: string,
  host: string,
  port: number,
  remoteRoot: string,
): string {
  const root = normalizeRemoteRoot(remoteRoot);
  return `loc:sftp:${username}@${host}:${port}${root}`;
}

function normalizeRemoteRoot(root: string): string {
  if (root === "" || root === "/") return "/";
  const trimmed = root.startsWith("/") ? root : `/${root}`;
  return trimmed.length > 1 && trimmed.endsWith("/")
    ? trimmed.slice(0, -1)
    : trimmed;
}

/** Kind-specific list subtitle: SFTP endpoint vs SMB host + share. */
export function connectionRowSubtitle(c: ConnectionInfo): string {
  if (c.kind === "smb") {
    const share = c.share?.trim();
    return share
      ? `${c.kind} · ${c.host} · ${share}`
      : `${c.kind} · ${c.host}`;
  }
  const extra = c.remote_root ? ` · ${c.remote_root}` : "";
  return `${c.kind} · ${c.username}@${c.host}:${c.port}${extra}`;
}

/** Quickthorn keychain badge is SFTP-only; SMB never shows one. */
export function showsCredentialBadge(c: ConnectionInfo): boolean {
  return c.kind !== "smb" && c.credential_present;
}

/**
 * Startup auto-reconnect failures as a nickname → reason map. The report is
 * a startup fact: entries stay after a later successful connect, so a row
 * presentation filters by the record's CURRENT connected state rather than
 * rewriting the report here.
 */
export function startupFailureMap(
  result: RestoreSnapshotResult | null,
): Record<string, string> {
  if (result == null) return {};
  const map: Record<string, string> = {};
  for (const failure of result.reconnect_failures) {
    map[failure.nickname] = failure.reason;
  }
  return map;
}

/**
 * The row's connect action label. A record whose startup reconnect failed
 * names the next step honestly: Sign in when no credential is stored (the
 * connect flow prompts for the password — an invitation, not an error),
 * Retry for any other failure. No startup failure keeps the plain Connect.
 */
export function startupConnectLabel(
  entry: ConnectionInfo,
  failureReason: string | null,
): "Connect" | "Retry" | "Sign in" {
  if (failureReason == null) return "Connect";
  if (entry.kind !== "smb" && !entry.credential_present) return "Sign in";
  return "Retry";
}

/** First-time SFTP needs a password prompt; SMB Open does not. */
export function connectNeedsPassword(c: ConnectionInfo): boolean {
  // Only a password is asked for up front. A key asks for its passphrase only
  // when core reports one is needed; the agent never asks.
  return (
    c.kind !== "smb" &&
    (c.auth ?? "password") === "password" &&
    !c.credential_present
  );
}

function kindObject(kind: ApiErrorKind): Record<string, unknown> | null {
  if (kind == null || typeof kind !== "object") return null;
  return kind as Record<string, unknown>;
}

/**
 * Read the presented-key evidence off a typed host-key payload. Only values the
 * wire actually sent are used: a missing field stays empty rather than being
 * filled with a plausible-looking guess.
 */
function hostKeyEvidence(body: unknown): HostKeyEvidence | null {
  if (body == null || typeof body !== "object") return null;
  const record = body as Record<string, unknown>;
  if (typeof record.host !== "string") return null;
  // A prompt asks a person to compare real key evidence. An absent or blank
  // algorithm/fingerprint is not evidence, so it refuses the step rather than
  // rendering a blank fingerprint beside an enabled accept action (RI-4).
  const algorithm =
    typeof record.algorithm === "string" ? record.algorithm.trim() : "";
  const fingerprint =
    typeof record.fingerprint === "string" ? record.fingerprint.trim() : "";
  if (algorithm === "" || fingerprint === "") return null;
  return {
    host: record.host,
    port: typeof record.port === "number" ? record.port : 0,
    algorithm,
    fingerprint,
  };
}

export function isHostKeyUntrusted(err: unknown): HostKeyEvidence | null {
  if (!(err instanceof CoreError)) return null;
  const obj = kindObject(err.api.kind);
  if (obj == null || !("HostKeyUntrusted" in obj)) return null;
  return hostKeyEvidence(obj.HostKeyUntrusted);
}

export function isHostKeyMismatch(err: unknown): HostKeyEvidence | null {
  if (!(err instanceof CoreError)) return null;
  const obj = kindObject(err.api.kind);
  if (obj == null || !("HostKeyMismatch" in obj)) return null;
  return hostKeyEvidence(obj.HostKeyMismatch);
}

export function hostKeyPromptFromError(err: unknown): HostKeyPrompt | null {
  const untrusted = isHostKeyUntrusted(err);
  if (untrusted) {
    return { kind: "untrusted", ...untrusted };
  }
  const mismatch = isHostKeyMismatch(err);
  if (mismatch) {
    return { kind: "mismatch", ...mismatch };
  }
  return null;
}

/** Mismatch must never offer accept; untrusted may. */
export function canAcceptHostKey(prompt: HostKeyPrompt): boolean {
  return prompt.kind === "untrusted";
}

function errorMessage(err: unknown): string {
  if (err instanceof Error) return err.message;
  return String(err);
}

/**
 * A submitted password core refused. A non-empty password can only be refused
 * by the provider itself, the operation engine, or the argument checker — a
 * trust question, a missing credential, a busy endpoint or an unknown record
 * all own a different answer and are never sign-in refusals.
 */
export function isCredentialRejection(err: unknown): boolean {
  if (!(err instanceof CoreError)) return false;
  const kind = err.api.kind;
  // A typed host-key or mount-choice payload keeps its own step or surface;
  // only the provider/engine/argument refusals are the sign-in being refused.
  return kind === "Vfs" || kind === "Ops" || kind === "InvalidArguments";
}

/**
 * The keychain half of the newest settled attempt for one endpoint: the only
 * place a "connection works, credential was not written" state is reported.
 * A declined store is answered locally — nothing was ever asked of the
 * keychain, so there is no write to inspect.
 */
export function credentialStorageFromAttempts(
  result: ConnectionAttemptsResult,
  endpoint: { host: string; port: number; username: string },
): CredentialStorage | null {
  if (result.status !== "window") return null;
  for (const attempt of [...result.terminal].reverse()) {
    const terminal = attempt.terminal;
    if (terminal == null || terminal.connection.outcome !== "connected")
      continue;
    if (!attemptsEndpoint(attempt, endpoint)) continue;
    const keychain = terminal.keychain;
    if (keychain == null) return null;
    return keychain.outcome === "stored"
      ? { stored: true }
      : { stored: false, reason: keychain.reason, attempt: attempt.attempt };
  }
  return null;
}

/** Match on non-secret endpoint identity only; a port-less SMB attempt never matches SFTP. */
function attemptsEndpoint(
  attempt: ConnectionAttemptSnapshot,
  endpoint: { host: string; port: number; username: string },
): boolean {
  return (
    attempt.endpoint.host === endpoint.host &&
    attempt.endpoint.port === endpoint.port &&
    attempt.endpoint.username === endpoint.username
  );
}

function emptySnapshot(): ConnectionsSnapshot {
  return {
    connectSucceeded: false,
    connections: [],
    form: defaultConnectionForm(),
    selectedId: null,
    editingId: null,
    editingNickname: null,
    dirty: false,
    discard: null,
    pendingForgetId: null,
    focusId: null,
    focusIntent: false,
    loading: false,
    error: null,
    open: false,
    passwordPrompt: null,
    hostKeyPrompt: null,
    deleteConfirmNickname: null,
    credential: null,
    credentialRejected: false,
    disconnectRefusal: null,
    startupFailures: {},
  };
}

type PendingConnect =
  | { mode: "keychain"; nickname: string }
  | {
      mode: "password";
      nickname: string;
      host: string;
      port: number;
      username: string;
      remote_root: string;
      password: string;
      /** Key sign-in: `password` is this key file's passphrase. */
      key_file?: string;
      direct?: boolean;
      pane?: "left" | "right";
      storePassword?: boolean;
    };

/**
 * Stateful connection-manager machine over injected query/dispatch.
 */
export function createConnectionsController(deps: {
  query: ConnectionsQueryFn;
  dispatch: ConnectionsDispatchFn;
}): ConnectionsController {
  let state = emptySnapshot();
  const listeners = new Set<() => void>();
  let fetchGeneration = 0;
  let pendingConnect: PendingConnect | null = null;
  let endpointContext: { pane?: "left" | "right" } | null = null;
  let knownHostsPath: string | null = null;
  /** Endpoint the last keychain read belonged to, for its own Retry. */
  let credentialEndpoint: { host: string; port: number; username: string } | null =
    null;

  /** The single state write: every mutation reaches subscribers through here. */
  function set(next: ConnectionsSnapshot): void {
    state = next;
    for (const listener of listeners) listener();
  }

  /**
   * Read this endpoint's keychain half off the attempt registry. It never
   * carries the secret, so a failed write is reported separately from the
   * connect it followed instead of being mixed into one message.
   */
  async function refreshCredentialStorage(endpoint: {
    host: string;
    port: number;
    username: string;
  }): Promise<void> {
    let credential: CredentialStorage | null = null;
    try {
      // The retained terminal vector is oldest-first and bounded by
      // `CONNECTION_ATTEMPT_MAX_WINDOW`, so an offset-less read can only ever
      // see the oldest attempts once more than a window has settled. Ask for
      // the counts, then page the **newest** window (RI-1) — otherwise a
      // just-failed write is invisible or, worse, an older matching attempt's
      // `stored` outcome is reported for it.
      const counts = await deps.query({
        ConnectionAttempts: { query: { len: 0 } },
      });
      const total =
        "ConnectionAttempts" in counts &&
        counts.ConnectionAttempts.status === "window"
          ? counts.ConnectionAttempts.terminal_total
          : 0;
      const offset = Math.max(0, total - CREDENTIAL_ATTEMPT_WINDOW);
      const result = await deps.query({
        ConnectionAttempts: {
          query: { len: CREDENTIAL_ATTEMPT_WINDOW, offset },
        },
      });
      if (!("ConnectionAttempts" in result)) return;
      credential = credentialStorageFromAttempts(result.ConnectionAttempts, endpoint);
      credentialEndpoint = endpoint;
    } catch {
      // A registry read must never turn a usable connection into a failure.
      credential = null;
    }
    set({ ...state, credential });
  }

  /**
   * Retry only the keychain half of a failed write (`connection-attempts`:
   * "Retry keychain does not reconnect"). The attempt id and the consent ride
   * the command; a declined consent has no attempt and nothing to retry.
   */
  async function retryCredentialStorage(): Promise<void> {
    const credential = state.credential;
    if (credential == null || credential.stored || credential.attempt == null) {
      return;
    }
    await deps.dispatch({
      Execute: {
        id: "connections.attempt.retry_keychain",
        args: { attempt: credential.attempt, store_secret: true },
      },
    });
    if (credentialEndpoint != null) {
      await refreshCredentialStorage(credentialEndpoint);
    }
  }

  function hostKeyArgs(acceptNew: boolean): Record<string, unknown> {
    const args: Record<string, unknown> = {
      accept_new_host_key: acceptNew,
    };
    if (knownHostsPath != null) {
      args.known_hosts_path = knownHostsPath;
    }
    return args;
  }

  function findById(id: string): ConnectionInfo | undefined {
    return state.connections.find((entry) => entry.id === id);
  }

  function findEntry(nickname: string): ConnectionInfo | undefined {
    return state.connections.find((e) => e.nickname === nickname);
  }

  function nicknameIn(list: ConnectionInfo[], id: string | null): string | null {
    if (id == null) return null;
    return list.find((entry) => entry.id === id)?.nickname ?? null;
  }

  /**
   * Dirty is always a comparison against a baseline, never a write latch: the
   * stored record for an edit detail, the create defaults for a new one.
   */
  function dirtyFor(
    form: ConnectionFormState,
    editingId: string | null,
    list: ConnectionInfo[] = state.connections,
  ): boolean {
    const record =
      editingId != null ? list.find((entry) => entry.id === editingId) : undefined;
    return record != null
      ? !formMatchesConnection(form, record)
      : !formStatesEqual(form, defaultConnectionForm());
  }

  /** Reshape the current list against the fetched one: selection, dirty and focus. */
  function withConnections(fetched: ConnectionInfo[]): ConnectionsSnapshot {
    const selectedId =
      state.selectedId != null && fetched.some((e) => e.id === state.selectedId)
        ? state.selectedId
        : null;
    const editingId =
      state.editingId != null && fetched.some((e) => e.id === state.editingId)
        ? state.editingId
        : null;
    const pendingForgetId =
      state.pendingForgetId != null &&
      fetched.some((e) => e.id === state.pendingForgetId)
        ? state.pendingForgetId
        : null;
    const focusId = resolveFocusId(fetched);
    return {
      ...state,
      connections: fetched,
      selectedId,
      editingId,
      editingNickname: nicknameIn(fetched, editingId),
      dirty: dirtyFor(state.form, editingId, fetched),
      pendingForgetId,
      focusId,
      focusIntent: state.focusIntent && focusId != null,
      deleteConfirmNickname:
        pendingForgetId != null
          ? nicknameIn(fetched, pendingForgetId)
          : state.deleteConfirmNickname,
    };
  }

  /**
   * Keep DOM focus on the stable record id. A record that is still listed keeps
   * the focus it had even when rows moved around it; only a vanished record
   * (forgotten) hands focus to its nearest surviving neighbour, so focus never
   * lands on a different record than the one the keyboard was on.
   */
  function resolveFocusId(fetched: ConnectionInfo[]): string | null {
    const current = state.focusId;
    if (current != null && fetched.some((entry) => entry.id === current)) {
      return current;
    }
    if (fetched.length === 0) return null;
    if (current == null) return fetched[0]!.id;
    const previous = state.connections;
    const oldIndex = previous.findIndex((entry) => entry.id === current);
    if (oldIndex < 0) return fetched[0]!.id;
    for (let i = oldIndex - 1; i >= 0; i -= 1) {
      const candidate = previous[i]!;
      if (fetched.some((entry) => entry.id === candidate.id)) return candidate.id;
    }
    return fetched[0]!.id;
  }

  /**
   * Load a stored record into the detail. Unsaved edits prompt first instead of
   * being thrown away silently; both the prompt and this load are no-ops when
   * the target is already the record the editor owns.
   */
  async function selectRecord(id: string): Promise<void> {
    if (state.dirty && state.editingId != null && state.editingId !== id) {
      set({ ...state, discard: { kind: "select", id } });
      return;
    }
    const entry = findById(id);
    if (entry == null) return;
    set({
      ...state,
      selectedId: id,
      editingId: id,
      editingNickname: entry.nickname,
      focusId: id,
      focusIntent: true,
      form: formFromConnection(entry),
      dirty: false,
      discard: null,
    });
  }

  async function fetchList(opts: { loading: boolean }): Promise<void> {
    const gen = ++fetchGeneration;
    if (opts.loading) {
      set({ ...state, loading: true, error: null });
    }
    try {
      const result = await deps.query("Connections");
      if (gen !== fetchGeneration) return;
      if (!("Connections" in result)) {
        throw new Error(
          `expected a Connections result, got ${Object.keys(result)[0]}`,
        );
      }
      set({ ...withConnections([...result.Connections]), loading: false, error: null });
      if (state.editingId == null && state.editingNickname != null) {
        // The record this edit detail came from is gone: fall back to a fresh
        // create form instead of a half-stale detail.
        set({
          ...state,
          form: defaultConnectionForm(),
          editingNickname: null,
          dirty: false,
        });
      }
    } catch (err) {
      if (gen !== fetchGeneration) return;
      set({ ...state, loading: false, error: errorMessage(err) });
    }
  }

  async function refresh(): Promise<void> {
    set({ ...state, open: true, disconnectRefusal: null });
    await fetchList({ loading: true });
    await fetchStartupFailures();
  }

  /**
   * The per-record startup reasons (task 5.2). Read alongside the list, but
   * never allowed to break it — a failed restore read leaves the rows fully
   * usable, just without their startup reason lines.
   */
  async function fetchStartupFailures(): Promise<void> {
    try {
      const result = await deps.query("RestoreSnapshot");
      if (!("RestoreSnapshot" in result)) return;
      set({ ...state, startupFailures: startupFailureMap(result.RestoreSnapshot) });
    } catch {
      // See the doc comment: the manager's own list is the primary surface.
    }
  }

  /** Add — a fresh create detail; nothing to discard. */
  function newConnection(): void {
    set({
      ...state,
      selectedId: null,
      editingId: null,
      editingNickname: null,
      form: defaultConnectionForm(),
      dirty: false,
      discard: null,
    });
  }

  /** Cancel — revert the detail to the record it came from. */
  function cancelEdit(): void {
    const id = state.editingId;
    const entry = id != null ? findById(id) : undefined;
    if (entry == null) {
      newConnection();
      return;
    }
    set({
      ...state,
      selectedId: id,
      editingNickname: entry.nickname,
      form: formFromConnection(entry),
      dirty: false,
      discard: null,
      error: null,
    });
  }

  /** Save changes — update by stable id, or create when the detail is new. */
  async function save(): Promise<void> {
    const form = state.form;
    const editingId = state.editingId;
    // The ids already on screen, so a create is identified by the record that
    // appeared, not by the nickname it claimed: a store that normalizes or
    // aliases the answer still hands back an id the detail can follow.
    const knownIds = new Set(state.connections.map((entry) => entry.id));
    const existing = editingId ? findById(editingId) : undefined;
    const command: Command =
      editingId != null
        ? {
            Execute: {
              id: "connections.update",
              args: {
                id: editingId,
                nickname: form.nickname,
                host: form.host,
                auto_reconnect: form.auto_reconnect,
                ...(existing?.kind === "smb"
                  ? { kind: "smb", share: existing.share }
                  : {
                      ...(existing?.kind && existing.kind !== "sftp" ? { kind: existing.kind } : {}),
                      port: form.port,
                      username: form.username,
                      remote_root: form.remote_root,
                      ...sftpAuthArgs(form),
                    }),
              },
            },
          }
        : {
            Execute: {
              id: "connections.create",
              args: {
                nickname: form.nickname,
                host: form.host,
                port: form.port,
                username: form.username,
                remote_root: form.remote_root,
                auto_reconnect: form.auto_reconnect,
                kind: form.kind,
                ...sftpAuthArgs(form),
              },
            },
          };
    set({ ...state, loading: true, error: null });
    try {
      await deps.dispatch(command);
      await fetchList({ loading: false });
      if (editingId == null) {
        // A create has no id before the answer: the record the refreshed list
        // did not carry before is the one this create minted.
        const created = state.connections.find((entry) => !knownIds.has(entry.id));
        if (created != null) {
          set({
            ...state,
            selectedId: created.id,
            editingId: created.id,
            editingNickname: created.nickname,
            focusId: created.id,
            focusIntent: true,
          });
        }
      } else {
        set({ ...state, selectedId: editingId, editingId });
      }
      set({ ...state, dirty: false });
    } catch (err) {
      set({ ...state, loading: false, error: errorMessage(err) });
      throw err;
    }
  }

  /** Rename addresses the id and changes the label only. */
  async function renameRecord(id: string, name: string): Promise<void> {
    set({ ...state, loading: true, error: null });
    try {
      await deps.dispatch({
        Execute: { id: "connections.rename", args: { id, name } },
      });
      await fetchList({ loading: false });
      if (state.editingId === id) {
        set({ ...state, form: { ...state.form, nickname: name }, dirty: false });
      }
    } catch (err) {
      // A nickname owned by another record is a typed collision: the error
      // surfaces as-is and nothing is overwritten.
      set({ ...state, loading: false, error: errorMessage(err) });
      throw err;
    }
  }

  function requestForget(id: string): void {
    set({
      ...state,
      pendingForgetId: id,
      deleteConfirmNickname:
        nicknameIn(state.connections, id) ?? state.deleteConfirmNickname,
    });
  }

  function cancelForget(): void {
    set({ ...state, pendingForgetId: null, deleteConfirmNickname: null });
  }

  async function confirmForget(): Promise<void> {
    const id = state.pendingForgetId;
    if (id == null) {
      throw new Error("no Forget confirmation open");
    }
    set({ ...state, loading: true, error: null });
    try {
      await deps.dispatch({
        Execute: { id: "connections.forget", args: { id } },
      });
      // Only the record went; the store's files, mounts and keychain entries
      // are not this command's to touch. Re-read the list from the wire.
      set({ ...state, pendingForgetId: null, deleteConfirmNickname: null });
      await fetchList({ loading: false });
    } catch (err) {
      set({ ...state, loading: false, error: errorMessage(err) });
      throw err;
    }
  }

  /** Resolve a pending switch: true when the caller should also close. */
  async function resolveDiscard(): Promise<boolean> {
    const prompt = state.discard;
    if (prompt == null) return false;
    // The edit is discarded on purpose, so the pending action runs against a
    // reverted detail; the prompt cannot re-open from a stale dirty flag.
    set({ ...state, discard: null, dirty: false });
    if (prompt.kind === "close") {
      set({
        ...state,
        open: false,
        selectedId: null,
        editingId: null,
        editingNickname: null,
        form: defaultConnectionForm(),
        dirty: false,
      });
      return true;
    }
    const current = state.editingId != null ? findById(state.editingId) : undefined;
    if (current != null && current.id !== prompt.id) {
      // Revert the discarded record before loading the requested one.
      set({ ...state, form: formFromConnection(current), dirty: false });
    }
    await selectRecord(prompt.id);
    return false;
  }

  /** Close with unsaved edits asks first; only a clean detail returns true. */
  function requestClose(): boolean {
    if (state.dirty) {
      set({ ...state, discard: { kind: "close" } });
      return false;
    }
    return true;
  }

  async function dispatchKeychainConnect(
    nickname: string,
    acceptNew: boolean,
  ): Promise<void> {
    pendingConnect = { mode: "keychain", nickname };
    try {
      await deps.dispatch({
        Execute: {
          id: "connections.connect",
          args: {
            nickname,
            ...hostKeyArgs(acceptNew),
          },
        },
      });
      pendingConnect = null;
      set({ ...state, connectSucceeded: true, hostKeyPrompt: null, passwordPrompt: null });
      await fetchList({ loading: false });
    } catch (err) {
      const prompt = hostKeyPromptFromError(err);
      if (prompt) {
        set({ ...state, loading: false, hostKeyPrompt: prompt, passwordPrompt: null, error: null });
        return;
      }
      pendingConnect = null;
      set({ ...state, loading: false, error: errorMessage(err) });
      throw err;
    }
  }

  async function dispatchPasswordConnect(
    pending: Extract<PendingConnect, { mode: "password" }>,
    acceptNew: boolean,
  ): Promise<void> {
    pendingConnect = pending;
    try {
      await deps.dispatch({
        Execute: {
          id: "locations.connect",
          args: {
            host: pending.host,
            port: pending.port,
            username: pending.username,
            password: pending.password,
            ...(pending.key_file
              ? { auth: "key", key_file: pending.key_file }
              : {}),
            remote_root: pending.remote_root,
            store_password: pending.storePassword ?? false,
            ...(pending.pane ? { pane: pending.pane } : {}),
            ...hostKeyArgs(acceptNew),
          },
        },
      });
      // The direct command is the one route allowed to carry the one-shot
      // password and store it. Re-enter through the saved command once that
      // succeeds so core replaces the deterministic mount with the saved
      // nickname as its Location label; otherwise PaneChrome falls back to
      // `user@host` for every first-time saved connection.
      //
      // Declining storage performs **one** connect: nothing was written, so a
      // follow-up saved-connect could only fail `CredentialMissing` for a mount
      // that is already live and turn success into a reported failure (RI-2).
      if (!pending.direct && pending.storePassword === true) {
        try {
          await deps.dispatch({
            Execute: {
              id: "connections.connect",
              args: {
                nickname: pending.nickname,
                ...hostKeyArgs(acceptNew),
              },
            },
          });
        } catch (err) {
          // The re-label dispatch is cosmetic: the mount connected through
          // `locations.connect`. A missing stored credential (a declined or
          // failed keychain write) must never reclassify that live mount as a
          // failure.
          if (!(err instanceof CoreError && err.api.kind === "CredentialMissing")) {
            throw err;
          }
        }
      }
      pendingConnect = null;
      set({ ...state, connectSucceeded: true, hostKeyPrompt: null, passwordPrompt: null, credentialRejected: false });
      await fetchList({ loading: false });
      // Consent asks the keychain for a write; the connection half cannot say
      // whether it landed, so the attempt's terminal record is read instead.
      if (pending.storePassword === true) {
        await refreshCredentialStorage(pending);
      } else {
        set({
          ...state,
          credential: {
            stored: false,
            reason: "Quickthorn was not asked to save this password.",
            attempt: null,
          },
        });
      }
    } catch (err) {
      if (pending.direct && pending.password === "" && err instanceof CoreError && err.api.kind === "CredentialMissing") {
        pendingConnect = null;
        // Verification is behind us: only the sign-in step may remain active.
        set({ ...state, loading: false, error: null, hostKeyPrompt: null, credentialRejected: false, passwordPrompt: {
          nickname: pending.nickname, host: pending.host, port: pending.port,
          username: pending.username, remote_root: pending.remote_root,
          ...(pending.key_file ? { key_file: pending.key_file } : {}),
        } });
        return;
      }
      const prompt = hostKeyPromptFromError(err);
      if (prompt) {
        set({ ...state, loading: false, hostKeyPrompt: prompt, passwordPrompt: null, error: null });
        return;
      }
      // Any other refusal of a non-empty password names the sign-in as
      // rejected. The prompt stays open with its non-secret setup, the refusal
      // is a separate state, and nothing reached the keychain.
      if (pending.password !== "" && isCredentialRejection(err)) {
        set({
          ...state,
          loading: false,
          connectSucceeded: false,
          credential: null,
          credentialRejected: true,
          error: null,
          hostKeyPrompt: null,
          passwordPrompt: {
            nickname: pending.nickname,
            host: pending.host,
            port: pending.port,
            username: pending.username,
            remote_root: pending.remote_root,
            ...(pending.key_file ? { key_file: pending.key_file } : {}),
          },
        });
        throw err;
      }
      pendingConnect = null;
      set({ ...state, loading: false, error: errorMessage(err) });
      throw err;
    }
  }

  async function connectEndpoint(endpoint: ConnectionFormState, pane?: "left" | "right"): Promise<void> {
    endpointContext = { pane };
    set({
      ...state,
      connectSucceeded: false,
      loading: true,
      error: null,
      hostKeyPrompt: null,
      passwordPrompt: null,
      credential: null,
      credentialRejected: false,
    });
    await dispatchPasswordConnect({ ...endpoint, mode: "password", password: "", direct: true, pane, storePassword: false }, false);
  }

  async function connect(nickname: string): Promise<void> {
    endpointContext = null;
    const entry = findEntry(nickname);
    if (entry == null) {
      throw new Error(`unknown connection: ${nickname}`);
    }
    set({
      ...state,
      loading: true,
      error: null,
      hostKeyPrompt: null,
      passwordPrompt: null,
      credential: null,
      credentialRejected: false,
    });
    if (connectNeedsPassword(entry)) {
      set({
        ...state,
        loading: false,
        passwordPrompt: {
          nickname: entry.nickname,
          host: entry.host,
          port: entry.port,
          username: entry.username,
          remote_root: entry.remote_root ?? "/",
        },
      });
      return;
    }
    try {
      await dispatchKeychainConnect(nickname, false);
    } catch (err) {
      // An encrypted key with no stored passphrase: the host was checked, so
      // ask for the passphrase now instead of reporting a missing credential.
      if (
        entry.auth === "key" &&
        entry.key_file &&
        err instanceof CoreError &&
        err.api.kind === "CredentialMissing"
      ) {
        set({
          ...state,
          loading: false,
          error: null,
          passwordPrompt: {
            nickname: entry.nickname,
            host: entry.host,
            port: entry.port,
            username: entry.username,
            remote_root: entry.remote_root ?? "/",
            key_file: entry.key_file,
          },
        });
        return;
      }
      throw err;
    }
  }

  async function submitPassword(password: string, storePassword = false): Promise<void> {
    const prompt = state.passwordPrompt;
    if (prompt == null) {
      throw new Error("no password prompt open");
    }
    set({
      ...state,
      loading: true,
      error: null,
      credential: null,
      credentialRejected: false,
    });
    await dispatchPasswordConnect(
      {
        mode: "password",
        nickname: prompt.nickname,
        host: prompt.host,
        port: prompt.port,
        username: prompt.username,
        remote_root: prompt.remote_root,
        password,
        storePassword,
        ...(prompt.key_file ? { key_file: prompt.key_file } : {}),
        ...(endpointContext ? { direct: true, pane: endpointContext.pane } : {}),
      },
      false,
    );
  }

  async function acceptHostKey(): Promise<void> {
    const prompt = state.hostKeyPrompt;
    if (prompt == null) {
      throw new Error("no host-key prompt open");
    }
    if (!canAcceptHostKey(prompt)) {
      throw new Error(
        "host-key mismatch cannot be accepted — refuse and verify the host",
      );
    }
    const pending = pendingConnect;
    if (pending == null) {
      throw new Error("no pending connect to retry");
    }
    set({ ...state, loading: true, error: null });
    if (pending.mode === "keychain") {
      await dispatchKeychainConnect(pending.nickname, true);
    } else {
      await dispatchPasswordConnect(pending, true);
    }
  }

  async function disconnect(nickname: string): Promise<void> {
    const entry = findEntry(nickname);
    if (entry == null) {
      throw new Error(`unknown connection: ${nickname}`);
    }
    // Identity is the exact location id core reported; a nickname never
    // addresses a mount instance.
    const id = entry.location_id;
    set({ ...state, loading: true, error: null, disconnectRefusal: null });
    try {
      await deps.dispatch({
        Execute: {
          id: "locations.disconnect",
          args: { id },
        },
      });
      await fetchList({ loading: false });
    } catch (err) {
      // The workspace refused — an active job still uses the mount, or the OS
      // owns it. Keep the connection state core last reported (never a false
      // disconnected state) and hand the typed refusal to the surface. Nothing
      // is unmounted or cancelled from here.
      const refusal = mountDisconnectRefusal(err);
      set({
        ...state,
        loading: false,
        disconnectRefusal: refusal,
        // A refusal carries the workspace's own words; only an unclassifiable
        // failure falls back to the generic error line.
        error: refusal == null ? errorMessage(err) : null,
      });
      throw err;
    }
  }

  return {
    snapshot: () => ({
      ...state,
      connections: [...state.connections],
      form: { ...state.form },
      passwordPrompt: state.passwordPrompt
        ? { ...state.passwordPrompt }
        : null,
      hostKeyPrompt: state.hostKeyPrompt ? { ...state.hostKeyPrompt } : null,
    }),
    subscribe: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    setOpen: (open) => {
      set({ ...state, open });
    },
    setForm: (partial) => {
      const form = { ...state.form, ...partial };
      set({
        ...state,
        form,
        // Dirty is recomputed against the stored record (or the create
        // defaults) so a field edited and then restored reads clean again.
        dirty: dirtyFor(form, state.editingId),
      });
    },
    /** Select a record's detail; a dirty edit asks before the record changes. */
    selectConnection: selectRecord,
    newConnection,
    cancelEdit,
    renameRecord,
    requestForget,
    cancelForget,
    confirmForget,
    confirmDiscard: resolveDiscard,
    continueEditing: () => {
      set({ ...state, discard: null });
    },
    requestClose,
    hasUnsavedChanges: () => state.dirty,
    clearForm: newConnection,
    setKnownHostsPath: (path) => {
      knownHostsPath = path;
    },
    refresh,
    save,
    connect,
    connectEndpoint,
    submitPassword,
    retryCredentialStorage,
    abortPassword: () => {
      set({ ...state, passwordPrompt: null });
      pendingConnect = null;
    },
    acceptHostKey,
    abortHostKey: () => {
      set({ ...state, hostKeyPrompt: null });
      pendingConnect = null;
    },
    disconnect,
    dismissDisconnectRefusal: () => {
      if (state.disconnectRefusal == null) return;
      set({ ...state, disconnectRefusal: null });
    },
  };
}

/** Esc / Close — clear the open signal and restore pane focus. */
export async function dismissConnections(deps: {
  clearOpen: () => void;
  focusPane: () => void;
}): Promise<void> {
  deps.clearOpen();
  deps.focusPane();
}

/** A copyable endpoint never includes credentials or loses implicit TLS. */
export function connectionAddress(entry: Pick<ConnectionInfo,
  "kind" | "tls_mode" | "host" | "port" | "username" | "remote_root" | "share" | "unencrypted"
>): string {
  const host = entry.host.includes(":") && !entry.host.startsWith("[") ? `[${entry.host}]` : entry.host;
  if (entry.kind === "smb") return `smb://${host}/${encodeURIComponent(entry.share ?? "")}`;
  const scheme = entry.kind === "webdav" ? (entry.unencrypted ? "http" : "https")
    : entry.kind === "ftps" && entry.tls_mode === "implicit" ? "ftps-implicit" : entry.kind;
  const path = (entry.remote_root ?? "").split("/").map(encodeURIComponent).join("/");
  return `${scheme}://${encodeURIComponent(entry.username)}@${host}:${entry.port}${path}`;
}
