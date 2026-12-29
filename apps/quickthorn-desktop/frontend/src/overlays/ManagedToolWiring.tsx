import { createSignal, For, onMount, Show } from "solid-js";
import { query } from "../api";
import type { ManagedWiringItem, ManagedWiringReport, ManagedWiringRequest, ManagedWiringState } from "../generated/api";
import { displayPath } from "../nativePath";
import { Glyph } from "./Glyph";
import { managedSettingsError } from "./managedSettings";

const STATE_LABEL: Record<ManagedWiringState, string> = {
  ok: "OK",
  missing: "Missing",
  stale: "Out of date",
  conflict: "Needs attention",
  unsupported: "Not available",
  off: "Off",
};

export const wiringStateLabel = (state: ManagedWiringState) => STATE_LABEL[state];

export const SYSTEM_TEMP_WARNING =
  "Every program then writes its temp files to the managed folder. If that drive is missing when you sign in, programs cannot write temp files.";

/** Ask Quickthorn to check, repair or remove the tool wiring. */
export async function runWiring(request: ManagedWiringRequest): Promise<ManagedWiringReport> {
  const reply = await query({ ManagedWiring: { request } });
  if (!reply || typeof reply !== "object" || !("ManagedWiring" in reply)) {
    throw new Error("Quickthorn did not return tool wiring status.");
  }
  return reply.ManagedWiring;
}

/** "Missing → OK" for an item a repair or remove changes. */
function wiringChange(item: ManagedWiringItem): string {
  const after = wiringStateLabel(item.state);
  return item.previous && item.previous !== item.state ? `${wiringStateLabel(item.previous)} → ${after}` : after;
}

function WiringRow(props: { item: ManagedWiringItem; change?: boolean }) {
  return (
    <li class="managed-wiring__item" data-testid={`managed-wiring-item-${props.item.id}`}>
      <span class="managed-pill" classList={{ "managed-pill--detected": props.item.state === "ok" }}>
        {props.change ? wiringChange(props.item) : wiringStateLabel(props.item.state)}
      </span>
      <div class="managed-wiring__text">
        <span class="managed-wiring__label">{props.item.label}</span>
        <span class="managed-control__help">{props.item.detail}</span>
        <Show when={props.item.target}>
          {target => <span class="managed-wiring__target">{displayPath(target())}</span>}
        </Show>
        <Show when={props.item.fix}>{fix => <span class="managed-control__help">Fix: {fix()}</span>}</Show>
      </div>
    </li>
  );
}

