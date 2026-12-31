import { writeClipboardText } from "../clipboard/text";
import type { CatalogueMount, NetworkServer, NetworkShares } from "../generated/api";
import { nextShareBrowseRequestId } from "./networkShares";
import type {
  ConnectionFormState,
  PasswordPrompt,
  HostKeyPrompt,
  ConnectionsController,
} from "./connections";
import { connectionAddress, isCredentialRejection, sftpAuthArgs } from "./connections";
import type { SftpAuthMethod } from "./connections";
import type {
  AttemptBeginRequest,
  ConnectionAttemptController,
  ConnectionAttemptObservation,
} from "./connectionAttempt";
import {
  copySmbMountCommand,
  openSmbMountAssistance,
  type ClipboardWrite,
  type SmbMountAction,
  type SmbMountActionGate,
  type SmbMountAssistanceController,
  type SmbMountAssistanceStatus,
  type SmbMountExecute,
  type SmbOpenOutcomeRead,
} from "./smbMount";

export type NetworkLocationType = "sftp" | "smb" | "ftp" | "ftps" | "webdav";

export function defaultPort(type: NetworkLocationType, plain = false, implicit = false): number {
  if (type === "webdav") return plain ? 80 : 443;
  if (type === "ftps" && implicit) return 990;
  return type === "sftp" ? 22 : 21;
}

export interface SftpNetworkLocationDraft {
  type: Exclude<NetworkLocationType, "smb">;
  unencrypted?: boolean;
  tls_mode?: "explicit" | "implicit";
  bearer?: boolean;
  intent?: "connect" | "save" | "edit";
  /** Stable record id this draft edits; absent for a new record. */
  savedId?: string;
  /** Saved record's label, kept when the address is replaced. */
  savedNickname?: string;
  nickname: string;
  host: string;
  port: number;
  username: string;
  remote_root: string;
  auto_reconnect: boolean;
  /** Sign-in method; absent means password. */
  auth?: SftpAuthMethod;
  /** Private key file path, for `auth: "key"`. */
  key_file?: string;
}

export interface SmbNetworkLocationDraft {
  intent?: "connect" | "save" | "edit";
  /** Stable record id this draft edits; absent for a new record. */
  savedId?: string;
  savedNickname?: string;
  focusField?: "share";
  type: "smb";
  host: string;
  share: string;
  nickname?: string;
  auto_reconnect?: boolean;
}

export type NetworkLocationDraft = (SftpNetworkLocationDraft | SmbNetworkLocationDraft) & {
  /** Text handed over by the picker. Never persisted with the connection. */
  addressInput?: string;
  connectImmediately?: boolean;
};

export function normalizeNetworkAddress(value: string): string {
  const text = value.trim();
  if (text.startsWith("//")) return text.replaceAll("/", "\\");
  if (/^[^/@\\\s]+@[^/@\s]+(?:\/.*)?$/.test(text)) return "sftp://" + text;
  return text;
}

/** Match the address spelling returned by the catalogue, including UNC input. */
export function networkAddressFilter(value: string): string {
  return normalizeNetworkAddress(value).replace(/^\\\\/, "smb://").replaceAll("\\", "/");
}

export function explicitNetworkAddress(value: string): boolean {
  value = normalizeNetworkAddress(value);
  return value.trim().startsWith("\\\\") || /^[a-z][a-z\d+.-]*:\/\//i.test(value.trim());
}

export function addressDraft(value: string): NetworkLocationDraft {
  const text = normalizeNetworkAddress(value);
  if (!text) return defaultSftpNetworkLocationDraft();
  const result = parseNetworkLocationAddress(text);
  if (!result.ok && result.carriesCredential) throw new Error(result.error);
  return { ...(result.ok ? result.draft : defaultSftpNetworkLocationDraft()), addressInput: text };
}

export type NetworkLocationParseResult =
  | { ok: true; draft: NetworkLocationDraft }
  | {
      ok: false;
      error: string;
      /** Field the editor marks; the refusal says where the address went wrong. */
      field: NetworkLocationField;
      /** Set when the rejected text itself carried a credential to drop. */
      carriesCredential?: boolean;
    };

export type NetworkLocationField =
  "nickname" | "host" | "port" | "username" | "share" | "key_file";

/**
 * Which of the one modal's steps owns the interaction right now. Exactly one is
 * ever rendered, so a trust or sign-in step never sits behind the editor and no
 * second dialog exists to steal focus. `connecting` is the observable attempt:
 * its typed stage, its OS wait and its distinct outcome halves.
 */
export type NetworkLocationStep =
  | "editor"
  | "host_key"
  | "password"
  | "connecting"
  | "mount_choice";

export interface NetworkLocationValidationError {
  field: NetworkLocationField;
  message: string;
}

export type SftpSaveController = Pick<
  ConnectionsController,
  "clearForm" | "setForm" | "save"
>;

const INVALID_ENCODING = "The address contains invalid percent encoding.";
const INVALID_PORT = "Enter a port from 1 to 65535";
const MISSING_HOST = "The address must include a host.";
const INVALID_SMB_PATH = "An SMB address must contain exactly one share name.";

export function defaultSftpNetworkLocationDraft(): SftpNetworkLocationDraft {
  return {
    auto_reconnect: false,
    host: "",
    nickname: "",
    port: 22,
    remote_root: "/",
    type: "sftp",
    username: "",
  };
}

export function defaultSmbNetworkLocationDraft(): SmbNetworkLocationDraft {
  return { host: "", share: "", type: "smb" };
}

export function deriveSftpNickname(
  draft: SftpNetworkLocationDraft,
): SftpNetworkLocationDraft {
  if (draft.nickname.trim() !== "" || draft.host === "") return draft;
  return {
    ...draft,
    nickname: draft.username ? `${draft.username}@${draft.host}` : draft.host,
  };
}

/** Non-secret display name: saved record name, explicit name, then a derived one. */
export function networkLocationNickname(
  draft: NetworkLocationDraft,
  savedNickname?: string,
): string {
  if (savedNickname) return savedNickname;
  const explicit = (draft.nickname ?? "").trim();
  if (explicit !== "") return explicit;
  return draft.type === "smb"
    ? `${draft.host}/${draft.share}`
    : draft.username
      ? `${draft.username}@${draft.host}`
      : draft.host;
}

