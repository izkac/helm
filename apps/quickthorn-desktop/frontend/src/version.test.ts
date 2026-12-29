import { readFileSync } from "node:fs";
import { expect, it } from "vitest";
import { QUICKTHORN_VERSION } from "./version";

const read = (path: string) => readFileSync(path, "utf8");

it("shows the version the installer and the command-line tools carry", () => {
  expect(JSON.parse(read("../tauri.conf.json")).version).toBe(QUICKTHORN_VERSION);
  for (const app of ["quickthorn-cli", "quickthorn-tui", "quickthorn-desktop"]) {
    expect(read(`../../${app}/Cargo.toml`), app).toMatch(new RegExp(`^version = "${QUICKTHORN_VERSION}"`, "m"));
  }
  expect(read("src/overlays/SettingsOverlay.tsx")).toContain("Quickthorn {QUICKTHORN_VERSION}");
});
