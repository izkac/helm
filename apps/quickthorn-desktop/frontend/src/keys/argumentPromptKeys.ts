import { trapTabFocus } from "../overlays/focusTrap";

export function handleArgumentPromptKey(
  event: KeyboardEvent,
  container: HTMLElement | undefined,
  cancel: () => void,
  submit: () => void,
): void {
  event.stopPropagation();
  if (event.isComposing || event.keyCode === 229) return;
  if (trapTabFocus(container, event)) return;
  if (event.key === "Escape") {
    event.preventDefault();
    cancel();
  } else if (event.key === "Enter" && !(event.target instanceof HTMLButtonElement)
    && !(event.target instanceof HTMLElement && event.target.tagName === "SUMMARY")) {
    event.preventDefault();
    submit();
  }
}
