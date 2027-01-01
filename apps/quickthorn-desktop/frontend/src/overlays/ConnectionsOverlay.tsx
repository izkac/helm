/**
 * Connection manager overlay — searchable saved-connection list with a
 * selected-record detail: explicit Save changes / Cancel, dirty-edit
 * confirmation before switching records or closing, record-id-addressed rename
 * and confirmed Forget, Add through the shared editor, connected / credential
 * badges, first-time password prompt, TOFU accept / host-key-mismatch refusal,
 * Disconnect. Keyboard focus stays on the stable record id across row changes.
 */
import { writeClipboardText } from "../clipboard/text";
import {
  createEffect,
  createMemo,
  createSignal,
  For,
  onCleanup,
  onMount,
  Show,
  type Accessor,
} from "solid-js";

import { query } from "../api";
import { dispatch } from "../coreCommandGateway";
import { closeShellDialog } from "./dialog";
import { trapTabFocus } from "./focusTrap";
import { NetworkFooter, NetworkHeader, NetworkIcon, positionNetworkSheet } from "../panel/NetworkUi";
import type { PaneSide, ConnectionInfo } from "../generated/api";
import {
  canAcceptHostKey,
  connectionAddress,
  connectionRowSubtitle,
  createConnectionsController,
  showsCredentialBadge,
  startupConnectLabel,
  type ConnectionsController,
  type ConnectionsSnapshot,
} from "./connections";
import { affectedTabsCopy } from "./mountDisconnect";

export interface ConnectionsOverlayProps {
  pane?: PaneSide;
  initialNickname?: string;
  onPlaces?: () => void;
  onOpenLocation?: (entry: ConnectionInfo) => Promise<void>;
  onClose: () => void;
  onMutation?: (commandId:
    | "connections.create"
    | "connections.update"
    | "connections.rename"
    | "connections.forget"
    | "connections.save"
    | "connections.connect"
    | "connections.delete"
    | "locations.connect"
    | "locations.disconnect") => void;
  /** Injected controller (tests / parent). When omitted, builds via factory. */
  controller?: ConnectionsController;
  /** When true, mount refreshes the list from Query::Connections. */
  resumeOnMount?: boolean;
  /** Open the existing queue, targeted at the busy operation when core named one. */
  onOpenQueue?: (jobId?: number) => void;
  /** Open the transfer details of the operation the workspace named. */
  onViewOperation?: (jobId: number) => void;
  /**
   * Add opens the one shared address-first editor (task 5.6).
   */
  onAddLocation?: () => void;
  /** Edit opens the shared editor on this saved record's own values. */
  onEditLocation?: (entry: ConnectionInfo) => void;
  /** Clipboard write for the trust step's Copy; tests inject one. */
  writeClipboard?: (text: string) => Promise<void>;
}

/**
 * Run after the current render has landed in the DOM. `requestAnimationFrame`
 * is the browser path; a timer keeps headless environments (jsdom without rAF
 * callbacks) on the same ordering.
 */
function afterRender(task: () => void): void {
  if (typeof requestAnimationFrame === "function") {
    requestAnimationFrame(() => task());
    return;
  }
  setTimeout(task, 0);
}

/** DOM id for one row, addressed by the stable record id so focus survives churn. */
function rowDomId(id: string): string {
  return `connections-record-${id}`;
}

function matchesFilter(entry: ConnectionInfo, needle: string): boolean {
  if (needle === "") return true;
  const haystack = [
    entry.nickname,
    entry.kind,
    entry.host,
    entry.username,
    entry.share ?? "",
    entry.remote_root ?? "",
  ]
    .join(" ")
    .toLowerCase();
  return haystack.includes(needle.toLowerCase());
}

