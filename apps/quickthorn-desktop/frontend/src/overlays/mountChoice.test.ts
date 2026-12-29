/**
 * Exact mount choice (workspace-network-browser task 5.3, N19).
 *
 * Core refuses an ambiguous open with `ApiErrorKind::AmbiguousMount` and names
 * every candidate. This is the frontend half: turn that refusal into a
 * meaningful question, and act on exactly the mount the user picked.
 */
import { describe, expect, it } from "vitest";

import { CoreCommandGateway } from "../coreCommandGateway";
import { CoreError } from "../coreError";
import type { ApiError, CatalogueMount, Command } from "../generated/api";
import {
  ambiguousMountCandidates,
  createMountChoice,
  mountChoiceOptions,
} from "./mountChoice";

const session: CatalogueMount = {
  label: "Multimedia · Desktop session",
  location_id: "loc:smb:session",
  root: "/run/user/1000/gvfs/smb-share:server=atheneum.local,share=multimedia",
  disconnect_supported: true,
  disconnect_reason: null,
};
const system: CatalogueMount = {
  label: "Multimedia · System mount",
  location_id: "loc:smb:system",
  root: "/mnt/media",
  disconnect_supported: false,
  disconnect_reason: "Disconnect managed by system",
};

describe("mount choice options", () => {
  it("leads with the mount's meaningful label and keeps the raw root as its detail", () => {
    const options = mountChoiceOptions([session, system]);

    expect(options.map((option) => option.label)).toEqual([
      "Multimedia · Desktop session",
      "Multimedia · System mount",
    ]);
    expect(options.map((option) => option.detail)).toEqual([
      "/run/user/1000/gvfs/smb-share:server=atheneum.local,share=multimedia",
      "/mnt/media",
    ]);
    // The opaque location id may identify the option, but never label it.
    expect(options.map((option) => option.id)).toEqual(["loc:smb:session", "loc:smb:system"]);
    for (const option of options) expect(option.label).not.toBe(option.id);
  });

  it("reports each mount's real disconnect capability and the platform's reason", () => {
    const [desktop, managed] = mountChoiceOptions([session, system]);
    expect(desktop?.disconnectSupported).toBe(true);
    expect(desktop?.disconnectReason).toBeNull();
    expect(managed?.disconnectSupported).toBe(false);
    expect(managed?.disconnectReason).toBe("Disconnect managed by system");
  });

  it("falls back to the location id only when core gave no label at all", () => {
    const [option] = mountChoiceOptions([{ ...session, label: "" }]);
    expect(option?.label).toBe("loc:smb:session");
  });
});

describe("ambiguous mount refusals", () => {
  it("reads the candidates core named on the typed refusal", () => {
    const error = new CoreError({
      kind: { AmbiguousMount: { candidates: [session, system] } },
      reason: "This share is mounted more than once.",
      target: "smb://atheneum.local/multimedia",
      action: "Choose a mount",
    } as ApiError);

    expect(ambiguousMountCandidates(error)).toEqual([session, system]);
  });

  it("returns null for any other failure, so an unrelated error is not swallowed", () => {
    const other = new CoreError({ kind: "UnknownLocation", reason: "gone", target: null, action: null } as ApiError);
    expect(ambiguousMountCandidates(other)).toBeNull();
    expect(ambiguousMountCandidates(new Error("boom"))).toBeNull();
  });
});

describe("acting on exactly the chosen mount", () => {
  function harness() {
    const commands: Command[] = [];
    const gateway = new CoreCommandGateway(async (command) => {
      commands.push(command);
      return null;
    });
    return { commands, choice: createMountChoice({ pane: "right", commandGateway: gateway }) };
  }

  it("opens only the picked mount, in the invoking pane", async () => {
    const seen = harness();
    await seen.choice.open(system);

    expect(seen.commands).toEqual([
      { Execute: { id: "locations.open", args: { id: "loc:smb:system", pane: "right" } } },
    ]);
  });
});
