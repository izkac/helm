import { invoke } from "@tauri-apps/api/core";
import type { ClipboardNative, NativeRead } from "./controller";
/** File lists always use the native bridge, including native text ownership. */
export const clipboardNative: ClipboardNative = {
  write: (payload,offer) => invoke("clipboard_write", {payload,offer}),
  read: () => invoke<NativeRead>("clipboard_read"),
  finish: (lease,job) => invoke("clipboard_finish", {lease,job}),
  clear: () => invoke("clipboard_clear"),
  reconcile: () => invoke<boolean>("clipboard_reconcile"),
};
