import { createSignal, For, Show } from "solid-js";
import type { ElevationAction, ElevationConsent, ElevationOutcome, ElevationPlan, ElevationReason, ElevationRefusal, FailureElevation, JobError, JobInfo } from "../generated/api";
import { displayPathText } from "../nativePath";
import type { QueueDispatchFn } from "./store";

const reasons: Record<ElevationReason, string> = {
  NotAccessDenied: "Administrator rights would not help here.",
  NotLocal: "Administrator retry is available only on local drives.",
  UnsupportedOperation: "This operation cannot run with administrator rights.",
  PartialEffectPossible: "The operation may already have changed files.",
  LinkOnPath: "A link or mount point is in the path.",
  MultipleHardLinks: "This file has more than one hard link.",
  PlatformUnsupported: "Administrator retry is unavailable on this system. On macOS, use Finder.",
  HelperNotProtected: "This installation cannot ask for administrator rights. Use an administrator-installed copy of Quickthorn.",
  HelperMissing: "This installation is missing the administrator helper.",
  AlreadyElevated: "Quickthorn already has administrator rights.",
  NoInteractiveSession: "No system approval prompt is available.",
  DisabledBySetting: "Administrator retry is turned off in Settings.",
  EvidenceUnavailable: "Quickthorn cannot verify the exact failed step.",
};