export function switchNetworkLocationType(
  draft: NetworkLocationDraft,
  type: NetworkLocationType,
): NetworkLocationDraft {
  if (draft.type === type) return draft;
  if (type === "smb") return defaultSmbNetworkLocationDraft();
  if (type === "sftp") return defaultSftpNetworkLocationDraft();
  return { ...defaultSftpNetworkLocationDraft(), type, port: defaultPort(type), unencrypted: type === "ftp" };
}

export function validateNetworkLocationDraft(
  draft: NetworkLocationDraft,
): NetworkLocationValidationError | null {
  if (draft.type !== "smb") {
    if (draft.nickname.trim() === "") {
      return { field: "nickname", message: "Enter a nickname." };
    }
    if (draft.host.trim() === "") {
      return { field: "host", message: draft.type === "sftp" ? "Enter an SFTP host." : "Enter a host." };
    }
    if (
      !Number.isInteger(draft.port) ||
      draft.port < 1 ||
      draft.port > 65_535
    ) {
      return { field: "port", message: INVALID_PORT };
    }
    if (draft.username.trim() === "") {
      return { field: "username", message: draft.type === "sftp" ? "Enter an SFTP username." : "Enter a username." };
    }
    if (draft.auth === "key" && (draft.key_file ?? "").trim() === "") {
      return { field: "key_file", message: "Enter the path of the key file." };
    }
    return null;
  }
  if (draft.host.trim() === "") {
    return { field: "host", message: "Enter an SMB host." };
  }
  if (draft.share.trim() === "") {
    return { field: "share", message: "Enter an SMB share." };
  }
  return null;
}

export async function saveSftpNetworkLocation(
  draft: SftpNetworkLocationDraft,
  controller: SftpSaveController,
  onSaved: () => void,
): Promise<void> {
  const invalid = validateNetworkLocationDraft(draft);
  if (invalid != null) throw new Error(invalid.message);

  const form: ConnectionFormState = {
    auto_reconnect: draft.auto_reconnect,
    host: draft.host,
    kind: draft.type,
    nickname: draft.nickname,
    port: draft.port,
    remote_root: draft.remote_root,
    username: draft.username,
    ...sftpAuthArgs(draft),
  };
  controller.clearForm();
  controller.setForm(form);
  await controller.save();
  onSaved();
}

export interface AddNetworkLocationDialogSnapshot {
  address: string;
  addressError: string | null;
  /** Field responsible for an address parse refusal; null once the address parses. */
  addressField: NetworkLocationField | null;
  /** Pre-dispatch validation for the named draft; the editor marks this field. */
  validation: NetworkLocationValidationError | null;
  /** Invoking pane this setup will open into; null when the caller gave none. */
  pane: "left" | "right" | null;
  /** Single active step of the one modal: editor, host-key trust or sign-in. */
  step: NetworkLocationStep;
  announcement: string;
  busyAction: SmbMountAction | null;
  draft: NetworkLocationDraft;
  error: string | null;
  plan: ReturnType<SmbMountAssistanceController["snapshot"]>["plan"];
  saving: boolean;
  saveLocation: boolean;
  server: NetworkServer | null;
  browsing: boolean;
  browseError: string | null;
  browseSupported: boolean;
  sharesTruncated: boolean;
  passwordPrompt: PasswordPrompt | null;
  hostKeyPrompt: HostKeyPrompt | null;
  /**
   * A submitted password was refused. The sign-in step stays open with a
   * retry; nothing was stored.
   */
  credentialRejected: boolean;
  /**
   * The observed connection attempt: typed stage, distinct connection / open /
   * save / keychain halves, retries and Stop waiting. Null before any attempt.
   */
  attempt: ConnectionAttemptObservation | null;
  /** AmbiguousMount candidates for the existing mount-choice overlay. */
  mountChoice: CatalogueMount[] | null;
  smbStatus: SmbMountAssistanceStatus;
}

export interface AddNetworkLocationDialogController {
  snapshot: () => AddNetworkLocationDialogSnapshot;
  setAddress: (address: string) => void;
  fillFields: () => void;
  switchType: (type: NetworkLocationType) => void;
  setSftp: (partial: Partial<Omit<SftpNetworkLocationDraft, "type">>) => void;
  setSmb: (partial: Partial<Omit<SmbNetworkLocationDraft, "type">>) => void;
  setSaveLocation: (save: boolean) => void;
  saveOnly: () => Promise<void>;
  loadSaved: () => Promise<void>;
  refreshShares: () => Promise<void>;
  browseShares: () => Promise<void>;
  connectOpen: () => Promise<void>;
  submitPassword: (password: string, storePassword: boolean) => Promise<void>;
  acceptHostKey: () => Promise<void>;
  /** Copies the complete presented fingerprint from the active trust step. */
  copyHostKeyFingerprint: () => Promise<void>;
  abortAuth: () => void;
  saveSftp: () => Promise<void>;
  previewSmb: () => Promise<void>;
  copySmbCommand: () => Promise<void>;
  openSmb: () => Promise<void>;
  /** Re-read the observed attempt after a `ConnectionAttemptsChanged`. */
  observeAttempt: () => Promise<void>;
  /** Stop waiting: abandon this caller's intent, never claim the OS stopped. */
  stopWaiting: () => Promise<void>;
  /** Retry only the refused shortcut half; the connection is not repeated. */
  retryAttemptSave: () => Promise<void>;
  /** Store the credential of an already-successful sign-in, with consent. */
  retryAttemptKeychain: (storeSecret: boolean) => Promise<void>;
  /** Retry the denied starting folder without reauthenticating. */
  retryAttemptListing: () => Promise<void>;
  /** Explicit Open for a usable connection whose navigation is gone. */
  openAttempt: () => Promise<void>;
  /** Accept the usable connection without its refused shortcut. */
  continueWithoutSaving: () => void;
  /** Accept the usable connection whose keychain write failed. */
  continueWithoutStoring: () => void;
  /** Return to the editor to pick a different starting folder. */
  chooseFolder: () => void;
  dismissMountChoice: () => void;
  dispose: () => void;
}

