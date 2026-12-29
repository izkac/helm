import { displayPath } from "../nativePath";
import { Show } from "solid-js";
import type { DynamicTargetObservation } from "../generated/api";
import { detailDestination, dynamicError, dynamicErrorText, type DynamicDetail } from "./dynamicTarget";
import { DynamicTemplate } from "./DynamicTemplate";

export function DynamicTargetDetail(props: {
  dynamic: DynamicTargetObservation; detail?: DynamicDetail; binding?: string | null;
  onShow: () => void; onCancel: () => void; onEdit?: () => void;
  onCreate?: () => void;
}) {
  const destination = () => detailDestination(props.detail);
  const error = () => props.detail?.error;
  const cause = () => dynamicError(error());
  const editable = () => ["invalid_template", "local_only_token", "undefined_variable", "empty_variable", "environment_value_too_long", "unavailable_known_folder", "invalid_resolved_path"].includes(cause()?.kind ?? "");
  return <section class="favorites-picker__detail" aria-label="Dynamic target details" aria-live="polite">
    <p class="favorites-picker__path"><DynamicTemplate template={props.dynamic.template} /> <span class="favorites-picker__dynamic">Dynamic</span></p>
    <Show when={destination()}>{resolved => <p class="favorites-picker__full-path" tabIndex={0}>{displayPath(resolved().path)}</p>}</Show>
    <Show when={props.detail?.resolving}><p role="status">Resolving target… {props.detail?.resolution?.progress === "slow" ? "slow" : props.detail?.resolution?.progress === "stalled" ? "stalled — still waiting" : ""}
      <button type="button" class="favorites-picker__link" onClick={props.onCancel}>Cancel resolution</button></p></Show>
    <Show when={error()}>{failure => <p class="shell-overlay__error" role="alert">{dynamicErrorText(failure())}
      <Show when={editable() && props.onEdit}><button type="button" class="favorites-picker__link" onClick={props.onEdit}>Edit favorite…</button></Show>
      <Show when={cause()?.kind === "missing_folder" && props.onCreate}><button type="button" class="favorites-picker__link" onClick={props.onCreate}>Create folder…</button></Show>
      <button type="button" class="favorites-picker__link" onClick={props.onShow}>Retry</button>
    </p>}</Show>
    <Show when={!props.detail?.resolving && !error() && props.dynamic.class === "file_system"}>
      <button type="button" class="shell-overlay__btn" onClick={props.onShow}>Show target<Show when={props.binding}>{binding => <> <kbd>{binding()}</kbd></>}</Show></button>
    </Show>
    <Show when={!props.detail && props.dynamic.class === "no_io"}><p class="favorites-picker__status">Select this favorite to preview its target.</p></Show>
  </section>;
}
