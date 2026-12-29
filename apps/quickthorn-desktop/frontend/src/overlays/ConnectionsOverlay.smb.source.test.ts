import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const component = readFileSync(
  new URL("./ConnectionsOverlay.tsx", import.meta.url),
  "utf8",
);

describe("ConnectionsOverlay SMB row chrome", () => {
  it("renders kind-specific subtitle and hides the Quickthorn credential badge for SMB", () => {
    expect(component).toContain("connectionRowSubtitle(entry)");
    expect(component).not.toContain(
      "{entry.kind} · {entry.username}@{entry.host}:{entry.port}",
    );
    expect(component).toContain("showsCredentialBadge(entry)");
    expect(component).not.toContain("Show when={entry.credential_present}");
  });
});

it("offers Disconnect for connected SMB rows separately from an id-addressed Forget", () => {
  expect(component).toContain('<Show when={entry.connected}>');
  expect(component).not.toContain('entry.connected && entry.kind !== "smb"');
  // The row action asks first; the confirmed step dispatches the exact mount.
  expect(component).toContain("onRequestDisconnect(entry)");
  expect(component).toContain("onConfirmDisconnect()");
  expect(component).toContain("onDisconnect(pending.nickname)");
  // Task 5.5: Forget is addressed by the stable record id, so a rename between
  // the click and the confirmation cannot target the wrong record.
  expect(component).toContain("onRequestForget(entry.id)");
  expect(component).not.toContain("controller.setDeleteConfirm(entry.nickname)");
});