export interface AddNetworkLocationDialogDependencies {
  connections: SftpSaveController & Partial<ConnectionsController>;
  createSmbController: (host: string) => SmbMountAssistanceController;
  createSmbActionGate: () => SmbMountActionGate;
  writeClipboard?: ClipboardWrite;
  executeCommand: SmbMountExecute;
  onMutation?: (
    commandId: "connections.save" | "connections.create" | "connections.update",
  ) => void;
  onOpened?: () => void;
  onSaved?: (id: string | null) => void;
  /** Connect without changing a pane; the caller retains its folder intent. */
  deferOpen?: boolean;
  readShares?: () => Promise<NetworkShares>;
  /// Reads finished opens so a refused OS mount is still surfaced as an error.
  readOpenOutcomes?: SmbOpenOutcomeRead;
  pane?: "left" | "right";
  /**
   * Observable attempt coordinator. When present, connecting and Save only go
   * through `connections.attempt.begin` so the editor can render the typed
   * stage and the distinct outcome halves; when absent the legacy synchronous
   * route is kept (it is removed once every consumer is on the attempt).
   */
  attempts?: ConnectionAttemptController;
}

export function createAddNetworkLocationDialogController(
  initialDraft: NetworkLocationDraft,
  deps: AddNetworkLocationDialogDependencies,
): AddNetworkLocationDialogController {
  let shares: NetworkShares | null = null;
  let browseHost: string | null = null;
  let browseError: string | null = null;
  let view = 0;
  let shareRead = 0;
  let alive = true;
  let address = initialDraft.intent === "edit" && initialDraft.type !== "smb"
    ? connectionAddress({ ...initialDraft, kind: initialDraft.type })
    : initialDraft.host;
  let draft: NetworkLocationDraft = { ...initialDraft };
  const drafts: Partial<Record<NetworkLocationType, NetworkLocationDraft>> = {};
  const customNames: Partial<Record<NetworkLocationType, boolean>> = {
    [initialDraft.type]: Boolean(initialDraft.nickname?.trim()),
  };
  let saveLocation =
    initialDraft.intent === "save" || initialDraft.intent === "edit";
  let announcement = "";
  let savedNickname =
    initialDraft.intent === "edit" ? initialDraft.savedNickname : undefined;
  /** Saved SFTP record a plain connect draft was opened from, if any. */
  const connectPrefillNickname =
    initialDraft.intent !== "edit" && initialDraft.type !== "smb"
      ? initialDraft.savedNickname
      : undefined;
  /** Stable record id an edit draft addresses; null for a new record. */
  const savedId =
    initialDraft.intent === "edit" ? initialDraft.savedId : undefined;
  let formError: string | null = null;
  let addressError: string | null = null;
  let addressField: NetworkLocationField | null = null;
  let saving = false;
  let smbController = deps.createSmbController(
    draft.type === "smb" ? draft.host : "",
  );
  let smbActionGate = deps.createSmbActionGate();
  const attempts = deps.attempts ?? null;
  /**
   * The editor set the observed attempt's outcome aside (Choose folder, or
   * Continue without saving). The attempt itself is untouched; the next
   * `begin` clears this.
   */
  let attemptDismissed = false;
  /**
   * A password has been submitted through the observed attempt, so a provider
   * refusal now names the sign-in as rejected rather than a stage to retry.
   */
  let attemptPasswordTried = false;
  /** The last SFTP attempt request, so trusting its key can re-begin it. */
  let lastSftpRequest: AttemptBeginRequest | null = deps.deferOpen && draft.type !== "smb"
    ? { kind: draft.type, host: draft.host, port: draft.port, username: draft.username, remote_root: draft.remote_root, ...sftpAuthArgs(draft) }
    : null;
  /**
   * The person dismissed the attempt's own trust/sign-in step (Back or
   * Escape). The terminal record is untouched; a new `begin` clears this.
   */
  let attemptAuthDismissed = false;

  function attemptObservation(): ConnectionAttemptObservation | null {
    return attempts?.snapshot() ?? null;
  }

  /** The trust step the observed attempt asks for, if any (RG-6). */
  function attemptHostKeyPrompt(): HostKeyPrompt | null {
    if (attemptAuthDismissed) return null;
    return attemptObservation()?.surfaces?.hostKeyPrompt ?? null;
  }

  /** The attempt's terminal says a credential must be supplied first. */
  function attemptNeedsPassword(): boolean {
    if (attemptAuthDismissed) return false;
    return (
      attemptObservation()?.surfaces?.connectionFailure?.kind ===
      "credentials_required"
    );
  }

  /** A submitted password was refused by the provider (never a trust refusal). */
  function attemptPasswordRejected(): boolean {
    if (attemptAuthDismissed || !attemptPasswordTried) return false;
    return (
      attemptObservation()?.surfaces?.connectionFailure?.kind === "provider"
    );
  }

  /** The sign-in step's non-secret setup, off the attempt's own endpoint. */
  function attemptPasswordPrompt(): PasswordPrompt | null {
    if (!attemptNeedsPassword() && !attemptPasswordRejected()) return null;
    const endpoint = attemptObservation()?.endpoint;
    const host = endpoint?.host || (draft.type !== "smb" ? draft.host : "");
    const username =
      endpoint?.username || (draft.type !== "smb" ? draft.username : "");
    return {
      host,
      nickname: networkLocationNickname(draft, savedNickname),
      port: endpoint?.port ?? (draft.type !== "smb" ? draft.port : 22),
      remote_root:
        endpoint?.remote_root ??
        (draft.type !== "smb" ? draft.remote_root : "/"),
      username,
      ...(draft.type === "sftp" && draft.auth === "key" && draft.key_file
        ? { key_file: draft.key_file }
        : {}),
    };
  }

  /** Secret-free shortcut the attempt should persist when saving was chosen. */
  function attemptSaveIntent(named: NetworkLocationDraft) {
    return named.type === "smb"
      ? {
          auto_reconnect: named.auto_reconnect ?? false,
          host: named.host,
          kind: "smb" as const,
          nickname: named.nickname ?? "",
          share: named.share,
        }
      : {
          auto_reconnect: named.auto_reconnect,
          host: named.host,
          kind: named.type,
          nickname: named.nickname ?? "",
          port: named.port,
          remote_root: named.remote_root,
          username: named.username,
        };
  }

  /** The attempt wire's non-secret request for this named draft. */
  function attemptRequest(
    named: NetworkLocationDraft,
    options: { pane?: "left" | "right"; save?: boolean } = {},
  ): AttemptBeginRequest {
    const saved = options.save === true ? attemptSaveIntent(named) : null;
    return named.type === "smb"
      ? {
          host: named.host,
          kind: "smb",
          share: named.share,
          ...(saved ? { save: saved } : {}),
          ...(options.pane && !deps.deferOpen ? { pane: options.pane } : {}),
        }
      : {
          host: named.host,
          kind: named.type,
          port: named.port,
          remote_root: named.remote_root,
          username: named.username,
          ...sftpAuthArgs(named),
          ...(saved ? { save: saved } : {}),
          ...(options.pane && !deps.deferOpen ? { pane: options.pane } : {}),
        };
  }

  function seedSmbShare(next: NetworkLocationDraft) {
    if (next.type !== "smb") return;
    smbController.setShare(next.share);
    smbActionGate.setShare(next.share);
  }
  seedSmbShare(draft);

  function maybeAutoQuery() {
    if (draft.type !== "smb") return;
    if (validateNetworkLocationDraft(draft) != null) return;
    void smbController.preview();
  }

  function resetSmbRuntime(next: NetworkLocationDraft) {
    view += 1;
    browseHost = null;
    browseError = null;
    smbController.dispose();
    smbActionGate.dispose();
    smbController = deps.createSmbController(
      next.type === "smb" ? next.host : "",
    );
    smbActionGate = deps.createSmbActionGate();
    seedSmbShare(next);
  }

  function namedDraft(): NetworkLocationDraft {
    return { ...draft, nickname: networkLocationNickname(draft, savedNickname) };
  }

  /** The current draft as the SFTP shape the SFTP attempt needs. */
  function namedSftpDraft(): SftpNetworkLocationDraft {
    const sftp =
      draft.type !== "smb" ? draft : defaultSftpNetworkLocationDraft();
    return deriveSftpNickname(sftp);
  }

  /** Single pre-dispatch validation: address refusal first, then the named draft. */
  function currentValidation(): NetworkLocationValidationError | null {
    if (savedId && !savedNickname?.trim()) return { field: "nickname", message: "Enter a location name." };
    if (addressError != null) {
      return { field: addressField ?? "host", message: addressError };
    }
    return validateNetworkLocationDraft(namedDraft());
  }

  function validationError(): NetworkLocationValidationError | null {
    const invalid = currentValidation();
    formError = invalid?.message ?? null;
    return invalid;
  }

  async function runSmbAction(
    action: SmbMountAction,
    operation: () => Promise<void>,
    success: string,
  ): Promise<void> {
    await smbActionGate.run(action, operation, success);
  }

  function fillFields() {
    const parsed = parseNetworkLocationAddress(address);
    if (!parsed.ok) {
      addressError = parsed.error;
      addressField = parsed.field;
      formError = parsed.error;
      if (parsed.carriesCredential) address = "";
      return;
    }
    addressError = null;
    addressField = null;
    const parsedDraft = parsed.draft;
    const previous =
      draft.type === parsedDraft.type ? draft : drafts[parsedDraft.type];
    const nextDraft: NetworkLocationDraft = {
      ...previous,
      ...parsedDraft,
      ...(previous?.auto_reconnect !== undefined
        ? { auto_reconnect: previous.auto_reconnect }
        : {}),
      ...(customNames[parsedDraft.type] && previous?.nickname
        ? { nickname: previous.nickname }
        : {}),
      ...(savedNickname ? { nickname: savedNickname } : {}),
    };
    drafts[draft.type] = { ...draft };
    draft = nextDraft;
    formError = null;
    resetSmbRuntime(nextDraft);
    maybeAutoQuery();
  }
  async function saveDraft() {
    if (addressError) throw new Error(addressError);
    if (savedId && !savedNickname?.trim()) throw new Error("Enter a location name.");
    formError = null;
    const nickname = networkLocationNickname(draft, savedNickname);
    const named = { ...draft, nickname };
    const invalid = validateNetworkLocationDraft(named);
    if (invalid) throw new Error(invalid.message);
    if (savedId != null) {
      // Editing an existing record addresses its stable id: `connections.update`
      // never forks a second record, and a nickname owned by another record is
      // the store's typed collision rather than a silent overwrite (RG-3).
      await deps.executeCommand("connections.update", {
        id: savedId,
        kind: named.type,
        host: named.host,
        nickname,
        auto_reconnect: named.auto_reconnect ?? false,
        ...(named.type === "smb"
          ? { share: named.share }
          : {
              port: named.port,
              username: named.username,
              remote_root: named.remote_root,
              ...sftpAuthArgs(named),
            }),
      });
      deps.onMutation?.("connections.update");
      return;
    }
    if (named.type !== "smb") {
      await saveSftpNetworkLocation(named, deps.connections, () =>
        deps.onMutation?.("connections.save"),
      );
    } else {
      await deps.executeCommand("connections.save", {
        kind: "smb",
        host: named.host,
        share: named.share,
        nickname,
        auto_reconnect: named.auto_reconnect ?? false,
      });
      deps.onMutation?.("connections.save");
    }
  }

  /**
   * Begin one observed SFTP attempt from the named draft. The initial connect
   * omits the password (core resolves the keychain, or asks for one); a
   * submitted password and its consent ride the same request, and trusting a
   * first-seen key re-begins with accept-new.
   */
  async function beginSftpAttempt(
    named: NetworkLocationDraft,
    options: {
      password?: string;
      storeSecret?: boolean;
      base?: AttemptBeginRequest;
    } = {},
  ): Promise<void> {
    if (attempts == null || named.type === "smb") return;
    attemptDismissed = false;
    attemptAuthDismissed = false;
    attemptPasswordTried =
      options.password !== undefined || options.storeSecret !== undefined;
    // An existing record's save is an id-addressed update dispatched before the
    // connect; only a new record rides the attempt's save intent (RG-3).
    if (saveLocation && savedId != null) await saveDraft();
    const saved = saveLocation && savedId == null ? attemptSaveIntent(named) : null;
    const request: AttemptBeginRequest =
      options.base != null
        ? { ...options.base, ...(saved ? { save: saved } : {}) }
        : {
            host: named.host,
            kind: named.type,
            port: named.port,
            remote_root: named.remote_root,
            username: named.username,
            ...sftpAuthArgs(named),
            ...(options.password !== undefined
              ? { password: options.password }
              : {}),
            ...(options.storeSecret !== undefined
              ? { store_secret: options.storeSecret }
              : {}),
            ...(saved ? { save: saved } : {}),
            ...(deps.pane && !deps.deferOpen ? { pane: deps.pane } : {}),
          };
    lastSftpRequest = request;
    await attempts.begin(request);
    if (!alive) return;
    const observation = attempts.snapshot();
    if (observation.error != null) throw new Error(observation.error);
  }

  async function refreshShares() {
    if (!deps.readShares || !alive) return;
    const currentView = view;
    const read = ++shareRead;
    try {
      const result = await deps.readShares();
      if (alive && view === currentView && read === shareRead) shares = result;
    } catch (reason) {
      if (alive && view === currentView && read === shareRead)
        browseError = String(reason);
    }
  }
  function currentServer() {
    return draft.type === "smb"
      ? (shares?.servers.find((server) => server.host === draft.host) ?? null)
      : null;
  }
  async function authAction(operation: () => Promise<void>) {
    if (saving) return;
    saving = true;
    formError = null;
    announcement = "";
    try {
      await operation();
      if (alive && deps.connections.snapshot?.().connectSucceeded)
        deps.onOpened?.();
    } catch (reason) {
      if (alive) {
        // A refused sign-in owns the sign-in step's own message; the reason
        // text of every other failure stays the generic form error.
        formError = isCredentialRejection(reason)
          ? null
          : reason instanceof Error
            ? reason.message
            : String(reason);
      }
    } finally {
      saving = false;
    }
  }
  /** Trust outranks sign-in; both replace the editor for as long as they are open. */
  function currentStep(): NetworkLocationStep {
    const snapshot = deps.connections.snapshot?.();
    if (attemptHostKeyPrompt() ?? snapshot?.hostKeyPrompt) return "host_key";
    if (
      snapshot?.passwordPrompt ||
      attemptNeedsPassword() ||
      attemptPasswordRejected()
    ) {
      return "password";
    }
    const attempt = attemptObservation();
    // An ambiguous mount is a step of the one editor dialog, never a second
    // dialog stacked behind it (group-5 review RG-5).
    if (!attemptDismissed && attempt?.mountChoice != null) return "mount_choice";
    if (
      !attemptDismissed &&
      attempt != null &&
      attempt.attempt != null &&
      attempt.action === "connect_and_open" &&
      attempt.error == null
    ) {
      return "connecting";
    }
    return "editor";
  }
  const controller: AddNetworkLocationDialogController = {
    snapshot: () => {
      const smb = smbController.snapshot();
      const action = smbActionGate.snapshot();
      return {
        address,
        addressError,
        addressField,
        validation: currentValidation(),
        pane: deps.pane ?? null,
        step: currentStep(),
        announcement: announcement || action.announcement,
        busyAction: action.busyAction,
        draft: { ...draft },
        error: formError ?? action.error ?? smb.error,
        plan: smb.plan,
        saving,
        saveLocation,
        server: currentServer(),
        browsing: browseHost === draft.host,
        browseError:
          browseError ??
          currentServer()?.browse?.error ??
          shares?.browse_reason ??
          null,
        browseSupported: shares?.browse_supported ?? true,
        sharesTruncated: Boolean(
          shares?.truncated ||
          currentServer()?.truncated ||
          currentServer()?.browse?.truncated,
        ),
        passwordPrompt:
          deps.connections.snapshot?.().passwordPrompt ??
          attemptPasswordPrompt(),
        hostKeyPrompt:
          attemptHostKeyPrompt() ??
          deps.connections.snapshot?.().hostKeyPrompt ??
          null,
        credentialRejected:
          (deps.connections.snapshot?.().credentialRejected ?? false) ||
          attemptPasswordRejected(),
        attempt: attemptObservation(),
        mountChoice: attemptObservation()?.mountChoice ?? null,
        smbStatus: smb.status,
      };
    },
    setAddress: (nextAddress) => {
      address = explicitNetworkAddress(nextAddress) ? normalizeNetworkAddress(nextAddress) : nextAddress;
      addressError = null;
      addressField = null;
      formError = null;
      if (
        !/^[a-z][a-z\d+.-]*:\/\//i.test(address) &&
        !address.startsWith("\\\\")
      ) {
        draft = { ...draft, host: address.trim() };
        if (draft.type !== "smb" && !customNames[draft.type])
          draft = deriveSftpNickname({ ...draft, nickname: "" });
        resetSmbRuntime(draft);
        return;
      }
      fillFields();
    },
    fillFields,
    setSaveLocation: (save) => {
      saveLocation = save;
      announcement = "";
      if (!save) draft = { ...draft, auto_reconnect: false };
    },
    loadSaved: async () => {
      // A connect draft opened from a saved SFTP row names the record it came
      // from. Take that record's user, port and folder: the row itself only
      // knows the host, which opened the form on port 22 with no user
      // (review 2026-11-19, NW2). A record that is gone leaves the draft as is.
      if (connectPrefillNickname && deps.connections.refresh) {
        try {
          await deps.connections.refresh();
          const record = deps.connections.snapshot?.()?.connections.find(
            (entry) =>
              entry.kind !== "smb" &&
              entry.nickname === connectPrefillNickname &&
              entry.host === draft.host,
          );
          if (alive && record && draft.type !== "smb" && record.kind === draft.type) {
            draft = {
              ...draft,
              ...(record.kind !== "sftp" ? { unencrypted: !!record.unencrypted, bearer: !!record.bearer,
                ...(record.tls_mode === "implicit" ? {tls_mode: "implicit" as const} : {}) } : {}),
              auth: record.auth ?? "password",
              ...(record.key_file ? { key_file: record.key_file } : {}),
              port: record.port,
              username: record.username,
              remote_root: record.remote_root ?? "/",
            };
          }
        } catch {
          // Prefill is a convenience; the editor still works without it.
        }
        return;
      }
      if ((!savedId && !savedNickname) || !deps.connections.refresh) return;
      saving = true;
      try {
        await deps.connections.refresh();
        if (!alive) return;
        const snapshot = deps.connections.snapshot?.();
        if (snapshot?.error) throw new Error(snapshot.error);
        // Address the saved record by its stable id when the draft has one
        // (both protocols); the nickname fallback keeps legacy prefill working.
        // The lookup must NOT filter by kind: an SFTP edit draft is a real saved
        // record too, and filtering it out produced a false "no longer exists"
        // error on every SFTP Edit.
        const saved = savedId
          ? snapshot?.connections.find((entry) => entry.id === savedId)
          : snapshot?.connections.find(
              (entry) => entry.nickname === savedNickname,
            );
        if (!saved)
          throw new Error(
            "This saved location no longer exists. Close and choose it again.",
          );
        if (draft.type === "smb") {
          draft = {
            ...draft,
            host: saved.host,
            share: saved.share ?? "",
            nickname: savedNickname,
            auto_reconnect: saved.auto_reconnect,
          };
          address = saved.host;
          resetSmbRuntime(draft);
        }
      } catch (reason) {
        if (alive)
          formError = reason instanceof Error ? reason.message : String(reason);
      } finally {
        saving = false;
      }
    },
    refreshShares,
    browseShares: async () => {
      if (addressError) {
        formError = addressError;
        return;
      }
      if (
        draft.type !== "smb" ||
        !draft.host.trim() ||
        browseHost === draft.host
      )
        return;
      const host = draft.host;
      const currentView = view;
      browseHost = host;
      browseError = null;
      const server = currentServer() ?? {
        host,
        address: `smb://${host}`,
        label: host,
        shares: [],
        truncated: false,
      };
      try {
        await deps.executeCommand("locations.browse_shares", {
          host,
          request_id: nextShareBrowseRequestId(server),
          timeout_ms: 5000,
          max_results: 128,
        });
        if (alive && view === currentView) await refreshShares();
      } catch (reason) {
        if (alive && view === currentView)
          browseError =
            reason instanceof Error ? reason.message : String(reason);
      } finally {
        if (alive && view === currentView) browseHost = null;
      }
    },
    connectOpen: async () => {
      if (draft.type === "smb") return controller.openSmb();
      if (validationError() != null) return;
      const named = deriveSftpNickname(draft);
      await authAction(async () => {
        if (attempts != null) {
          // SFTP connects through the same observed attempt as SMB, so typed
          // stages, Stop waiting and the outcome halves apply to both
          // protocols (group-5 review RG-6).
          await beginSftpAttempt(named, {});
          return;
        }
        if (!deps.connections.connectEndpoint)
          throw new Error("SFTP connection is unavailable.");
        if (saveLocation) await saveDraft();
        await deps.connections.connectEndpoint(
          { ...named, kind: named.type },
          deps.pane,
        );
      });
    },
    submitPassword: (password, storePassword) =>
      authAction(async () => {
        if (attempts != null) {
          await beginSftpAttempt(namedSftpDraft(), {
            password,
            storeSecret: storePassword,
          });
          return;
        }
        if (!deps.connections.submitPassword)
          throw new Error("Password entry is unavailable.");
        await deps.connections.submitPassword(password, storePassword);
      }),
    acceptHostKey: () =>
      authAction(async () => {
        const request = lastSftpRequest;
        if (attempts != null && request != null && attemptHostKeyPrompt() != null) {
          // Trusting the key re-dispatches the same attempt with accept-new; a
          // mismatch never reaches this branch (no accept affordance).
          await beginSftpAttempt(namedSftpDraft(), {
            base: { ...request, accept_new_host_key: true },
          });
          return;
        }
        if (!deps.connections.acceptHostKey)
          throw new Error("Host key confirmation is unavailable.");
        await deps.connections.acceptHostKey();
      }),
    copyHostKeyFingerprint: async () => {
      const prompt =
        attemptHostKeyPrompt() ??
        deps.connections.snapshot?.().hostKeyPrompt ??
        null;
      if (prompt == null) return;
      const write = deps.writeClipboard ?? writeClipboardText;
      await write(prompt.fingerprint);
      announcement = "Fingerprint copied.";
    },
    abortAuth: () => {
      // The attempt terminal keeps its outcome; dismissing only closes this
      // step so the poll cannot immediately re-open it.
      attemptAuthDismissed = true;
      attemptPasswordTried = false;
      // A settled attempt has nothing left to show but its failure. Leaving
      // it up put the dialog on a "Connecting · Finished" step with no
      // buttons that Escape could not close (review 2026-11-19, NW1), so the
      // editor comes back; the next connect starts a fresh attempt.
      if (attemptObservation()?.pending !== true) attemptDismissed = true;
      deps.connections.abortHostKey?.();
      deps.connections.abortPassword?.();
      formError = null;
    },
    saveOnly: async () => {
      if (!saveLocation) {
        formError = "Check Save this location first.";
        return;
      }
      saving = true;
      announcement = "";
      formError = null;
      try {
        // An edit addresses its stable id: the update-by-id save path, never
        // the attempt's nickname upsert (RG-3).
        if (savedId != null) {
          await saveDraft();
          announcement = "Saved. Not connected.";
          return;
        }
        if (attempts == null) {
          await saveDraft();
          announcement = "Saved. Not connected.";
          return;
        }
        if (validationError() != null) return;
        const named = {
          ...draft,
          nickname: networkLocationNickname(draft, savedNickname),
        };
        attemptDismissed = false;
        // Save only persists the shortcut and never connects: one `save_only`
        // begin, no pane, no network worker.
        await attempts.saveOnly(attemptRequest(named, { save: true }));
        const observation = attempts.snapshot();
        if (observation.error != null) throw new Error(observation.error);
        if (observation.surfaces?.saveFailure != null) {
          formError = observation.surfaces.saveFailure.reason;
          return;
        }
        deps.onMutation?.("connections.save");
        announcement = "Saved. Not connected.";
        const saved = observation.outcomes?.save;
        if (saved?.outcome === "saved") deps.onSaved?.(saved.id ?? null);
      } catch (reason) {
        formError = reason instanceof Error ? reason.message : String(reason);
      } finally {
        saving = false;
      }
    },
    switchType: (type) => {
      if (draft.type === type) return;
      drafts[draft.type] = { ...draft };
      draft = drafts[type] ?? switchNetworkLocationType(draft, type);
      address = draft.host;
      addressError = null;
      addressField = null;
      formError = null;
      resetSmbRuntime(draft);
    },
    setSftp: (partial) => {
      if (draft.type === "smb") return;
      if (partial.nickname !== undefined) {
        customNames[draft.type] = true;
        if (savedId) savedNickname = partial.nickname;
      }
      draft = { ...draft, ...partial };
      if (!customNames[draft.type])
        draft = deriveSftpNickname({ ...draft, nickname: "" });
      formError = null;
    },
    setSmb: (partial) => {
      if (draft.type !== "smb") return;
      if (partial.nickname !== undefined) {
        customNames.smb = true;
        if (savedId) savedNickname = partial.nickname;
      }
      const previous = draft;
      const next: SmbNetworkLocationDraft = {
        ...previous,
        ...partial,
        ...(savedNickname ? { nickname: savedNickname } : {}),
      };
      draft = next;
      formError = null;
      const endpointChanged =
        next.host !== previous.host || next.share !== previous.share;
      if (next.host !== previous.host) {
        resetSmbRuntime(next);
      } else if (next.share !== previous.share) {
        smbController.setShare(next.share);
        smbActionGate.setShare(next.share);
      }
      if (endpointChanged) maybeAutoQuery();
    },
    saveSftp: async () => {
      if (draft.type === "smb" || validationError() != null) return;
      saving = true;
      try {
        await saveSftpNetworkLocation(draft, deps.connections, () => {
          deps.onMutation?.("connections.save");
        });
      } catch (reason) {
        formError = reason instanceof Error ? reason.message : String(reason);
      } finally {
        saving = false;
      }
    },
    previewSmb: async () => {
      if (draft.type !== "smb" || validationError() != null) return;
      await runSmbAction("preview", () => smbController.preview(), "");
    },
    copySmbCommand: async () => {
      const plan = smbController.snapshot().plan;
      if (draft.type !== "smb" || plan == null) return;
      await runSmbAction(
        "copy",
        () => copySmbMountCommand(plan.command, deps.writeClipboard),
        "Command copied.",
      );
    },
    openSmb: async () => {
      if (draft.type !== "smb" || validationError() != null) return;
      if (attempts != null) {
        await runSmbAction(
          "open",
          async () => {
            if (draft.type !== "smb") return;
            const named = {
              ...draft,
              nickname: networkLocationNickname(draft, savedNickname),
            };
            attemptDismissed = false;
            // An existing record's save is an id-addressed update dispatched
            // before the connect; only a new record rides the attempt's save
            // intent (RG-3).
            if (saveLocation && savedId != null) await saveDraft();
            await attempts.begin(
              attemptRequest(named, {
                pane: deps.pane,
                save: saveLocation && savedId == null,
              }),
            );
            if (!alive) return;
            const observation = attempts.snapshot();
            if (observation.error != null) throw new Error(observation.error);
            // The OS worker is still running, and an ambiguous mount is the
            // existing choice overlay's question: `observeAttempt` closes the
            // editor once a usable connection lands.
          },
          "",
        );
        return;
      }
      await runSmbAction(
        "open",
        async () => {
          if (draft.type !== "smb") return;
          if (saveLocation) await saveDraft();
          await openSmbMountAssistance(
            draft.host,
            draft.share,
            deps.executeCommand,
            deps.pane,
            deps.readOpenOutcomes,
          );
          if (alive) deps.onOpened?.();
        },
        "",
      );
    },
    observeAttempt: async () => {
      if (attempts == null || attemptDismissed) return;
      await attempts.observe();
      if (!alive) return;
      const observation = attempts.snapshot();
      if (observation.error != null) {
        formError = observation.error;
        return;
      }
      const surfaces = observation.surfaces;
      if (surfaces == null) return;
      if (surfaces.connectionFailure != null) {
        const kind = surfaces.connectionFailure.kind;
        // A sign-in request or a host-key decision owns its own step; neither
        // is the generic failure line.
        if (
          kind === "credentials_required" ||
          kind === "host_key_untrusted" ||
          kind === "host_key_mismatch"
        ) {
          return;
        }
        formError = surfaces.connectionFailure.reason;
        return;
      }
      // A refused shortcut, a denied folder or a failed keychain write has its
      // own choice to offer, so the outcome stays on screen instead of closing
      // over it. The mount is already usable in the keychain case.
      if (surfaces.connectedButNotSaved || surfaces.folderDenied != null) return;
      if (surfaces.keychainFailure != null) return;
      if (surfaces.connected || surfaces.savedNotConnected) {
        attemptDismissed = true;
        deps.onOpened?.();
      }
    },
    stopWaiting: async () => {
      if (attempts == null) return;
      await attempts.stopWaiting();
    },
    retryAttemptSave: async () => {
      if (attempts == null) return;
      await attempts.retrySave();
      await controller.observeAttempt();
    },
    retryAttemptKeychain: async (storeSecret) => {
      if (attempts == null) return;
      await attempts.retryKeychain(storeSecret);
      await controller.observeAttempt();
    },
    retryAttemptListing: async () => {
      if (attempts == null || saving || attempts.snapshot().pending) return;
      saving = true;
      formError = null;
      try {
        await attempts.retryListing();
        await controller.observeAttempt();
      } finally {
        saving = false;
      }
    },
    openAttempt: async () => {
      if (attempts == null) return;
      await attempts.open();
    },
    continueWithoutSaving: () => {
      if (attempts == null) return;
      attemptDismissed = true;
      attempts.continueWithoutSaving();
      deps.onOpened?.();
    },
    continueWithoutStoring: () => {
      // The connection is usable; the keychain write is the only half that
      // failed. Accept the mount and close without pretending it was stored.
      if (attempts == null) return;
      attemptDismissed = true;
      deps.onOpened?.();
    },
    chooseFolder: () => {
      if (attempts == null) return;
      // The location connected; the person wants a different starting folder,
      // so the editor comes back with the endpoint and no reauthentication.
      attemptDismissed = true;
      formError = null;
      announcement = "Choose a different starting folder and connect again.";
    },
    dismissMountChoice: () => {
      // The choice came from an ambiguous mount: return to the editor step of
      // the same dialog instead of leaving the connecting step stranded.
      attemptDismissed = true;
      attempts?.dismissMountChoice();
    },
    dispose: () => {
      alive = false;
      if (deps.deferOpen && attempts?.snapshot().pending)
        void attempts.stopWaiting().catch(() => {});
      deps.connections.abortHostKey?.();
      deps.connections.abortPassword?.();
      smbController.dispose();
      smbActionGate.dispose();
    },
  };
  return controller;
}

