/**
 * Saved-record Add/Edit handoff into the one shared editor (task 5.6).
 *
 * The toolbar/menu, the palette, startup and discovered prefill already open
 * `AddNetworkLocationOverlay`; these builders let the saved manager do the same
 * instead of growing a second address form. Drafts carry non-secret values
 * only. An edit draft carries the record's **stable id**, so the editor's Save
 * dispatches `connections.update { id, … }` and can never fork a second record
 * by nickname (group-5 review RG-3).
 */
import type { ConnectionInfo } from "../generated/api";
import {
  defaultSftpNetworkLocationDraft,
  type NetworkLocationDraft,
} from "./addNetworkLocation";

/** Add opens the shared editor on a fresh, secret-free draft. */
export function addLocationDraft(): NetworkLocationDraft {
  return defaultSftpNetworkLocationDraft();
}

/**
 * Edit opens the shared editor on the saved record's own non-secret values.
 *
 * Both protocols address the stable record id: changing an endpoint updates
 * that record instead of creating or upserting another one, and the saved label
 * survives an address replacement.
 */
export function editLocationDraft(
  connection: ConnectionInfo,
): NetworkLocationDraft {
  if (connection.kind === "smb") {
    return {
      type: "smb",
      intent: "edit",
      savedId: connection.id,
      savedNickname: connection.nickname,
      nickname: connection.nickname,
      host: connection.host,
      share: connection.share ?? "",
      auto_reconnect: connection.auto_reconnect,
    };
  }
  return {
    type: connection.kind,
    ...transportDraft(connection),
    intent: "edit",
    savedId: connection.id,
    savedNickname: connection.nickname,
    nickname: connection.nickname,
    host: connection.host,
    port: connection.port,
    username: connection.username,
    remote_root: connection.remote_root ?? "/",
    auto_reconnect: connection.auto_reconnect,
    auth: connection.auth ?? "password",
    ...(connection.key_file ? { key_file: connection.key_file } : {}),
  };
}

/** Keep retry and favorite drafts on the exact transport that initiated them. */
export function transportDraft(source: Pick<ConnectionInfo, "kind" | "tls_mode" | "unencrypted" | "bearer">) {
  if (source.kind === "sftp" || source.kind === "smb") return {};
  return {
    unencrypted: source.kind === "ftp" || !!source.unencrypted,
    bearer: !!source.bearer,
    ...(source.tls_mode === "implicit" ? { tls_mode: "implicit" as const } : {}),
  };
}