// Paths in the review are already native. Quoting also distinguishes a
// literal backslash-n from a newline in a Unix filename.
function reviewPath(path: string): string {
  return JSON.stringify(path).replace(/[\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/g,
    char => "\\u" + char.charCodeAt(0).toString(16).padStart(4, "0"));
}

function describe(action: ElevationAction): string {
  if ("CreateDirectory" in action) return "Create folder " + reviewPath(action.CreateDirectory.destination.path);
  if ("RemoveEmptyDirectory" in action) return "Remove empty folder " + reviewPath(action.RemoveEmptyDirectory.source.path);
  if ("RemoveFile" in action) return "Delete " + reviewPath(action.RemoveFile.source.path);
  if ("SetAttributes" in action) {
    const { source, attributes } = action.SetAttributes;
    const values = Object.entries(attributes).filter(([,v]) => v != null).map(([k,v]) => k + " = " + v);
    return "Change " + reviewPath(source.path) + " (" + values.join(", ") + ")";
  }
  const { source, destination } = "CopyFile" in action ? action.CopyFile : action.Rename;
  return ("CopyFile" in action ? "Copy " : "Rename ") + reviewPath(source.path) + " → " +
    reviewPath(destination.path) + (destination.replace ? " (replace existing file)" : " (no overwrite)");
}

const refusals: Record<ElevationRefusal, string> = {
  Expired: "The request expired.",
  Replay: "This request was already used.",
  DigestMismatch: "The request changed after review.",
  Malformed: "The helper could not verify the request.",
  WrongUser: "The request came from another user.",
  WrongServer: "The helper could not verify who sent the request.",
};

export function outcomeText(value?: ElevationConsent | ElevationOutcome | null): string {
  if (value == null) return "";
  if (typeof value === "string") return value.replace(/([a-z])([A-Z])/g, "$1 $2");
  if ("HelperRefused" in value) return refusals[value.HelperRefused.reason];
  if ("ConsentUnavailable" in value) return "Approval unavailable. " + displayPathText(value.ConsentUnavailable.reason);
  if ("LaunchFailed" in value) return "Could not start the helper. " + displayPathText(value.LaunchFailed.reason);
  if ("Changed" in value) return "Changed since review (" + displayPathText(value.Changed.what) + ")";
  return displayPathText(value.Failed.reason);
}

export function ElevationOffer(props: {
  job: JobInfo;
  item?: number;
  all?: boolean;
  issues?: JobError[];
  facts?: FailureElevation | null;
  dispatch?: QueueDispatchFn;
}) {
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const [review, setReview] = createSignal<ElevationPlan>();
  const [attempt, setAttempt] = createSignal<number>();
  const waiting = () => {
    const id = attempt();
    if (id == null) return false;
    const link = props.all ? props.issues?.find(row => row.elevation?.job === id)?.elevation : props.facts;
    return link?.job !== id || !link.consent;
  };
  const [start, setStart] = createSignal(0);
  async function request(plan?: ElevationPlan, page?: number) {
    if (busy() || !props.dispatch) return;
    setBusy(true);
    setError("");
    try {
      const result = await props.dispatch({ RetryElevated: {
        job: props.job.id, items: props.item == null ? [] : [props.item],
        generation: !props.all && props.item == null ? props.job.generation : null,
        dry_run: !plan || page != null, expect_digest: plan?.digest ?? null, offset: page ?? 0, len: 128,
      }});
      if (result && "ElevationPlan" in result) {
        const next = result.ElevationPlan;
        if (!next.actions.length || (!props.all && next.count !== 1) ||
            (plan && (next.digest !== plan.digest || next.count !== plan.count))) {
          throw new Error("The actions changed. Review the current issues.");
        }
        setStart(page ?? 0);
        setReview(next);
      } else if (result && "ElevatedJob" in result) {
        setReview(undefined);
        setAttempt(result.ElevatedJob);
      } else throw new Error("The action changed. Review the current failure.");
    } catch (e) {
      setReview(undefined);
      setError(e instanceof Error ? e.message : String(e));
    } finally { setBusy(false); }
  }
  const unavailable = () => {
    const eligibility = props.facts?.eligibility;
    return eligibility && eligibility !== "Eligible" ? reasons[eligibility.Ineligible.reason] : "";
  };
  return <>
    <Show when={props.facts?.job}>{id => <p>Job #{id()} · {outcomeText(props.facts?.consent)} · {outcomeText(props.facts?.outcome)}</p>}</Show>
    <Show when={unavailable()}>{text => <p>{text()}</p>}</Show>
    <Show when={waiting()}><p role="status">Waiting for administrator approval</p></Show>
    <Show when={(props.all || props.facts?.eligibility === "Eligible") && props.dispatch && !waiting()}>
      <button type="button" class="conflict-card__btn" data-decision="RetryElevated" data-elevate-all={props.all ? "" : undefined} disabled={busy()} onClick={() => void request()}>
        Retry with administrator rights{props.all ? " (all eligible issues)" : props.item == null ? " (E)" : ""}
      </button>
    </Show>
    <Show when={error()}><p role="alert">{error()}</p></Show>
    <Show when={review()} keyed>{plan =>
      <dialog class="elevation-review" aria-label="Review administrator retry" ref={el => queueMicrotask(() => { if (el.isConnected) el.showModal(); })}
        onCancel={() => setReview(undefined)} onKeyDown={event => event.stopPropagation()}>
        <h2>Retry with administrator rights</h2>
        <p>{plan.count} {plan.count === 1 ? "action" : "actions"}. Quickthorn cannot undo these changes.
          Your system will ask for approval{plan.prompts > 1 ? " " + plan.prompts + " times" : ""}.</p>
        <Show when={plan.ineligible_count}><p>Excluded issues: {plan.ineligible_count}</p></Show>
        <Show when={plan.count > 128}><p>Showing {start()+1}–{start()+plan.actions.length} of {plan.count}</p></Show>
        <ol><For each={plan.actions}>{action => <li><bdi>{describe(action)}</bdi></li>}</For></ol>
        <button type="button" class="conflict-card__btn" disabled={busy()} onClick={() => setReview(undefined)}>Cancel</button>
        <Show when={start() > 0}>
          <button type="button" disabled={busy()} onClick={() => void request(plan, Math.max(0, start()-128))}>Previous</button>
        </Show>
        <Show when={start()+plan.actions.length < plan.count} fallback={
          <button type="button" class="conflict-card__btn" data-approve-elevation disabled={busy()} onClick={() => void request(plan)}>Continue</button>
        }>
          <button type="button" disabled={busy()} onClick={() => void request(plan, start()+plan.actions.length)}>Next</button>
        </Show>
      </dialog>
    }</Show>
  </>;
}
