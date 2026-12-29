import { displayPath } from "../nativePath";
import { For, Show } from "solid-js";
import type { FavoriteSideDraft, DraftTargetDetail } from "./favoritesManager";
import { detailDestination, dynamicError, dynamicErrorText } from "./dynamicTarget";
import { DynamicTemplate } from "./DynamicTemplate";

/** Convert a core UTF-8 byte boundary to the DOM's UTF-16 position. No syntax interpretation. */
export function utf16Position(text: string, byteOffset: number): number | null {
  let bytes = 0, units = 0;
  for (const point of text) {
    if (bytes === byteOffset) return units;
    bytes += new TextEncoder().encode(point).length; units += point.length;
    if (bytes > byteOffset) return null;
  }
  return bytes === byteOffset ? units : null;
}

export function DynamicDraftDetail(props: {
  prefix: string; side: FavoriteSideDraft; detail?: DraftTargetDetail;
  patch: (patch: Partial<FavoriteSideDraft>) => void; onShow: () => void; onCancel: () => void;
}) {
  const detail = () => props.detail?.detail;
  const resolution = () => detail()?.resolution;
  const cause = () => dynamicError(detail()?.error);
  const positioned = () => { const error = cause(); return error && "offset" in error ? error : null; };
  const positionContext = () => {
    const error = positioned();
    return error ? ` · UTF-8 byte ${error.offset}${error.record_id ? ` · Record ${error.record_id}` : ""}${error.kind === "invalid_template" ? ` · ${error.problem}${error.suggestion ? ` · Suggestion: ${error.suggestion}` : ""}` : ` · Token: ${error.token}`}` : "";
  };
  const input = () => document.getElementById(props.prefix + (props.side.targetKind === "path" ? "-path" : "-relative-path")) as HTMLInputElement | null;
  function locate() {
    const field = input(), error = positioned();
    if (!field || !error) return;
    const position = utf16Position(field.value, error.offset);
    if (position === null) return;
    field.focus(); field.setSelectionRange(position, position + ([...field.value.slice(position)][0]?.length ?? 0));
  }
  return <section class="favorites-manager__dynamic" aria-label="Dynamic draft preview" aria-live="polite">
    <div class="favorites-manager__edit-actions">
      <button type="button" class="favorites-picker__link" aria-pressed={props.side.nativeVariables === "literal"} onClick={() => props.patch({ nativeVariables: "literal" })}>Keep native forms literal</button>
      <button type="button" class="favorites-picker__link" aria-pressed={(props.side.nativeVariables ?? "convert") === "convert"} onClick={() => props.patch({ nativeVariables: "convert" })}>Convert native forms</button>
    </div>
    <Show when={resolution()?.canonical_template != null}><p>Canonical template: <DynamicTemplate template={resolution()!.canonical_template!} /></p></Show>
    <Show when={detailDestination(detail())}>{destination => <p>Target: {displayPath(destination().path)}</p>}</Show>
    <Show when={detail()?.resolving}><p role="status">Resolving preview… {resolution()?.progress === "slow" ? "slow" : resolution()?.progress === "stalled" ? "stalled — still waiting" : ""}
      <button type="button" class="favorites-picker__link" onClick={props.onCancel}>Cancel preview</button></p></Show>
    <For each={resolution()?.warnings ?? []}>{warning => <p role="status">Variable {warning.name} is undefined on this machine. This warning does not block Save.</p>}</For>
    <Show when={cause()?.kind !== "needs_resolution" ? detail()?.error : undefined}>{failure => <p id={props.prefix + "-dynamic-error"} class="shell-overlay__error" role="alert">{dynamicErrorText(failure())}
      <Show when={positioned()}><>{positionContext()}
        <button type="button" class="favorites-picker__link" onClick={locate}>Show error position</button></></Show>
    </p>}</Show>
    <Show when={resolution()?.class === "file_system" && !detail()?.resolving}><button type="button" class="shell-overlay__btn" onClick={props.onShow}>Show target</button></Show>
    <Show when={cause()?.kind === "cancelled" && resolution()?.class !== "file_system"}><button type="button" class="shell-overlay__btn" onClick={props.onShow}>Retry preview</button></Show>
    <details class="favorites-manager__help"><summary>Dynamic token help</summary>
      <p>Tokens are lowercase and case-sensitive. Dates: {"{yyyy}, {mm}, {dd}, {yyyy-mm}, {yyyy-mm-dd}"}. They use one local calendar date.</p>
      <p>Local bases: {"{home}, {desktop}, {documents}, {downloads}, {repo}"}. At most one base, occupying the whole first segment. Start a local template with a base, {"{env:NAME}"}, or an absolute path.</p>
      <p>{"{env:NAME}"} and date tokens may appear within other segments. Environment names are 1–128 UTF-8 bytes; no =, braces, separators or control characters. Native input converts in core by default: %NAME% on Windows, $NAME and ${"{NAME}"} on POSIX. Keep literal preserves the entered spelling.</p>
      <p>{"{newest:PATTERN}"} occupies the whole last segment, at most once. Patterns are 1–255 UTF-8 bytes, with no separators or braces. * and ? match whole names, ignoring case; hidden children are skipped unless the pattern starts with a dot. {"{repo}"} and newest require explicit Show target.</p>
      <p>{"{{ and }}"} represent literal braces. No relative local templates or literal . or .. segments. At most 4,096 UTF-8 bytes and 32 tokens.</p>
      <p>Newest scans at most 100,000 entries in one parent listing; repo checks at most 64 ancestor levels. Environment values are limited to 32,767 native storage bytes and the resolved path to 32,768. Substituted traversal is refused; no shell or recursive variable expansion runs.</p>
      <p>Saved connections accept only dates and literal text with / separators. Core removes one leading / from remote input and shows the relative canonical template before Save. No base, environment, repo or newest tokens, backslashes, empty interior segments, trailing slash, URI, drive, UNC or traversal. Empty means the connection root. @ aliases are never expanded in a template.</p>
    </details>
  </section>;
}
