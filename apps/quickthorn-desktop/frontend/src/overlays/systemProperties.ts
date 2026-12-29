import { invoke } from "@tauri-apps/api/core";

/**
 * Hand exact OS paths to the operating system's Properties dialog.
 *
 * Fire-and-forget: resolving means the platform accepted the request, never
 * that a window is on screen. Rejects with the shell's
 * `PropertiesHandoffError` (`{ kind, message }`), which the Properties router
 * turns into the reason shown beside Quickthorn's own dialog.
 */
export function showSystemProperties(paths: string[]): Promise<void> {
  return invoke("show_system_properties", { paths });
}
