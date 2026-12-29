import { Show, type JSX } from "solid-js";
import { Portal } from "solid-js/web";
import { Glyph } from "./Glyph";

/** Quick View supplies a toolbar slot. F3 keeps navigation above its document. */
export function ReaderNavigation(props: { slot?: HTMLElement; label: string; children: JSX.Element }) {
  const group = () => <div class="reader-navigation" role="group" aria-label={props.label}>{props.children}</div>;
  return <Show when={props.slot} fallback={group()}>{(slot) => <Portal mount={slot()}>{group()}</Portal>}</Show>;
}

export function StepButton(props: { label: string; previous?: boolean; disabled: boolean; action: () => void }) {
  return <button type="button" class="viewer-overlay__icon-btn" title={props.label} aria-label={props.label}
    disabled={props.disabled} onClick={props.action}>
    <Glyph name="caretRight" class={props.previous ? "reader-glyph reader-glyph--previous" : "reader-glyph"} />
  </button>;
}
