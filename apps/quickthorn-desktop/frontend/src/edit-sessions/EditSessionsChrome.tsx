import { createSignal, onCleanup, onMount, Show } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { onEditSessionsChanged } from "../events";
import type { EditSessionSnapshot } from "../generated/api";
import { EditSessionDialog } from "./EditSessionDialog";
import { EditSessionStatus } from "./EditSessionStatus";
import { loadEditSessions } from "./editSessions";

/** Mount in the status bar so startup recovery and event refresh are always active. */
export function EditSessionsChrome(props: { onInvalidated?: () => void }) {
  const [store, setStore] = createStore<{ sessions: EditSessionSnapshot[] }>({ sessions: [] });
  const [open, setOpen] = createSignal(false);
  const [refreshError, setRefreshError] = createSignal<string>();
  const [listenerError, setListenerError] = createSignal<string>();
  let disposed = false;
  let unlisten: (() => void) | undefined;
  let revision = 0;

  async function refresh() {
    if (disposed) return;
    const request = ++revision;
    try {
      const sessions = await loadEditSessions();
      if (disposed || request !== revision) return;
      setStore("sessions", reconcile(sessions, { key: "id" }));
      setRefreshError(undefined);
    } catch (reason) {
      if (disposed || request !== revision) return;
      setRefreshError(reason instanceof Error ? reason.message : String(reason));
    }
  }

  async function attach() {
    // Listen first so changes during the startup query cannot go unnoticed.
    try {
      const unsubscribe = await onEditSessionsChanged(() => {
        props.onInvalidated?.();
        void refresh();
      });
      if (disposed) unsubscribe();
      else unlisten = unsubscribe;
    } catch (reason) {
      if (!disposed) setListenerError(reason instanceof Error ? reason.message : String(reason));
    }
    await refresh();
  }

  onMount(() => void attach());
  onCleanup(() => {
    disposed = true;
    unlisten?.();
  });

  return (
    <>
      <EditSessionStatus sessions={store.sessions} onOpen={() => { setOpen(true); void refresh(); }} />
      <Show when={refreshError() ?? listenerError()}>
        {error => <span class="statusbar__error" role="status">Edit sessions: {error()}</span>}
      </Show>
      <Show when={open()}>
        <EditSessionDialog sessions={store.sessions} onRefresh={refresh} onClose={() => setOpen(false)} />
      </Show>
    </>
  );
}