/** Settings card: what Quickthorn wired so tools and agents write to managed folders. */
export function ManagedToolWiring() {
  const [report, setReport] = createSignal<ManagedWiringReport>();
  const [preview, setPreview] = createSignal<ManagedWiringReport>();
  // Unknown until a status report arrives; a repair then keeps the saved choice.
  const [systemTemp, setSystemTemp] = createSignal<boolean>();
  const [planned, setPlanned] = createSignal<ManagedWiringRequest>();
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const [notice, setNotice] = createSignal("");

  async function run(request: ManagedWiringRequest, done: (result: ManagedWiringReport) => void) {
    if (busy()) return;
    setBusy(true);
    setError("");
    setNotice("");
    try {
      done(await runWiring(request));
    } catch (failure) {
      setError(managedSettingsError(failure));
    } finally {
      setBusy(false);
    }
  }

  const check = () =>
    run({ action: "status" }, result => {
      setReport(result);
      setSystemTemp(result.systemTemp);
    });

  const ask = (action: "repair" | "remove") => {
    const temp = systemTemp();
    const request: ManagedWiringRequest =
      action === "repair" && temp !== undefined ? { action, systemTemp: temp } : { action };
    setPlanned(request);
    return run({ ...request, dryRun: true }, setPreview);
  };

  const apply = () => {
    // The same request as the previewed dry run.
    const request = planned();
    if (!preview() || !request) return;
    void run({ ...request, dryRun: false }, result => {
      setReport(result);
      setSystemTemp(result.systemTemp);
      setPreview(undefined);
      setNotice(result.action === "remove" ? "Tool wiring removed." : "Tool wiring repaired.");
    });
  };

  onMount(() => void check());

  return (
    <section class="managed-section" data-testid="managed-tool-wiring-card">
      <div class="managed-section__head">
        <h4 class="managed-section__title">Tool wiring</h4>
      </div>
      <p class="managed-section__copy">
        Points tool caches, terminals and coding agents (Claude Code, T3 Code and others) at the managed folders, so
        what they write lands here. Repair puts back anything that is missing or out of date.
      </p>
      <div class="managed-card">
        <div class="managed-settings__control">
          <label class="managed-wiring__option">
            <input
              type="checkbox"
              data-testid="managed-wiring-system-temp"
              checked={systemTemp() ?? false}
              disabled={busy() || !!preview()}
              onChange={event => setSystemTemp(event.currentTarget.checked)}
            />
            <span>Also use the managed temp folder for every program (TEMP and TMP)</span>
          </label>
          <Show when={systemTemp()}>
            <p class="managed-control__help managed-wiring__warning">{SYSTEM_TEMP_WARNING}</p>
          </Show>
          <div class="managed-settings__actions">
            <button type="button" class="shell-overlay__btn" data-testid="managed-wiring-check" disabled={busy() || !!preview()} onClick={() => void check()}>
              Check again
            </button>
            <button type="button" class="shell-overlay__btn shell-overlay__btn--primary" data-testid="managed-wiring-repair" disabled={busy() || !!preview()} onClick={() => void ask("repair")}>
              Repair wiring
            </button>
            <button type="button" class="shell-overlay__btn" data-testid="managed-wiring-remove" disabled={busy() || !!preview()} onClick={() => void ask("remove")}>
              Remove all wiring
            </button>
          </div>

          <Show when={error()}>
            <p class="managed-control__error" role="alert">
              <Glyph name="warning" class="managed-control__error-icon" />
              <span>{error()}</span>
            </p>
          </Show>
          <Show when={notice()}>
            <p class="managed-control__help" role="status">{notice()}</p>
          </Show>

          <Show when={preview()}>
            {shown => {
              const changes = () => shown().items.filter(item => item.changed);
              return (
                <div class="managed-wiring__preview" data-testid="managed-wiring-preview">
                  <p class="managed-control__help">
                    {shown().action === "remove"
                      ? "Removing gives back the values that were there before Quickthorn. Values you changed yourself stay."
                      : "Repair will make these changes:"}
                  </p>
                  <Show when={changes().length > 0} fallback={<p class="managed-control__help">Nothing to change.</p>}>
                    <ul class="managed-wiring__list">
                      <For each={changes()}>{item => <WiringRow item={item} change />}</For>
                    </ul>
                  </Show>
                  <div class="managed-settings__actions">
                    <button type="button" class="shell-overlay__btn" data-testid="managed-wiring-cancel" disabled={busy()} onClick={() => setPreview(undefined)}>
                      Cancel
                    </button>
                    <button
                      type="button"
                      class="shell-overlay__btn shell-overlay__btn--primary"
                      data-testid="managed-wiring-apply"
                      disabled={busy() || changes().length === 0}
                      onClick={apply}
                    >
                      {shown().action === "remove" ? "Remove wiring" : "Apply repair"}
                    </button>
                  </div>
                </div>
              );
            }}
          </Show>

          <Show when={report()}>
            {current => (
              <>
                <ul class="managed-wiring__list" data-testid="managed-wiring-status">
                  <For each={current().items}>{item => <WiringRow item={item} />}</For>
                </ul>
                <Show when={current().restartNeeded}>
                  <p class="managed-control__help" data-testid="managed-wiring-restart">
                    Programs that are already open (for example T3 Code or your terminal) keep the old values; restart
                    them to use the managed folders.
                  </p>
                </Show>
              </>
            )}
          </Show>
        </div>
      </div>
    </section>
  );
}