function decoded(value: string): string | null {
  try {
    return decodeURIComponent(value);
  } catch {
    return null;
  }
}

function parseUncAddress(address: string): NetworkLocationParseResult {
  const [rawHost, rawShare, ...extra] = address.slice(2).split("\\");
  if (rawHost == null || rawHost === "") {
    return { error: MISSING_HOST, field: "host", ok: false };
  }
  if (extra.length > 0) {
    return { error: INVALID_SMB_PATH, field: "share", ok: false };
  }
  const host = decoded(rawHost);
  const share = decoded(rawShare ?? "");
  if (host == null || share == null) {
    return {
      error: INVALID_ENCODING,
      field: host == null ? "host" : "share",
      ok: false,
    };
  }
  if (share.includes("/") || share.includes("\\")) {
    return { error: INVALID_SMB_PATH, field: "share", ok: false };
  }
  return { draft: { host, share, type: "smb" }, ok: true };
}

function hasExplicitInvalidSftpPort(address: string): boolean {
  const authority = address.slice("sftp://".length).split(/[/?#]/, 1)[0] ?? "";
  const hostPart = authority.includes("@")
    ? authority.slice(authority.lastIndexOf("@") + 1)
    : authority;
  if (hostPart.startsWith("[")) {
    const close = hostPart.indexOf("]");
    return close >= 0 && hostPart.slice(close + 1).startsWith(":");
  }
  return hostPart.includes(":");
}

function parseUrlAddress(address: string): NetworkLocationParseResult {
  let url: URL;
  try {
    url = new URL(address);
  } catch {
    if (
      address.toLowerCase().startsWith("sftp://") &&
      hasExplicitInvalidSftpPort(address)
    ) {
      return { error: INVALID_PORT, field: "port", ok: false };
    }
    return { error: MISSING_HOST, field: "host", ok: false };
  }

  const schemes = new Map<string, NetworkLocationType>([
    ["sftp:", "sftp"], ["smb:", "smb"], ["ftps:", "ftps"], ["ftps-implicit:", "ftps"], ["ftp:", "ftp"],
    ["davs:", "webdav"], ["dav:", "webdav"], ["https:", "webdav"], ["http:", "webdav"],
  ]);
  const type = schemes.get(url.protocol);
  if (!type) {
    return {
      error: "Use SFTP, SMB, FTP, FTPS, WebDAV or a UNC address.",
      field: "host",
      ok: false,
    };
  }
  if (url.hostname === "") {
    return { error: MISSING_HOST, field: "host", ok: false };
  }
  if (url.password !== "") {
    return {
      error: "Passwords are not accepted in network addresses.",
      field: "host",
      carriesCredential: true,
      ok: false,
    };
  }
  if (url.search !== "" || url.hash !== "") {
    return {
      error: "Network addresses cannot include a query or fragment.",
      field: "host",
      ok: false,
    };
  }

  if (type !== "smb") {
    const unencrypted = ["ftp:", "dav:", "http:"].includes(url.protocol);
    const implicit = url.protocol === "ftps-implicit:";
    const port = url.port === "" ? defaultPort(type, unencrypted, implicit) : Number(url.port);
    if (!Number.isInteger(port) || port < 1 || port > 65_535) {
      return { error: INVALID_PORT, field: "port", ok: false };
    }
    const username = decoded(url.username);
    if (username == null) {
      return { error: INVALID_ENCODING, field: "username", ok: false };
    }
    const remoteRoot = decoded(url.pathname);
    if (remoteRoot == null) {
      return { error: INVALID_ENCODING, field: "host", ok: false };
    }
    return {
      draft: deriveSftpNickname({
        ...defaultSftpNetworkLocationDraft(),
        type,
        ...(type !== "sftp" ? { unencrypted } : {}),
        ...(type === "ftps" ? { tls_mode: implicit ? "implicit" as const : "explicit" as const } : {}),
        host: url.hostname.replace(/^\[|\]$/g, ""),
        port,
        remote_root: remoteRoot === "" ? "/" : remoteRoot,
        username,
      }),
      ok: true,
    };
  }

  if (url.username !== "") {
    return {
      error: "SMB addresses cannot include a username.",
      field: "host",
      ok: false,
    };
  }
  if (url.port !== "") {
    return { error: "SMB addresses cannot include a port.", field: "host", ok: false };
  }
  const [rawShare, ...extra] = url.pathname.slice(1).split("/");
  if (extra.length > 0) {
    return { error: INVALID_SMB_PATH, field: "share", ok: false };
  }
  const share = decoded(rawShare ?? "");
  if (share == null) {
    return { error: INVALID_ENCODING, field: "share", ok: false };
  }
  if (share.includes("/") || share.includes("\\")) {
    return { error: INVALID_SMB_PATH, field: "share", ok: false };
  }
  return {
    draft: { host: url.hostname, share, type: "smb" },
    ok: true,
  };
}

export function parseNetworkLocationAddress(
  input: string,
): NetworkLocationParseResult {
  const address = normalizeNetworkAddress(input);
  if (address.startsWith("\\\\")) return parseUncAddress(address);
  if (!/^[a-z][a-z\d+.-]*:\/\//i.test(address)) {
    return {
      error: "Use SFTP, SMB, FTP, FTPS, WebDAV or a UNC address.",
      field: "host",
      ok: false,
    };
  }
  return parseUrlAddress(address);
}
