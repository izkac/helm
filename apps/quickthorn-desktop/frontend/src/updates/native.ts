import { invoke } from "@tauri-apps/api/core";

/** One answer from `quickthorn_core::updates`. */
export interface UpdateStatus {
  current: string;
  latest: string;
  available: boolean;
  url: string;
}

export interface UpdatesNative {
  /** A newer version worth showing. Core applies the setting, the skip and the once-a-day limit. */
  automatic(): Promise<UpdateStatus | null>;
  /** Ask GitHub now, whatever the setting says. */
  check(): Promise<UpdateStatus>;
  skip(version: string): Promise<void>;
  /** Open the release page of `version` in the web browser. */
  openRelease(version: string): Promise<void>;
}

export const updatesNative: UpdatesNative = {
  automatic: () => invoke<UpdateStatus | null>("update_check_automatic"),
  check: () => invoke<UpdateStatus>("update_check"),
  skip: (version) => invoke("update_skip", { version }),
  openRelease: (version) => invoke("update_open_release", { version }),
};
