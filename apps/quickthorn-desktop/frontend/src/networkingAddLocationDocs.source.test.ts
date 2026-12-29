import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const doc = (relative: string) =>
  readFileSync(new URL(relative, import.meta.url), "utf8");

describe("add network location documentation", () => {
  it("documents the shipped unified manual and discovered routes", () => {
    const guide = doc("../../../../docs/user-guide.md");
    const plan = doc("../../../../docs/networking-plan.md");

    for (const required of [
      "**Browse network**",
      "and nearby servers together in the current tab",
      "**Server or shared folder**",
      "choose **Windows shares**",
      "Quickthorn waits for your choice",
      "**Save in Locations**",
      "**Save only**",
      "**Connect at startup** is optional",
      "secret in the OS keychain requires separate consent",
      "Passwords are never saved in the connection file",
      "**Forget shortcut**",
      "A changed host key is refused",
      "opening Public\ncannot reuse Storage",
      "unknown endpoint metadata remains openable",
      "macOS can disconnect",
    ]) {
      expect(guide).toContain(required);
    }

    expect(plan).toContain("`AddNetworkLocationOverlay.tsx`");
    expect(plan).toContain("**Save this location**");
    expect(plan).toContain("The connection manager remains the place to edit, connect, disconnect");
    expect(plan).toContain("kernel/privileged mounts require OS tools");
    expect(plan).not.toContain("The connection manager form remains canonical");
    expect(plan).not.toContain("unmounted SMB opens the assisted-mount dialog");
  });
});
