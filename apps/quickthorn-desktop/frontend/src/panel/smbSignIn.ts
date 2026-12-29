import { invoke } from "@tauri-apps/api/core";

export type SmbSignInOutcome = "authenticated" | "handed_off" | "cancelled";

/**
 * Prompt the operating system to sign in to an SMB server (`\\<host>\IPC$` on
 * Windows, or the desktop SMB opener on macOS/Linux). Quickthorn never sees or
 * stores SMB credentials.
 */
export function signInToSmbServer(host: string): Promise<SmbSignInOutcome> {
  return invoke<SmbSignInOutcome>("smb_server_sign_in", { host });
}
