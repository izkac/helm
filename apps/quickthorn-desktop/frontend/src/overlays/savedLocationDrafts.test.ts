/**
 * Task 5.6 — every saved Add/Edit entry point hands the shared editor its own
 * draft. The drafts carry non-secret values only, and an SMB edit keeps the
 * exact saved nickname so changing a share updates that record instead of
 * forking a second one.
 */
import { describe, expect, it } from "vitest";

import type { ConnectionInfo } from "../generated/api";
import { addLocationDraft, editLocationDraft } from "./savedLocationDrafts";

const smb: ConnectionInfo = {
  auto_reconnect: true,
  availability: "Unknown",
  connected: false,
  credential_present: false,
  host: "atheneum.local.",
  id: "c-fixture-team",
  kind: "smb",
  location_id: "loc:smb:team",
  nickname: "Team shortcut",
  port: 0,
  remote_root: null,
  share: "Team",
  username: "",
};

const sftp: ConnectionInfo = {
  auto_reconnect: false,
  availability: "Unknown",
  connected: false,
  credential_present: true,
  host: "archive.example",
  id: "c-fixture-archive",
  kind: "sftp",
  location_id: "loc:sftp:archive",
  nickname: "Archive",
  port: 2222,
  remote_root: "/srv/data",
  share: null,
  username: "alice",
};

describe("Add through the shared editor", () => {
  it("starts from a fresh, secret-free SFTP draft", () => {
    const draft = addLocationDraft();

    expect(draft).toEqual({
      auto_reconnect: false,
      host: "",
      nickname: "",
      port: 22,
      remote_root: "/",
      type: "sftp",
      username: "",
    });
    expect(JSON.stringify(draft)).not.toMatch(/password|secret|credential/i);
  });
});

describe("Edit through the shared editor", () => {
  it("addresses the stable record id for an SMB record so it updates in place", () => {
    const draft = editLocationDraft(smb);

    expect(draft).toEqual({
      type: "smb",
      intent: "edit",
      savedId: "c-fixture-team",
      savedNickname: "Team shortcut",
      nickname: "Team shortcut",
      host: "atheneum.local.",
      share: "Team",
      auto_reconnect: true,
    });
    // Identity is the record id, not the endpoint: a record aliasing the same
    // server must not be rewritten as another one.
    expect(draft.type === "smb" && draft.savedId).not.toBe(smb.location_id);
    expect(draft.type === "smb" && draft.savedId).toBe(smb.id);
  });

  it("addresses the stable record id for an SFTP record too", () => {
    const draft = editLocationDraft(sftp);

    expect(draft).toEqual({
      type: "sftp",
      intent: "edit",
      savedId: "c-fixture-archive",
      savedNickname: "Archive",
      nickname: "Archive",
      host: "archive.example",
      port: 2222,
      username: "alice",
      remote_root: "/srv/data",
      auto_reconnect: false,
      // A record with no recorded method signs in with a password.
      auth: "password",
    });
  });

  it("carries no secret and no endpoint identity into the draft", () => {
    const draft = editLocationDraft(smb);
    expect(JSON.stringify(draft)).not.toMatch(/password|credential/);
  });
});
