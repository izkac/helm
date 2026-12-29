import { expect, it } from "vitest";
import type { FavoriteFailureCause, FavoriteIdentityUnsupportedReason, HotlistEntry } from "../generated/api";
import { recordedHealthLabel, recordedIdentityLabel } from "./favoriteObservations";

it.each([
  [new Date(2026, 2, 30, 0, 15), "2026-03-29", "yesterday"],
  [new Date(2026, 9, 26, 23, 55), "2026-10-25", "yesterday"],
  [new Date(2024, 2, 1, 0, 5), "2024-02-28", "2 days ago"],
  [new Date(2026, 0, 1), "2025-12-31", "yesterday"],
  [new Date(2026, 10, 14, 0, 1), "2026-11-14", "today"],
  [new Date(100, 0, 1), "0099-12-31", "yesterday"],
])("6.1 recorded days use the local calendar across DST, midnight and year boundaries", (today, day, expected) => {
  expect(recordedHealthLabel({ last_outcome: "success", last_success: day }, today)).toBe(`Opened ${expected}`);
});
it("6.1 the recorded latest outcome decides precedence, including both outcomes on one day", () => {
  const both = { last_success: "2026-11-14", last_failure: "2026-11-14", last_failure_cause: "access_denied" as const };
  const today = new Date(2026, 10, 14);
  expect(recordedHealthLabel({ ...both, last_outcome: "success" }, today)).toBe("Opened today");
  expect(recordedHealthLabel({ ...both, last_outcome: "failure" }, today)).toBe("Couldn't open · Access was denied · today");
  expect(recordedHealthLabel(undefined, today)).toBeNull();
  expect(recordedHealthLabel(null, today)).toBeNull();
  expect(recordedHealthLabel({ last_outcome: "success" }, today)).toBeNull();
});
const causes: Record<FavoriteFailureCause, string> = {
  not_found: "Folder not found", not_a_folder: "Target was not a folder", access_denied: "Access was denied",
  volume_unavailable: "Volume was unavailable", io_error: "Read failed", unsupported_target: "Target was unsupported",
  connection_missing: "Saved connection was missing", unreachable: "Connection was unreachable",
  authentication_failed: "Sign-in failed", host_key_rejected: "Server identity was rejected",
};
it.each(Object.entries(causes))("6.1 recorded failure %s has meaningful past-observation copy", (cause, label) => {
  expect(recordedHealthLabel({ last_outcome: "failure", last_failure: "2026-11-12", last_failure_cause: cause as FavoriteFailureCause }, new Date(2026, 10, 14))).toBe(`Couldn't open · ${label} · 2 days ago`);
});
const reasons: Record<FavoriteIdentityUnsupportedReason, string> = {
  file_system: "file system", network_volume: "network volume", no_volume_key: "stable identity",
  no_reuse_guard: "replaced folder", not_a_folder: "not a folder", access_denied: "denied",
  non_local_route: "non-local route", foreign_platform: "another operating system",
};
it.each(Object.entries(reasons))("6.1 unsupported identity %s explains its reason", (reason, words) => {
  expect(recordedIdentityLabel({ status: "unsupported", reason: reason as FavoriteIdentityUnsupportedReason })).toContain(words);
});
it("6.1 identity applicability distinguishes pairs, dynamic and remote favorites", () => {
  const entry: HotlistEntry = { id: "a", name: "a", path: "/a", target: { kind: "local", segments: [] } };
  expect(recordedIdentityLabel({ status: "not_applicable" }, { ...entry, kind: "pair" })).toContain("pairs");
  expect(recordedIdentityLabel({ status: "not_applicable" }, { ...entry, target: { kind: "template", template: "{home}" } })).toContain("dynamic favorites");
  expect(recordedIdentityLabel({ status: "not_applicable" }, { ...entry, target: { kind: "saved_connection", connection_id: "r", relative_path: "" } })).toContain("remote favorites");
  expect(recordedIdentityLabel({ status: "not_yet_recorded" })).toBe("Will be recorded on the next successful open");
  expect(recordedIdentityLabel(undefined)).toBeNull();
});
