import { createEffect, createSignal, For, Show } from "solid-js";
import { DeveloperStorage } from "./DeveloperStorage";
import type {
  ManagedSettingsSnapshot,
  ManagedWiringReport,
} from "../generated/api";
import { runWiring } from "./ManagedToolWiring";
import {
  editManagedSettings,
  managedSettingsError,
  setManagedSchedule,
} from "./managedSettings";
import "./managed-settings.css";

type WriteTracker = <A extends unknown[], R>(
  write: (...args: A) => Promise<R>,
) => (...args: A) => Promise<R>;

export function ManagedFoldersSettings(props: {
  snapshot?: ManagedSettingsSnapshot;
  loadError?: string;
  activeFolderPath?: string;
  targetSetting?: { id: string; seq: number };
  onReload: () => unknown;
  onOpenScanMove?: () => void;
  trackWrite: WriteTracker;
}) {
  const [missing, setMissing] = createSignal<Record<string, string>>();
  const [message, setMessage] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [wiring, setWiring] = createSignal<ManagedWiringReport>();
  const [review, setReview] = createSignal<string>();
  const [expanded, setExpanded] = createSignal(false);
  const btn = "shell-overlay__btn";
  const values = () =>
    props.snapshot?.values.filter((v) => v.source.kind !== "default") ?? [];
  const daily = () => !!props.snapshot?.schedule?.installed;
  let details: HTMLDetailsElement | undefined;
  let cancel: HTMLButtonElement | undefined;
  createEffect(() => {
    const target = props.targetSetting;
    if (
      target &&
      props.snapshot &&
      !target.id.startsWith("storage.") &&
      !target.id.startsWith("profiles.") &&
      target.id !== "managed.add-location"
    ) {
      setExpanded(true);
      queueMicrotask(() =>
        (
          Array.from(
            details?.querySelectorAll<HTMLElement>("[data-setting-id]") ?? [],
          ).find((el) => el.dataset.settingId === target.id) ??
          details?.querySelector("summary")
        )?.focus(),
      );
    }
  });
  async function act(work: () => Promise<void>) {
    if (busy()) return;
    setBusy(true);
    setMessage("");
    try {
      await work();
    } catch (e) {
      setMessage(managedSettingsError(e));
    } finally {
      setBusy(false);
    }
  }
  async function forget() {
    const reviewed = missing();
    if (!reviewed) {
      const paths = (
        await editManagedSettings({ action: "remove-missing" }, true)
      ).missingLocations;
      if (!paths || !Object.keys(paths).length) {
        setMessage("No missing locations to remove.");
        return;
      }
      setMissing(paths);
      queueMicrotask(() => cancel?.focus());
      return;
    }
    await props.trackWrite(() =>
      editManagedSettings({ action: "remove-missing", reviewed }, false),
    )();
    setMissing(undefined);
    setMessage(
      "Removed " + Object.keys(reviewed).length + " missing locations.",
    );
    await props.onReload();
  }
  async function retire(id: string) {
    if (review() !== id) {
      if (id !== "daily")
        setWiring(
          await runWiring({ action: "remove", only: [id], dryRun: true }),
        );
      setReview(id);
      return;
    }
    if (id === "daily") {
      await props.trackWrite(() => setManagedSchedule(false))();
      await props.onReload();
    } else {
      const result = await props.trackWrite(() =>
        runWiring({ action: "remove", only: [id] }),
      )();
      setWiring(result);
      setMessage(
        result.items
          .filter((i) => i.id === id)
          .map((i) => i.detail)
          .join(" ") +
          (result.restartNeeded ? " Restart running programs." : ""),
      );
    }
    setReview(undefined);
  }
  return (
    <section class="managed-settings">
      <header class="managed-settings__hero">
        <h3 class="settings-overlay__panel-title">Developer Storage</h3>
        <p class="settings-overlay__panel-copy">
          Keep space free and organize new developer files.
        </p>
      </header>
      <DeveloperStorage targetSetting={props.targetSetting} />
      <Show when={props.loadError}>
        <span role="alert">{props.loadError}</span>
      </Show>
      <Show when={daily() || values().length || expanded() || message()}>
        <details
          ref={details}
          open={expanded()}
          onToggle={(e) => setExpanded(e.currentTarget.open)}
        >
          <summary>
            Previous settings{daily() ? " · Daily check on" : ""}
          </summary>
          <div class="ds-detail">
            <span>
              <Show when={daily()}>
                The daily check can set aside or permanently delete expired data
                according to the saved policies.{" "}
              </Show>
              These settings still apply. Use quickthorn-cli managed config to change
              legacy policies. Review quarantined files in Managed Folders.
            </span>
            <For each={values()}>
              {(v) => (
                <div class="storage-path" data-setting-id={v.key} tabIndex={-1}>
                  <strong>
                    {props.snapshot?.descriptions.find(
                      (d) => d.id === v.descriptionId,
                    )?.label ?? v.key}
                  </strong>
                  {" · "}
                  {String(v.value)}
                  {" · "}
                  {v.key}
                  {" · "}
                  {"path" in v.source ? v.source.path : v.source.kind}
                </div>
              )}
            </For>
            <Show when={!review()}>
              <div class="managed-summary-strip">
                <Show when={daily()}>
                  <button
                    class={btn}
                    disabled={busy()}
                    onClick={() => void act(() => retire("daily"))}
                  >
                    Stop daily check…
                  </button>
                </Show>
                <button
                  type="button"
                  class={btn}
                  disabled={busy()}
                  onClick={() =>
                    void act(async () => {
                      setWiring(await runWiring({ action: "status" }));
                    })
                  }
                >
                  Check old integrations
                </button>
                <button
                  class={btn}
                  disabled={busy()}
                  data-testid="managed-remove-missing"
                  onClick={() => void act(forget)}
                >
                  Review missing folders
                </button>
              </div>
            </Show>
            <For
              each={wiring()?.items.filter(
                (i) =>
                  ["system-temp", "claude-hook"].includes(i.id) ||
                  i.id.startsWith("shell-hook:"),
              )}
            >
              {(i) => (
                <div class="storage-path">
                  {i.label} · {i.detail}
                  <Show when={!review() && ["ok", "stale"].includes(i.state)}>
                    <button
                      class={btn}
                      disabled={busy()}
                      onClick={() => void act(() => retire(i.id))}
                    >
                      Review removal
                    </button>
                  </Show>
                </div>
              )}
            </For>
            <Show when={review()}>
              {(id) => (
                <div>
                  {id() === "daily"
                    ? "Stop daily quarantine and purge? Drive checks continue."
                    : "Remove only " + id() + "? Existing files stay in place."}
                  <button
                    class={btn}
                    disabled={busy()}
                    onClick={() => void act(() => retire(id()))}
                  >
                    Confirm
                  </button>
                  <button class={btn} onClick={() => setReview(undefined)}>
                    Cancel
                  </button>
                </div>
              )}
            </Show>
            <Show when={missing()}>
              {(paths) => (
                <div data-testid="managed-missing-review">
                  <ul>
                    <For each={Object.values(paths())}>
                      {(path) => <li class="storage-path">{path}</li>}
                    </For>
                  </ul>
                  <button
                    ref={cancel}
                    data-testid="managed-missing-cancel"
                    class={btn}
                    onClick={() => setMissing(undefined)}
                  >
                    Cancel
                  </button>
                  <button
                    data-testid="managed-missing-confirm"
                    class={btn}
                    disabled={busy()}
                    onClick={() => void act(forget)}
                  >
                    Forget missing folders
                  </button>
                </div>
              )}
            </Show>
            <span role="status">{message()}</span>
          </div>
        </details>
      </Show>
    </section>
  );
}
