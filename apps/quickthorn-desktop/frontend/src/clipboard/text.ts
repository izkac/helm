import { invoke } from "@tauri-apps/api/core";
import type { ClipboardSettings } from "../generated/api";

/** Copy text through the desktop, so the clipboard privacy settings cover it. */
export function writeClipboardText(text: string): Promise<void> {
  return invoke("clipboard_write_text", { text });
}

/** Whether copies need the desktop's help to be cleared later or left out of history. */
export function clipboardPrivacyActive(settings: ClipboardSettings | undefined): boolean {
  return (settings?.clear_after ?? "off") !== "off" || (settings?.skip_history ?? false);
}

/** The text a copy would take, or "" when the browser should decide. */
function selectedText(): string {
  const field = document.activeElement;
  if (field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement) {
    // Browsers refuse to copy a password; reading it here would get around that.
    if (field.type === "password") return "";
    return field.value.slice(field.selectionStart ?? 0, field.selectionEnd ?? 0);
  }
  return document.getSelection()?.toString() ?? "";
}

/**
 * Text selected by hand (in a preview, a text field) is copied by the browser,
 * which knows nothing of the privacy settings. While one is on, take the copy
 * over; otherwise leave the browser alone.
 */
export function guardSelectionCopy(
  active: () => boolean,
  failed: (error: unknown) => void,
  write: (text: string) => Promise<void> = writeClipboardText,
): () => void {
  const take = (event: ClipboardEvent) => {
    if (event.defaultPrevented || !active()) return;
    const text = selectedText();
    if (text === "") return;
    event.preventDefault();
    // Keeps the field's own undo, unlike assigning a new value.
    if (event.type === "cut") document.execCommand("delete");
    write(text).catch(failed);
  };
  document.addEventListener("copy", take);
  document.addEventListener("cut", take);
  return () => {
    document.removeEventListener("copy", take);
    document.removeEventListener("cut", take);
  };
}