export function ConnectionsOverlay(props: ConnectionsOverlayProps) {
  const controller =
    props.controller ?? createConnectionsController({ query, dispatch });

  const [tick, setTick] = createSignal(0);
  const [busy, setBusy] = createSignal(false);
  const [passwordDraft, setPasswordDraft] = createSignal("");
  // Consent to store the first password is a per-prompt, unchecked-by-default
  // choice: the manager never stores a credential the person did not ask for.
  const [storePassword, setStorePassword] = createSignal(false);
  /** Record awaiting confirmed Disconnect, or null when no confirmation is open. */
  const [pendingDisconnect, setPendingDisconnect] = createSignal<{
    id: string;
    nickname: string;
  } | null>(null);
  const [filter, setFilter] = createSignal("");
  const [selected, setSelected] = createSignal(0);
  const [selectedRecord, setSelectedRecord] = createSignal<string | null>(null);
  const [renameDraft, setRenameDraft] = createSignal<string | null>(null);
  const [renameForId, setRenameForId] = createSignal<string | null>(null);
  const [announcement, setAnnouncement] = createSignal("");
  // At small widths the Saved dialog is list-then-detail with a Back control
  // instead of two squeezed panes. The breakpoint is the same 720px the CSS
  // uses, so markup and stylesheet agree on when the collapse happens.
  const narrowMedia =
    typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia("(max-width: 720px)")
      : null;
  const [narrow, setNarrow] = createSignal(narrowMedia?.matches ?? false);
  const [detailOpen, setDetailOpen] = createSignal(false);
  let dialogRef: HTMLDialogElement | undefined;
  let nicknameInputRef: HTMLInputElement | undefined;
  let passwordInputRef: HTMLInputElement | undefined;
  let listRef: HTMLUListElement | undefined;
  let renderedFocusId: string | null = null;
  let renderedList: ConnectionInfo[] | null = null;
  let firstFocusRun = true;

  const snap: Accessor<ConnectionsSnapshot> = createMemo(() => {
    tick();
    return controller.snapshot();
  });

  const visibleList = createMemo(() =>
    snap().connections.filter((entry) => matchesFilter(entry, filter().trim())),
  );

  positionNetworkSheet(() => dialogRef, () => props.pane);
  onMount(() => {
    dialogRef?.showModal();
    // The controller may be injected by the shell, so the overlay re-renders on
    // its changes instead of only on its own dispatches.
    const unsubscribe = controller.subscribe(() => setTick((n) => n + 1));
    onCleanup(unsubscribe);
    if (narrowMedia != null) {
      const onBreakpoint = () => setNarrow(narrowMedia.matches);
      narrowMedia.addEventListener?.("change", onBreakpoint);
      onCleanup(() => narrowMedia.removeEventListener?.("change", onBreakpoint));
    }
    if (props.resumeOnMount) {
      void run(async () => {
        await controller.refresh();
        // A record picked while the refresh ran stays picked.
        if (props.pane && selectedRecord() == null) {
          const index = Math.max(0, list().findIndex(entry => entry.nickname === props.initialNickname));
          setSelected(index);
          const entry = list()[index];
          if (entry) selectSaved(index);
        }
      });
    }
    queueMicrotask(() => nicknameInputRef?.focus());
  });

  onCleanup(() => {
    controller.setOpen(false);
  });

  // Focus is addressed by the stable record id: a refresh or a rename rebuilds
  // the rows, and the keyboard follows the same record into its new node; a
  // forgotten record hands focus to its nearest surviving neighbour. Focus that
  // is somewhere else (a form field, a dialog button) is never stolen.
  createEffect(() => {
    const list = snap().connections;
    const focusId = snap().focusId;
    const intent = snap().focusIntent;
    if (firstFocusRun) {
      firstFocusRun = false;
      return;
    }
    const moved = focusId !== renderedFocusId;
    const rebuilt = list !== renderedList;
    renderedFocusId = focusId;
    renderedList = list;
    if (!moved && !rebuilt) return;
    // Focus belongs to the manager when the person just picked a record, when
    // a row already holds it, or when the controller says so (a create landing
    // on its new record). Field focus is left alone otherwise.
    if (!intent && !ownsRowFocus()) return;
    // A frame later the reconciler has swapped in the row's new node, so the
    // focused record lands on the element that is actually on screen.
    afterRender(() => {
      const target = props.pane ? detail()?.id : moved ? focusId : (ownRowId() ?? focusId);
      listRef
        ?.querySelector<HTMLElement>(`[data-record-id="${target}"]`)
        ?.focus();
    });
  });

  /** The record id of the focused row, or null when focus is elsewhere. */
  function ownRowId(): string | null {
    const active = document.activeElement as HTMLElement | null;
    return active?.closest?.("[data-record-id]")?.getAttribute("data-record-id") ?? null;
  }

  function ownsRowFocus(): boolean {
    return ownRowId() != null;
  }

  async function run(
    op: () => Promise<void>,
    mutation?:
      | "connections.create"
      | "connections.update"
      | "connections.rename"
      | "connections.forget"
      | "connections.save"
      | "connections.connect"
      | "connections.delete"
      | "locations.connect"
      | "locations.disconnect",
  ) {
    setBusy(true);
    try {
      await op();
      if (mutation) props.onMutation?.(mutation);
    } finally {
      setTick((n) => n + 1);
      setBusy(false);
    }
  }

  /** Close, honoring unsaved edits: a dirty detail asks before it goes. */
  function requestClose() {
    if (controller.requestClose()) {
      closeShellDialog(dialogRef);
      return;
    }
    setTick((n) => n + 1);
  }

  function onDialogClose() {
    props.onClose();
  }

  function bumpForm() {
    setTick((n) => n + 1);
  }

  function onSave() {
    const creating = snap().editingId == null;
    void run(
      () => controller.save(),
      creating ? "connections.create" : "connections.update",
    );
  }

  function onCancel() {
    controller.cancelEdit();
    setRenameDraft(null);
    setRenameForId(null);
    bumpForm();
  }

  function onNew() {
    controller.newConnection();
    setRenameDraft(null);
    setRenameForId(null);
    bumpForm();
    queueMicrotask(() => nicknameInputRef?.focus());
  }

  function onSelect(id: string, index: number) {
    setSelected(index);
    setDetailOpen(true);
    void run(() => controller.selectConnection(id));
  }

  /** Long endpoints are read in the detail; the exact address is copyable. */
  async function copyDetails() {
    const entry = detail();
    if (entry == null) return;
    const address = connectionAddress(entry);
    try {
      await writeClipboardText(address);
      setAnnouncement("Address copied.");
    } catch {
      setAnnouncement("Could not copy the address.");
    }
  }

  function onBeginRename(entry: ConnectionInfo) {
    setRenameDraft(entry.nickname);
    setRenameForId(entry.id);
    bumpForm();
    queueMicrotask(() => {
      listRef
        ?.querySelector<HTMLInputElement>(
          `[data-testid="connections-rename-input-${entry.nickname}"]`,
        )
        ?.focus();
    });
  }

  function onConfirmRename(entry: ConnectionInfo) {
    const name = renameDraft() ?? "";
    if (name === "" || name === entry.nickname) {
      setRenameDraft(null);
      setRenameForId(null);
      bumpForm();
      return;
    }
    setRenameDraft(null);
    setRenameForId(null);
    void run(() => controller.renameRecord(entry.id, name), "connections.rename");
  }

  function onDiscard() {
    void run(async () => {
      const wasClose = snap().discard?.kind === "close";
      const close = await controller.confirmDiscard();
      if (close || wasClose) {
        closeShellDialog(dialogRef);
      }
    });
  }

  function onContinueEditing() {
    controller.continueEditing();
    bumpForm();
  }

  function onConnect(nickname: string) {
    void run(async () => {
      await controller.connect(nickname);
      if (controller.snapshot().passwordPrompt) {
        queueMicrotask(() => passwordInputRef?.focus());
      } else if (controller.snapshot().hostKeyPrompt == null) {
        props.onMutation?.("connections.connect");
      }
    });
  }

  function onSubmitPassword() {
    const password = passwordDraft();
    setPasswordDraft("");
    void run(async () => {
      try {
        // Consent is the person's own unchecked-by-default choice; nothing is
        // stored without it (RG-1).
        await controller.submitPassword(password, storePassword());
      } catch {
        // A refused password keeps the prompt open with its own refusal state;
        // the error is reported there, not as an unhandled rejection.
        return;
      }
      if (controller.snapshot().hostKeyPrompt == null) {
        props.onMutation?.("locations.connect");
      }
    });
  }

  function copyHostKeyFingerprint() {
    const prompt = hostKey();
    if (prompt == null) return;
    const write = props.writeClipboard ?? writeClipboardText;
    void write(prompt.fingerprint).then(
      () => setAnnouncement("Fingerprint copied."),
      () => setAnnouncement("Could not copy the fingerprint."),
    );
  }

  function onAcceptHostKey() {
    const commandId = controller.snapshot().passwordPrompt
      ? "locations.connect" as const
      : "connections.connect" as const;
    void run(() => controller.acceptHostKey(), commandId);
  }

  /**
   * Disconnect is confirmed first: a detach interrupts whatever the affected
   * tabs are doing, and the workspace's own refusal (an active job) only
   * arrives after the attempt. A record whose disconnection core will refuse
   * is still asked about rather than detached silently.
   */
  function onRequestDisconnect(entry: ConnectionInfo) {
    setPendingDisconnect({ id: entry.id, nickname: entry.nickname });
    bumpForm();
  }

  function onCancelDisconnect() {
    setPendingDisconnect(null);
    bumpForm();
  }

  function onConfirmDisconnect() {
    const pending = pendingDisconnect();
    setPendingDisconnect(null);
    if (pending == null) return;
    onDisconnect(pending.nickname);
  }

  function onDisconnect(nickname: string) {
    void run(async () => {
      try {
        await controller.disconnect(nickname);
      } catch {
        // The controller kept the workspace's typed refusal: an active job or
        // the OS still owns the mount. Nothing was unmounted or cancelled, and
        // the refusal surface (not a success) is what the shell hears.
        return;
      }
      props.onMutation?.("locations.disconnect");
    });
  }

  /** Add routes into the shared editor; the inline form is the 5.7 fallback. */
  function onAddLocation() {
    if (props.onAddLocation != null) {
      props.onAddLocation();
      return;
    }
    onNew();
  }

  function onRequestForget(id: string) {
    controller.requestForget(id);
    bumpForm();
  }

  function onCancelForget() {
    controller.cancelForget();
    bumpForm();
  }

  function onConfirmForget() {
    const id = snap().pendingForgetId;
    if (id == null) return;
    void run(async () => {
      const current = highlight();
      await controller.confirmForget();
      if (props.pane) selectSaved(current);
    }, "connections.forget");
  }

  function list() {
    return visibleList();
  }

  function selectSaved(index: number, focus = true) {
    const next = Math.max(0, Math.min(index, list().length - 1));
    const entry = list()[next];
    setSelected(next);
    setSelectedRecord(entry?.id ?? null);
    setAnnouncement("");
    if (entry && focus) afterRender(() => document.getElementById(rowDomId(entry.id))?.focus());
  }

  function highlight(): number {
    const n = list().length;
    if (n === 0) return 0;
    const stable = props.pane ? list().findIndex(entry => entry.id === selectedRecord()) : -1;
    const i = stable === -1 ? selected() : stable;
    return i < 0 ? 0 : i >= n ? n - 1 : i;
  }

  /** The record the detail shows: the selection, falling back to the first row. */
  function detailEntry(): ConnectionInfo | null {
    if (props.pane) return list()[highlight()] ?? null;
    const selectedId = snap().selectedId;
    if (selectedId != null) {
      const found = snap().connections.find((entry) => entry.id === selectedId);
      if (found != null) return found;
    }
    return list()[highlight()] ?? null;
  }

  function onKeyDown(event: KeyboardEvent) {
    // One focus model for the modal step: Tab never leaves the manager, and
    // every dismissal path hands focus back through the shell.
    trapTabFocus(dialogRef, event);
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      if (snap().pendingForgetId) onCancelForget();
      else if (pendingDisconnect()) onCancelDisconnect();
      else if (password()) { setPasswordDraft(""); controller.abortPassword(); bumpForm(); }
      else if (hostKey()) { controller.abortHostKey(); bumpForm(); }
      else if (snap().discard) onContinueEditing();
      else if (renameForId()) { setRenameDraft(null); setRenameForId(null); }
      else if (filter()) setFilter("");
      else requestClose();
      return;
    }
    if (
      snap().hostKeyPrompt ||
      snap().passwordPrompt ||
      snap().pendingForgetId ||
      pendingDisconnect() != null ||
      snap().discard
    ) {
      return;
    }
    if (renameForId() != null || event.target instanceof HTMLButtonElement) return;
    if (props.pane && event.key === "F2") {
      const entry = detail();
      if (entry) { event.preventDefault(); onBeginRename(entry); }
      return;
    }
    if (event.key === "ArrowDown") {
      event.preventDefault();
      if (props.pane) selectSaved(highlight() + 1);
      else setSelected(highlight() + 1);
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      if (props.pane) selectSaved(highlight() - 1);
      else setSelected(highlight() - 1);
      return;
    }
    if (event.key === "Enter") {
      const entry = list()[highlight()];
      if (entry == null) return;
      event.preventDefault();
      if (props.pane) openLocation(entry);
      else onSelect(entry.id, highlight());
      return;
    }
  }

  const hostKey = () => snap().hostKeyPrompt;
  const password = () => snap().passwordPrompt;
  const form = () => snap().form;
  const detail = () => detailEntry();
  /** A connect whose credential was not stored, when the keychain was asked. */
  const failedCredential = () => {
    const credential = snap().credential;
    return credential != null && !credential.stored ? credential : null;
  };

  /**
   * This record's startup auto-reconnect reason (task 5.2), or null. A
   * reconnected record's startup failure is history — the report keeps it,
   * the row stops showing it the moment the record is connected again.
   */
  const startupFailureFor = (entry: ConnectionInfo): string | null =>
    entry.connected ? null : (snap().startupFailures[entry.nickname] ?? null);

  // A dismissed prompt must not carry its consent into the next one.
  createEffect(() => {
    if (password() == null) setStorePassword(false);
  });

  async function retryKeychain() {
    await run(() => controller.retryCredentialStorage());
  }

  /**
   * The address fields belong to the one shared address-first editor for
   * existing records: a saved record's endpoint changes through its Edit
   * action, which carries the stable id and the full protocol-specific editor
   * (address parsing, validation, drafts). A new record may be typed here as a
   * fallback when no editor callback was provided.
   */
  const canEditAddress = () => snap().editingId == null;

  function openLocation(entry: ConnectionInfo) {
    if (!props.onOpenLocation) return onConnect(entry.nickname);
    void run(async () => {
      try {
        await props.onOpenLocation?.(entry);
      } catch (reason) {
        setAnnouncement(reason instanceof Error ? reason.message : String(reason));
      }
    });
  }

  function changeStartup(entry: ConnectionInfo, enabled: boolean) {
    void run(async () => {
      await controller.selectConnection(entry.id);
      if (controller.snapshot().editingId !== entry.id) return;
      controller.setForm({ auto_reconnect: enabled });
      try {
        await controller.save();
        props.onMutation?.("connections.update");
      } catch {
        const message = controller.snapshot().error ?? "Could not update startup settings.";
        controller.cancelEdit();
        setAnnouncement(message);
      }
    });
  }

  function onEditAddress() {
    const entry = detail();
    if (entry == null) return;
    props.onEditLocation?.(entry);
  }

  return (
    <dialog
      ref={dialogRef}
      class="shell-overlay connections-overlay" classList={{ "net-sheet": !!props.pane }}
      data-testid="connections-overlay"
      aria-label="Connection manager"
      onClose={onDialogClose}
      onKeyDown={onKeyDown}
    >
      <Show when={props.pane} fallback={<header class="shell-overlay__header">
        <h2 class="shell-overlay__title">Connections</h2>
        <p class="shell-overlay__hint">
          Saved remotes — secrets stay in the keychain, never in this form.
        </p>
      </header>}>
        {side => <NetworkHeader title="Saved locations" side={side()} onPlaces={props.onPlaces} />}
      </Show>
      <Show when={props.pane}>
        <button type="button" class="net-link net-back" data-testid="connections-close" onClick={requestClose}>
          <NetworkIcon name="back" /> Back
        </button>
      </Show>
      <div class="shell-overlay__body">
        <Show when={snap().error}>
          <p
            class="shell-overlay__error"
            data-testid="connections-error"
            role="alert"
          >
            {snap().error}
          </p>
        </Show>

        {/* A refused Disconnect. The workspace names the operation and the tabs
            it would disturb; there is no force option, no unmount and no job
            cancellation — only the existing queue to go to. */}
        <Show when={snap().disconnectRefusal}>
          {(refusal) => (
            <div
              class="connections-prompt"
              data-testid="connections-disconnect-refusal"
              role="group"
              aria-label="Mount in use"
            >
              <p
                class="shell-overlay__hint"
                data-testid="connections-disconnect-reason"
              >
                {refusal().reason}
              </p>
              <Show when={affectedTabsCopy(refusal())}>
                {(tabsCopy) => (
                  <p
                    class="shell-overlay__hint"
                    data-testid="connections-disconnect-tabs"
                  >
                    {tabsCopy()}
                  </p>
                )}
              </Show>
              <div class="shell-overlay__actions">
                <Show when={refusal().jobId != null}>
                  <button
                    type="button"
                    class="shell-overlay__btn"
                    data-testid="connections-disconnect-view-operation"
                    onClick={() => props.onViewOperation?.(refusal().jobId!)}
                  >
                    View operation
                  </button>
                </Show>
                <button
                  type="button"
                  class="shell-overlay__btn"
                  data-testid="connections-disconnect-close"
                  onClick={() => {
                    controller.dismissDisconnectRefusal();
                    bumpForm();
                  }}
                >
                  Close
                </button>
                <button
                  type="button"
                  class="shell-overlay__btn shell-overlay__btn--primary"
                  data-testid="connections-disconnect-open-queue"
                  onClick={() => props.onOpenQueue?.(refusal().jobId ?? undefined)}
                >
                  Open queue
                </button>
              </div>
            </div>
          )}
        </Show>

        {/* A connect whose credential was not stored is still a usable mount.
            The keychain outcome is reported separately from the connection, in
            the surface that performed the connect (RG-2). */}
        <Show when={failedCredential()}>
          {(credential) => (
            <div
              class="connections-prompt"
              data-testid="connections-keychain-failed"
              role="status"
              aria-label="Password not saved"
            >
              <p class="shell-overlay__hint">
                Connected. The password was not saved: {credential().reason}
              </p>
              <Show when={credential().attempt != null}>
                <div class="shell-overlay__actions">
                  <button
                    type="button"
                    class="shell-overlay__btn"
                    data-testid="connections-keychain-retry"
                    disabled={busy()}
                    onClick={() => void retryKeychain()}
                  >
                    Try saving the password again
                  </button>
                </div>
              </Show>
            </div>
          )}
        </Show>

        <Show when={hostKey()}>
          {(prompt) => (
            <div
              class="connections-prompt"
              data-testid={
                prompt().kind === "mismatch"
                  ? "connections-hostkey-mismatch"
                  : "connections-hostkey-tofu"
              }
              role="group"
              aria-label={
                prompt().kind === "mismatch"
                  ? "Host key mismatch"
                  : "Untrusted host key"
              }
            >
              <Show
                when={prompt().kind === "mismatch"}
                fallback={
                  <>
                    <p class="shell-overlay__hint">
                      First-seen host key for {prompt().host}:{prompt().port}.
                      Compare this fingerprint with one supplied by your server
                      administrator before trusting it.
                    </p>
                    <dl class="connections-hostkey">
                      <div>
                        <dt>Server key</dt>
                        <dd data-testid="connections-hostkey-algorithm">
                          {prompt().algorithm}
                        </dd>
                      </div>
                      <div>
                        <dt>Fingerprint</dt>
                        <dd data-testid="connections-hostkey-fingerprint">
                          {prompt().fingerprint}
                        </dd>
                      </div>
                    </dl>
                    <div class="shell-overlay__actions">
                      <button
                        type="button"
                        class="shell-overlay__btn"
                        data-testid="connections-hostkey-abort"
                        onClick={() => {
                          controller.abortHostKey();
                          bumpForm();
                        }}
                      >
                        Abort
                      </button>
                      <button
                        type="button"
                        class="shell-overlay__btn"
                        data-testid="connections-hostkey-copy"
                        onClick={() => copyHostKeyFingerprint()}
                      >
                        Copy fingerprint
                      </button>
                      <Show when={canAcceptHostKey(prompt())}>
                        <button
                          type="button"
                          class="shell-overlay__btn shell-overlay__btn--primary"
                          data-testid="connections-hostkey-accept"
                          disabled={busy()}
                          onClick={() => onAcceptHostKey()}
                        >
                          Accept and retry
                        </button>
                      </Show>
                    </div>
                  </>
                }
              >
                <p
                  class="shell-overlay__error"
                  data-testid="connections-hostkey-mismatch-reason"
                >
                  Host key for {prompt().host}:{prompt().port} changed relative
                  to known_hosts. Connection refused — there is no accept
                  action.
                </p>
                <dl class="connections-hostkey">
                  <div>
                    <dt>Received key</dt>
                    <dd data-testid="connections-hostkey-mismatch-algorithm">
                      {prompt().algorithm}
                    </dd>
                  </div>
                  <div>
                    <dt>Received fingerprint</dt>
                    <dd data-testid="connections-hostkey-mismatch-fingerprint">
                      {prompt().fingerprint}
                    </dd>
                  </div>
                </dl>
                <div class="shell-overlay__actions">
                  <button
                    type="button"
                    class="shell-overlay__btn"
                    data-testid="connections-hostkey-copy"
                    onClick={() => copyHostKeyFingerprint()}
                  >
                    Copy fingerprint
                  </button>
                  <button
                    type="button"
                    class="shell-overlay__btn shell-overlay__btn--primary"
                    data-testid="connections-hostkey-mismatch-dismiss"
                    onClick={() => {
                      controller.abortHostKey();
                      bumpForm();
                    }}
                  >
                    Dismiss
                  </button>
                </div>
              </Show>
            </div>
          )}
        </Show>

        <Show when={password()}>
          {(prompt) => (
            <form
              class="connections-password"
              data-testid="connections-password-prompt"
              onSubmit={(e) => {
                e.preventDefault();
                onSubmitPassword();
              }}
            >
              <p class="shell-overlay__hint">
                {prompt().key_file
                  ? `Passphrase for key file ${prompt().key_file}`
                  : `Password for ${prompt().username}@${prompt().host}:${prompt().port}`}{" "}
                — leave Remember password unchecked to sign in for this session
                only, never for the store.
              </p>
              <Show when={snap().credentialRejected}>
                <p
                  class="shell-overlay__error"
                  role="alert"
                  data-testid="connections-password-rejected"
                >
                  That password was not accepted and was not saved. Try again.
                </p>
              </Show>
              <label class="shell-overlay__hint" for="connections-password">
                {prompt().key_file ? "Passphrase" : "Password"}
              </label>
              <input
                id="connections-password"
                ref={passwordInputRef}
                class="shell-overlay__filter"
                type="password"
                autocomplete="off"
                data-testid="connections-password-input"
                value={passwordDraft()}
                disabled={busy()}
                onInput={(e) => setPasswordDraft(e.currentTarget.value)}
              />
              <label
                class="connections-form__check"
                for="connections-remember-password"
              >
                <input
                  id="connections-remember-password"
                  type="checkbox"
                  data-testid="connections-remember-password"
                  checked={storePassword()}
                  disabled={busy()}
                  onChange={(e) => setStorePassword(e.currentTarget.checked)}
                />
                Remember password
              </label>
              <div class="shell-overlay__actions">
                <button
                  type="button"
                  class="shell-overlay__btn"
                  data-testid="connections-password-abort"
                  onClick={() => {
                    setPasswordDraft("");
                    controller.abortPassword();
                    bumpForm();
                  }}
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  class="shell-overlay__btn shell-overlay__btn--primary"
                  data-testid="connections-password-submit"
                  disabled={busy() || passwordDraft() === ""}
                >
                  Connect
                </button>
              </div>
            </form>
          )}
        </Show>

        {/* Unsaved edits: one confirmation decides discard vs continue editing
            before the editor record changes or the manager closes. */}
        <Show when={snap().discard}>
          {(prompt) => (
            <div
              class="connections-prompt"
              data-testid="connections-discard-confirm"
              role="group"
              aria-label="Unsaved changes"
            >
              <p class="shell-overlay__hint">
                {prompt().kind === "close"
                  ? "Discard unsaved changes and close the connection manager?"
                  : "Discard unsaved changes before selecting another saved connection?"}
              </p>
              <div class="shell-overlay__actions">
                <button
                  type="button"
                  class="shell-overlay__btn"
                  data-testid="connections-discard-continue"
                  onClick={() => onContinueEditing()}
                >
                  Continue editing
                </button>
                <button
                  type="button"
                  class="shell-overlay__btn shell-overlay__btn--primary"
                  data-testid="connections-discard-confirm-btn"
                  disabled={busy()}
                  onClick={() => onDiscard()}
                >
                  Discard changes
                </button>
              </div>
            </div>
          )}
        </Show>

        {/* Confirmed Disconnect: detaching interrupts whatever the affected
            tabs are doing, so it is asked before the workspace is disturbed.
            Core remains the authority on whether the detach is allowed. */}
        <Show when={pendingDisconnect()}>
          {(pending) => (
            <div
              class="connections-prompt"
              data-testid="connections-disconnect-confirm"
              role="group"
              aria-label="Disconnect"
            >
              <p class="shell-overlay__hint">
                Disconnect “{pending().nickname}”? Files open through this mount
                may be interrupted. An operation still using it is never
                cancelled.
              </p>
              <div class="shell-overlay__actions">
                <button
                  type="button"
                  class="shell-overlay__btn"
                  data-testid="connections-disconnect-cancel"
                  onClick={() => onCancelDisconnect()}
                >
                  Cancel
                </button>
                <button
                  type="button"
                  class="shell-overlay__btn shell-overlay__btn--primary"
                  data-testid="connections-disconnect-confirm-btn"
                  disabled={busy()}
                  onClick={() => onConfirmDisconnect()}
                >
                  Disconnect
                </button>
              </div>
            </div>
          )}
        </Show>

        {/* Confirmed Forget: removes the record and its startup preference only;
            files, the live mount and system sign-in are not the store's. */}
        <Show when={snap().pendingForgetId}>
          {(id) => (
            <div
              class="connections-prompt"
              data-testid="connections-delete-confirm"
              role="group"
            >
              <p class="shell-overlay__hint">
                Forget saved connection “{snap().deleteConfirmNickname ?? id()}”?
                Its startup preference is removed; the live mount, its files and
                your system sign-in are left untouched.
              </p>
              <div class="shell-overlay__actions">
                <button
                  type="button"
                  class="shell-overlay__btn"
                  data-testid="connections-delete-cancel"
                  onClick={() => onCancelForget()}
                >
                  Cancel
                </button>
                <button
                  type="button"
                  class="shell-overlay__btn shell-overlay__btn--primary"
                  data-testid="connections-delete-confirm-btn"
                  disabled={busy()}
                  onClick={() => onConfirmForget()}
                >
                  Forget
                </button>
              </div>
            </div>
          )}
        </Show>

        <div class="connections-manager" classList={{ "net-split": !!props.pane }}>
          <div
            class="connections-manager__list-pane"
            classList={{
              "connections-manager__list-pane--hidden": narrow() && detailOpen(),
            }}
          >
            <Show when={!props.pane || snap().connections.length > 8}>
            <label class="shell-overlay__hint" for="connections-filter">
              Search saved connections
            </label>
            <input
              id="connections-filter"
              class="shell-overlay__filter"
              type="search"
              data-testid="connections-filter"
              value={filter()}
              onInput={(e) => {
                setFilter(e.currentTarget.value);
                if (props.pane) selectSaved(0, false);
                else setSelected(0);
              }}
            />
            </Show>
            {/* The list step owns Add while the detail step is off screen. */}
            <Show when={narrow() && !props.pane}>
              <div class="connections-manager__list-tools">
                <button
                  type="button"
                  class="shell-overlay__btn"
                  data-testid="connections-add-narrow"
                  disabled={busy()}
                  onClick={() => onAddLocation()}
                >
                  Add
                </button>
              </div>
            </Show>
            <Show
              when={list().length > 0}
              fallback={
                <Show when={!snap().error && !snap().loading}>
                  <p
                    class="shell-overlay__loading"
                    data-testid="connections-empty"
                  >
                    {snap().connections.length > 0
                      ? "No saved connection matches that search."
                      : "No saved connections."}
                  </p>
                </Show>
              }
            >
              <ul
                ref={listRef}
                class="shell-overlay__list"
                role="listbox"
                data-testid="connections-list"
                aria-activedescendant={
                  list().length > 0
                    ? rowDomId(list()[highlight()]!.id)
                    : undefined
                }
              >
                <For each={list()}>
                  {(entry, index) => (
                    <li
                      id={rowDomId(entry.id)}
                      data-record-id={entry.id}
                      tabIndex={props.pane && index() === highlight() ? 0 : -1}
                      class="shell-overlay__row"
                      classList={{
                        "shell-overlay__row--active": index() === highlight(),
                      }}
                      role="option"
                      aria-selected={index() === highlight()}
                      data-testid={`connections-row-${entry.nickname}`}
                      data-nickname={entry.nickname}
                      data-connected={entry.connected ? "true" : "false"}
                      data-credential={entry.credential_present ? "true" : "false"}
                      onClick={() => props.pane ? selectSaved(index()) : onSelect(entry.id, index())}
                    >
                      <Show when={props.pane}><NetworkIcon name={entry.kind === "smb" ? "share" : "terminal"} /></Show>
                      <span class="shell-overlay__row-main">
                        <Show
                          when={renameDraft() != null && entry.id === renameForId()}
                          fallback={
                            <span
                              class="shell-overlay__row-title"
                              title={entry.nickname}
                            >
                              {entry.nickname}
                            </span>
                          }
                        >
                          <input
                            class="shell-overlay__filter"
                            type="text"
                            aria-label={`Rename ${entry.nickname}`}
                            data-testid={`connections-rename-input-${entry.nickname}`}
                            value={renameDraft() ?? ""}
                            disabled={busy()}
                            onClick={(e) => e.stopPropagation()}
                            onInput={(e) => {
                              setRenameDraft(e.currentTarget.value);
                              bumpForm();
                            }}
                            onKeyDown={(e) => {
                              if (e.key === "Enter") {
                                e.preventDefault();
                                onConfirmRename(entry);
                              }
                              if (e.key === "Escape") {
                                e.preventDefault();
                                setRenameDraft(null);
                                setRenameForId(null);
                                bumpForm();
                              }
                            }}
                          />
                        </Show>
                        <span
                          class="shell-overlay__row-id"
                          title={connectionRowSubtitle(entry)}
                        >
                          {props.pane ? entry.connected ? "Connected" : "Not connected" : connectionRowSubtitle(entry)}
                        </span>
                        {/* The per-record startup reason the dismissed count
                            summary never erases (task 5.2) — core's sanitized
                            text, verbatim. */}
                        <Show when={startupFailureFor(entry)}>
                          {(reason) => (
                            <span
                              class="connections-row__failure"
                              data-testid={`connections-restore-failure-${entry.nickname}`}
                            >
                              {reason()}
                            </span>
                          )}
                        </Show>
                      </span>
                      <Show when={!props.pane}>
                      <span class="connections-badges">
                        <Show when={entry.connected}>
                          <span
                            class="connections-badge connections-badge--connected"
                            data-testid={`connections-badge-connected-${entry.nickname}`}
                          >
                            connected
                          </span>
                        </Show>
                        <Show when={showsCredentialBadge(entry)}>
                          <span
                            class="connections-badge connections-badge--credential"
                            data-testid={`connections-badge-credential-${entry.nickname}`}
                          >
                            keychain
                          </span>
                        </Show>
                      </span>
                      </Show>
                      <Show when={!props.pane || renameForId() === entry.id}>
                      <span class="connections-row-actions">
                        <Show
                          when={renameDraft() != null && entry.id === renameForId()}
                          fallback={
                            <>
                              {/* Edit hands the shared editor the exact saved
                                  record for both protocols; it carries the
                                  stable id and saves through
                                  `connections.update { id }`, never the legacy
                                  nickname upsert (RG-3). */}
                              <Show when={props.onEditLocation != null}>
                                <button
                                  type="button"
                                  class="shell-overlay__btn"
                                  data-testid={`connections-edit-${entry.nickname}`}
                                  disabled={busy()}
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    props.onEditLocation?.(entry);
                                  }}
                                >
                                  Edit
                                </button>
                              </Show>
                              <button
                                type="button"
                                class="shell-overlay__btn"
                                data-testid={`connections-rename-${entry.nickname}`}
                                disabled={busy()}
                                onClick={(e) => {
                                  e.stopPropagation();
                                  onBeginRename(entry);
                                }}
                              >
                                Rename
                              </button>
                              <Show when={!entry.connected}>
                                <button
                                  type="button"
                                  class="shell-overlay__btn"
                                  data-testid={`connections-connect-${entry.nickname}`}
                                  disabled={busy()}
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    onConnect(entry.nickname);
                                  }}
                                >
                                  {startupConnectLabel(entry, startupFailureFor(entry))}
                                </button>
                              </Show>
                              <Show when={entry.connected}>
                                <button
                                  type="button"
                                  class="shell-overlay__btn"
                                  data-testid={`connections-disconnect-${entry.nickname}`}
                                  disabled={busy()}
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    onRequestDisconnect(entry);
                                  }}
                                >
                                  Disconnect
                                </button>
                              </Show>
                              <button
                                type="button"
                                class="shell-overlay__btn"
                                data-testid={`connections-delete-${entry.nickname}`}
                                disabled={busy()}
                                onClick={(e) => {
                                  e.stopPropagation();
                                  onRequestForget(entry.id);
                                }}
                              >
                                Forget
                              </button>
                            </>
                          }
                        >
                          <button
                            type="button"
                            class="shell-overlay__btn shell-overlay__btn--primary"
                            data-testid={`connections-rename-save-${entry.nickname}`}
                            disabled={busy()}
                            onClick={(e) => {
                              e.stopPropagation();
                              onConfirmRename(entry);
                            }}
                          >
                            Save name
                          </button>
                          <button
                            type="button"
                            class="shell-overlay__btn"
                            data-testid={`connections-rename-cancel-${entry.nickname}`}
                            disabled={busy()}
                            onClick={(e) => {
                              e.stopPropagation();
                              setRenameDraft(null);
                              setRenameForId(null);
                              bumpForm();
                            }}
                          >
                            Cancel
                          </button>
                        </Show>
                      </span>
                      </Show>
                    </li>
                  )}
                </For>
              </ul>
            </Show>
          </div>

          <div
            class="connections-manager__detail-pane"
            classList={{
              "connections-manager__detail-pane--hidden": narrow() && !detailOpen(),
            }}
            data-testid="connections-detail"
          >
            <Show when={props.pane} fallback={<>
              <header class="shell-overlay__header">
              <div class="connections-manager__detail-head">
                <button
                  type="button"
                  class="shell-overlay__btn connections-manager__back"
                  data-testid="connections-back"
                  onClick={() => setDetailOpen(false)}
                >
                  Back
                </button>
                <h3 class="shell-overlay__title">
                  {snap().editingId == null ? "New saved connection" : "Saved connection"}
                </h3>
              </div>
              <p
                class="shell-overlay__hint connections-detail-summary"
                data-testid="connections-detail-summary"
              >
                <Show
                  when={detail()}
                  fallback={<>Enter the details once, then Save changes.</>}
                >
                  {(entry) => (
                    <>
                      {entry().nickname} · {entry().kind} ·{" "}
                      {entry().kind === "smb"
                        ? `${entry().host} · ${entry().share ?? ""}`
                        : `${entry().username}@${entry().host}:${entry().port}`}
                      {" · "}
                      <span data-testid="connections-detail-connected">
                        {entry().connected ? "connected" : "not connected"}
                      </span>
                      {" · "}
                      <span data-testid="connections-detail-credential">
                        {showsCredentialBadge(entry())
                          ? "credential on file"
                          : "no stored credential"}
                      </span>
                      <Show when={entry().kind !== "smb" ? entry().remote_root : null}>
                        {(root) => <> · start folder {root()}</>}
                      </Show>
                    </>
                  )}
                </Show>
              </p>
              <Show when={detail()}>
                <div class="connections-manager__detail-tools">
                  <button
                    type="button"
                    class="shell-overlay__btn"
                    data-testid="connections-copy-address"
                    onClick={() => void copyDetails()}
                  >
                    Copy address
                  </button>
                  <Show
                    when={snap().editingId != null && props.onEditLocation != null}
                  >
                    <button
                      type="button"
                      class="shell-overlay__btn"
                      data-testid="connections-detail-edit"
                      disabled={busy()}
                      onClick={() => onEditAddress()}
                    >
                      Edit address
                    </button>
                  </Show>
                  <p
                    class="connections-manager__announcement"
                    aria-live="polite"
                    data-testid="connections-announcement"
                  >
                    {announcement()}
                  </p>
                </div>
              </Show>
              <Show when={snap().dirty}>
                <p
                  class="shell-overlay__hint"
                  data-testid="connections-dirty-indicator"
                >
                  Unsaved changes — Save changes or Cancel.
                </p>
              </Show>
              <Show when={snap().editingId != null}>
                <p
                  class="shell-overlay__hint"
                  data-testid="connections-detail-edit-note"
                >
                  The address of a saved connection changes through Edit; the
                  name and startup choice save here.
                </p>
              </Show>
            </header>

            <form
              class="connections-form"
              data-testid="connections-form"
              onSubmit={(e) => {
                e.preventDefault();
                onSave();
              }}
            >
              <label class="shell-overlay__hint" for="connections-nickname">
                Nickname
              </label>
              <input
                id="connections-nickname"
                ref={nicknameInputRef}
                class="shell-overlay__filter"
                type="text"
                data-testid="connections-nickname"
                value={form().nickname}
                disabled={busy()}
                onInput={(e) => {
                  controller.setForm({ nickname: e.currentTarget.value });
                  bumpForm();
                }}
              />
              <label class="shell-overlay__hint" for="connections-host">
                Host
              </label>
              <input
                id="connections-host"
                class="shell-overlay__filter"
                type="text"
                data-testid="connections-host"
                value={form().host}
                readonly={!canEditAddress()}
                disabled={busy()}
                onInput={(e) => {
                  if (!canEditAddress()) return;
                  controller.setForm({ host: e.currentTarget.value });
                  bumpForm();
                }}
              />
              <label class="shell-overlay__hint" for="connections-port">
                Port
              </label>
              <input
                id="connections-port"
                class="shell-overlay__filter"
                type="number"
                min="1"
                data-testid="connections-port"
                value={form().port}
                readonly={!canEditAddress()}
                disabled={busy()}
                onInput={(e) => {
                  if (!canEditAddress()) return;
                  const n = Number.parseInt(e.currentTarget.value, 10);
                  if (!Number.isFinite(n) || n <= 0) return;
                  controller.setForm({ port: n });
                  bumpForm();
                }}
              />
              <label class="shell-overlay__hint" for="connections-username">
                Username
              </label>
              <input
                id="connections-username"
                class="shell-overlay__filter"
                type="text"
                data-testid="connections-username"
                value={form().username}
                readonly={!canEditAddress()}
                disabled={busy()}
                onInput={(e) => {
                  if (!canEditAddress()) return;
                  controller.setForm({ username: e.currentTarget.value });
                  bumpForm();
                }}
              />
              <label class="shell-overlay__hint" for="connections-remote-root">
                Remote root
              </label>
              <input
                id="connections-remote-root"
                class="shell-overlay__filter"
                type="text"
                data-testid="connections-remote-root"
                value={form().remote_root}
                readonly={!canEditAddress()}
                disabled={busy()}
                onInput={(e) => {
                  if (!canEditAddress()) return;
                  controller.setForm({ remote_root: e.currentTarget.value });
                  bumpForm();
                }}
              />
              <label class="connections-form__check" for="connections-auto-reconnect">
                <input
                  id="connections-auto-reconnect"
                  type="checkbox"
                  data-testid="connections-auto-reconnect"
                  checked={form().auto_reconnect}
                  disabled={busy()}
                  onChange={(e) => {
                    controller.setForm({ auto_reconnect: e.currentTarget.checked });
                    bumpForm();
                  }}
                />
                Auto-reconnect
              </label>
              {/* No persisted password field — secrets stay keychain-only. */}
              <div class="shell-overlay__actions">
                <Show when={snap().editingId != null}>
                  <button
                    type="button"
                    class="shell-overlay__btn"
                    data-testid="connections-form-cancel"
                    disabled={busy()}
                    onClick={() => onCancel()}
                  >
                    Cancel
                  </button>
                </Show>
                <button
                  type="button"
                  class="shell-overlay__btn"
                  data-testid="connections-new"
                  disabled={busy()}
                  onClick={() => onAddLocation()}
                >
                  Add
                </button>
                <button
                  type="submit"
                  class="shell-overlay__btn shell-overlay__btn--primary"
                  data-testid="connections-save"
                  disabled={
                    busy() ||
                    form().nickname === "" ||
                    form().host === "" ||
                    form().username === ""
                  }
                >
                  {snap().editingId == null ? "Create" : "Save changes"}
                </button>
              </div>
            </form>
              </>}>
                <Show when={detail()} fallback={<Show when={!snap().loading}>
                  <h2>No saved locations</h2>
                  <button type="button" class="net-primary" onClick={onAddLocation}><NetworkIcon name="plus" /> Connect…</button>
                </Show>}>
                  {item => <div class="net-detail">
                    <div class="net-detail-title"><h2>{item().nickname}</h2>
                      <span class="net-state" data-connected={item().connected} data-testid="connections-detail-connected">
                        <Show when={item().connected}><NetworkIcon name="ok" /></Show>
                        {item().connected ? "Connected" : "Not connected"}
                      </span>
                    </div>
                    <button class="net-address" type="button" data-testid="connections-copy-address"
                      title="Copy address" onClick={() => void copyDetails()}>{connectionAddress(item())}</button>
                    <div class="net-buttons">
                      <button type="button" class="net-primary" data-testid={`connections-connect-${item().nickname}`}
                        disabled={busy()} onClick={() => openLocation(item())}>{item().connected ? "Open" : startupConnectLabel(item(), startupFailureFor(item()))}</button>
                      <button type="button" class="shell-overlay__btn" data-testid="connections-detail-edit"
                        disabled={busy()} onClick={onEditAddress}><NetworkIcon name="edit" /> Edit location</button>
                    </div>
                    <Show when={startupFailureFor(item())}>{message =>
                      <p role="alert" class="shell-overlay__error">{message()}</p>}
                    </Show>
                    <div role="status">{announcement()}</div>
                    <div class="net-rule"><strong>Sign-in</strong>
                      <p data-testid="connections-detail-credential">{item().kind === "smb"
                        ? navigator.platform.startsWith("Win") ? "Managed by Windows" : "Managed by your operating system"
                        : showsCredentialBadge(item()) ? "Remembered on this device" : item().connected
                          ? "Signed in for this session" : "Ask when connecting"}</p>
                      <label><input type="checkbox" checked={item().auto_reconnect} disabled={busy()}
                        data-testid="connections-auto-reconnect" onChange={event => changeStartup(item(), event.currentTarget.checked)} />
                        Connect when Quickthorn starts</label>
                    </div>
                    <Show when={item().connected}>
                      <div class="net-rule">
                        <button class="net-link" type="button" disabled={busy()} data-testid={`connections-disconnect-${item().nickname}`}
                          onClick={() => onRequestDisconnect(item())}>Disconnect</button>
                        <p>Ends this connection and keeps your shortcut.</p>
                      </div>
                    </Show>
                    <div class="net-rule">
                      <button type="button" class="net-link net-danger" disabled={busy()} data-testid={`connections-delete-${item().nickname}`}
                        onClick={() => onRequestForget(item().id)}>Forget shortcut…</button>
                      <p>Removes it from Locations. Files stay on the server.</p>
                    </div>
                  </div>}
                </Show>
              </Show>
          </div>
        </div>

        <Show when={snap().loading}>
          <p class="shell-overlay__hint" data-testid="connections-loading">
            Loading…
          </p>
        </Show>
      </div>

      <Show when={!props.pane}><div class="shell-overlay__actions">
        <button
          type="button"
          class="shell-overlay__btn"
          data-testid="connections-close"
          onClick={() => requestClose()}
        >
          Close
        </button>
      </div></Show>
      <Show when={props.pane}>{side => <NetworkFooter side={side()} />}</Show>
    </dialog>
  );
}
