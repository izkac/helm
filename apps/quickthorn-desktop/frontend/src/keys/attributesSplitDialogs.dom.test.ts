/** @vitest-environment jsdom */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";

import type { JobInfo, LocationCapabilities, Observation } from "../generated/api";
import { operationTitle } from "../queue/operationTitle";
import { routeDestination } from "../queue/routeDestination";
import { detailsPresentation } from "../queue/transferDetails";
import { argumentPromptKind, requiresNamePrompt } from "./namePrompt";
import {
  buildChangeAttributesArgs,
  buildCombineFilesArgs,
  buildSplitFileArgs,
  defaultChangeAttributesDraft,
  defaultCombineDestination,
  deriveCombineStem,
  parseByteSize,
  parseMtimeSeconds,
} from "./attributesSplitDialogs";
import { ChangeAttributesDialog } from "./ChangeAttributesDialog";
import { SplitFileDialog } from "./SplitFileDialog";
import { CombineFilesDialog } from "./CombineFilesDialog";

let dispose: (() => void) | undefined;
const leaked = vi.fn();

beforeEach(() => {
  window.addEventListener("keydown", leaked);
});

afterEach(() => {
  dispose?.();
  dispose = undefined;
  document.body.innerHTML = "";
  window.removeEventListener("keydown", leaked);
  leaked.mockReset();
});

function host() {
  const element = document.createElement("div");
  document.body.append(element);
  return element;
}

function key(k: string, target: EventTarget = document.activeElement ?? document.body) {
  const event = new KeyboardEvent("keydown", { key: k, bubbles: true, cancelable: true });
  target.dispatchEvent(event);
  return event;
}

function type(input: HTMLInputElement, value: string) {
  input.value = value;
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

function sampleJob(verb: string): JobInfo {
  return {
    id: 42,
    generation: 1,
    verb,
    state: "Running",
    awaiting_resume: false,
    failure_count: 0,
    skipped: 0,
    progress: { items_done: 1, items_total: 3, bytes_done: 100, bytes_total: 300 },
    parked_on: null,
  };
}

function modifyObservation(count: number, representative: string): Observation {
  return {
    generation: 1,
    phase: "Transferring",
    route: { Modify: { targets: { count, representative } } },
    unit: "Items",
    total: { Known: count },
    current_item: null,
    file_outcomes: { split_known: true, succeeded: 1, skipped: 0, failed: 0, pending: Math.max(0, count - 1) },
    timing: { elapsed: { KnownMs: 1000 }, rate_bytes_per_sec: null, rate_files_per_sec: null, eta_ms: null },
    waiting: null,
  };
}

function transferObservation(count: number, representative: string, destination: string): Observation {
  return {
    generation: 1,
    phase: "Transferring",
    route: { Transfer: { sources: { count, representative }, destination } },
    unit: "Bytes",
    total: { Known: 300 },
    current_item: null,
    file_outcomes: { split_known: true, succeeded: 1, skipped: 0, failed: 0, pending: Math.max(0, count - 1) },
    timing: { elapsed: { KnownMs: 1000 }, rate_bytes_per_sec: null, rate_files_per_sec: null, eta_ms: null },
    waiting: null,
  };
}

describe("queue presentation for RouteSummary::Modify and new verbs", () => {
  it("renders prose operation titles for change-attributes, split-file, and combine-files", () => {
    expect(operationTitle(sampleJob("change-attributes"), modifyObservation(1, "/w/a.txt"))).toBe(
      "Changing attributes 1 item",
    );
    expect(operationTitle(sampleJob("change-attributes"), modifyObservation(4, "/w/a.txt"))).toBe(
      "Changing attributes 4 items",
    );
    expect(operationTitle(sampleJob("split-file"), transferObservation(1, "/w/big.bin", "/w/out"))).toBe(
      "Splitting to out",
    );
    expect(operationTitle(sampleJob("combine-files"), transferObservation(3, "/w/big.bin.001", "/w/out/big.bin"))).toBe(
      "Combining to big.bin",
    );
  });

  it("extracts routeDestination and transferDetails legs from RouteSummary::Modify", () => {
    const obs = modifyObservation(2, "/w/docs/report.txt");
    expect(routeDestination(obs)).toBe("/w/docs/report.txt");
    const details = detailsPresentation(sampleJob("change-attributes"), obs);
    expect(details.from?.path).toBe("/w/docs/report.txt");
    expect(details.to).toBeUndefined();
    expect(details.title).toBe("Changing attributes 2 items");
  });
});

describe("argument prompt routing for attributes/split/combine", () => {
  it("routes file.change_attributes, file.split, and file.combine to dedicated dialog kinds", () => {
    expect(argumentPromptKind("file.change_attributes")).toBe("attributes");
    expect(argumentPromptKind("file.split")).toBe("split");
    expect(argumentPromptKind("file.combine")).toBe("combine");
    expect(requiresNamePrompt("file.change_attributes")).toBe(true);
    expect(requiresNamePrompt("file.split")).toBe(true);
    expect(requiresNamePrompt("file.combine")).toBe(true);
  });
});

describe("pure dialog models", () => {
  const allCaps: LocationCapabilities = {
    set_mtime: true,
    set_windows_attrs: true,
    set_posix_mode: true,
  };

  it("buildChangeAttributesArgs omits unchanged fields and refuses empty or unsupported patches", () => {
    const empty = buildChangeAttributesArgs(defaultChangeAttributesDraft(), allCaps);
    expect(empty.ok).toBe(false);

    const noCaps = buildChangeAttributesArgs(
      { ...defaultChangeAttributesDraft(), timestampMode: "now" },
      { set_mtime: false, set_windows_attrs: false, set_posix_mode: false },
    );
    expect(noCaps.ok).toBe(false);

    const unsupportedPosix = buildChangeAttributesArgs(
      { ...defaultChangeAttributesDraft(), posixModeInput: "0644" },
      { set_mtime: true, set_windows_attrs: true, set_posix_mode: false },
    );
    expect(unsupportedPosix.ok).toBe(false);

    const partial = buildChangeAttributesArgs(
      {
        ...defaultChangeAttributesDraft(),
        readOnly: "set",
        hidden: "clear",
        archive: "unchanged",
        recursive: true,
      },
      allCaps,
    );
    expect(partial).toEqual({
      ok: true,
      args: { read_only: true, hidden: false, recursive: true },
    });
    if (partial.ok) {
      expect("archive" in partial.args).toBe(false);
      expect("mtime" in partial.args).toBe(false);
      expect("posix_mode" in partial.args).toBe(false);
    }

    const withPosixAndTime = buildChangeAttributesArgs(
      {
        ...defaultChangeAttributesDraft(),
        timestampMode: "custom",
        mtimeInput: "1700000000",
        atimeInput: "2026-01-15T12:30:00",
        posixModeInput: "0755",
      },
      allCaps,
    );
    expect(withPosixAndTime).toEqual({
      ok: true,
      args: { mtime: 1700000000, atime: 1768480200, posix_mode: 0o755 },
    });

    // Offset-less ISO-8601 must parse as UTC, matching quickthorn-tui parse_iso_utc.
    expect(parseMtimeSeconds("2026-01-15T12:30:00")).toBe(1768480200);
    expect(parseMtimeSeconds("2026-01-15 12:30:00")).toBe(1768480200);
    expect(parseMtimeSeconds("2026-01-15T12:30:00Z")).toBe(1768480200);
    expect(parseMtimeSeconds("2026-01-15T14:30:00+02:00")).toBe(1768480200);
    expect(parseMtimeSeconds("2026-02-30T00:00:00Z")).toBeNull();

    const badOctal = buildChangeAttributesArgs(
      { ...defaultChangeAttributesDraft(), posixModeInput: "0999" },
      allCaps,
    );
    expect(badOctal.ok).toBe(false);
  });

  it("parseByteSize and buildSplitFileArgs validate units and 64 KiB floor", () => {
    expect(parseByteSize("65536")).toBe(65536);
    expect(parseByteSize("64K")).toBe(65536);
    expect(parseByteSize("10 MiB")).toBe(10 * 1024 * 1024);
    expect(parseByteSize("1G")).toBe(1024 * 1024 * 1024);
    expect(parseByteSize("abc")).toBeNull();

    const tooSmall = buildSplitFileArgs({ partSizeInput: "32K", manifest: "none", destinationDir: "" });
    expect(tooSmall.ok).toBe(false);

    const valid = buildSplitFileArgs({
      partSizeInput: "100K",
      manifest: "sha256",
      destinationDir: "/w/out",
    });
    expect(valid).toEqual({
      ok: true,
      args: { part_size_bytes: 100 * 1024, manifest: "sha256", destination_dir: "/w/out" },
    });
  });

  it("deriveCombineStem handles canonical 3+ digit suffixes including .1000 (KF8)", () => {
    expect(deriveCombineStem("archive.tar.001")).toBe("archive.tar");
    expect(deriveCombineStem("big.bin.999")).toBe("big.bin");
    expect(deriveCombineStem("big.bin.1000")).toBe("big.bin");
    expect(deriveCombineStem("big.bin.000")).toBeNull();
    expect(deriveCombineStem("big.bin.0001")).toBeNull();
    expect(deriveCombineStem("big.bin.01")).toBeNull();
    expect(deriveCombineStem(".001")).toBeNull();
    expect(deriveCombineStem("notes.txt")).toBeNull();
    expect(defaultCombineDestination("/w/right", "backup.iso.1000")).toBe("/w/right/backup.iso");
    // Any active selection (selectedCount >= 1) or non-part cursor must leave destination empty
    // so core derives <other_pane>/<stem> from chosen_paths() rather than the cursor row.
    expect(defaultCombineDestination("/w/right", "notes.txt")).toBe("");
    expect(defaultCombineDestination("/w/right", null)).toBe("");
    expect(defaultCombineDestination("/w/right", "clip.bin.001", 1)).toBe("");
    expect(defaultCombineDestination("/w/right", "backup.iso.001", 2)).toBe("");
  });

  it("buildCombineFilesArgs preserves verify_manifest default true and optional destination", () => {
    expect(buildCombineFilesArgs({ destination: " /w/right/out.bin ", verifyManifest: true })).toEqual({
      ok: true,
      args: { destination: "/w/right/out.bin", verify_manifest: true },
    });
    expect(buildCombineFilesArgs({ destination: "", verifyManifest: false })).toEqual({
      ok: true,
      args: { verify_manifest: false },
    });
  });
});

describe("ChangeAttributesDialog DOM", () => {
  it("disables unsupported controls per LocationCapabilities and disables Apply when none supported", () => {
    const root = host();
    const callbacks = { onConfirm: vi.fn(), onCancel: vi.fn() };
    dispose = render(
      () =>
        createComponent(ChangeAttributesDialog, {
          targetSummary: "archive-entry.txt",
          capabilities: { set_mtime: false, set_windows_attrs: false, set_posix_mode: false },
          ...callbacks,
        }),
      root,
    );
    expect(root.querySelector('[data-testid="attrs-unsupported-banner"]')).not.toBeNull();
    expect(root.querySelector<HTMLSelectElement>('[data-testid="attrs-timestamp-mode"]')!.disabled).toBe(true);
    expect(root.querySelector<HTMLSelectElement>('[data-testid="attrs-read-only"]')!.disabled).toBe(true);
    expect(root.querySelector<HTMLInputElement>('[data-testid="attrs-posix-mode"]')!.disabled).toBe(true);
    expect(root.querySelector<HTMLButtonElement>('[data-testid="attrs-submit"]')!.disabled).toBe(true);

    key("Escape", root.querySelector('[role="dialog"]')!);
    expect(callbacks.onCancel).toHaveBeenCalledOnce();
    expect(leaked).not.toHaveBeenCalled();
  });

  it("validates inline and submits only modified fields", () => {
    const root = host();
    const callbacks = { onConfirm: vi.fn(), onCancel: vi.fn() };
    dispose = render(
      () =>
        createComponent(ChangeAttributesDialog, {
          targetSummary: "2 selected items",
          capabilities: { set_mtime: true, set_windows_attrs: true, set_posix_mode: false },
          ...callbacks,
        }),
      root,
    );
    // POSIX input disabled when set_posix_mode is false
    expect(root.querySelector<HTMLInputElement>('[data-testid="attrs-posix-mode"]')!.disabled).toBe(true);

    // Empty patch refused inline
    root.querySelector<HTMLButtonElement>('[data-testid="attrs-submit"]')!.click();
    expect(callbacks.onConfirm).not.toHaveBeenCalled();
    expect(root.querySelector('[data-testid="attrs-error"]')).not.toBeNull();

    // Set read-only and recursive, leave hidden & archive unchanged
    const ro = root.querySelector<HTMLSelectElement>('[data-testid="attrs-read-only"]')!;
    ro.value = "set";
    ro.dispatchEvent(new Event("change", { bubbles: true }));
    const rec = root.querySelector<HTMLInputElement>('[data-testid="attrs-recursive"]')!;
    rec.checked = true;
    rec.dispatchEvent(new Event("change", { bubbles: true }));

    root.querySelector<HTMLButtonElement>('[data-testid="attrs-submit"]')!.click();
    expect(callbacks.onConfirm).toHaveBeenCalledWith({ read_only: true, recursive: true });
  });
});

describe("SplitFileDialog DOM", () => {
  it("validates >= 64 KiB inline and submits SplitFileArgs", () => {
    const root = host();
    const callbacks = { onConfirm: vi.fn(), onCancel: vi.fn() };
    dispose = render(
      () =>
        createComponent(SplitFileDialog, {
          sourceName: "video.mp4",
          initialDestinationDir: "/w/right",
          ...callbacks,
        }),
      root,
    );
    const preset = root.querySelector<HTMLSelectElement>('[data-testid="split-size-preset"]')!;
    preset.value = "custom";
    preset.dispatchEvent(new Event("change", { bubbles: true }));

    const custom = root.querySelector<HTMLInputElement>('[data-testid="split-size-custom"]')!;
    type(custom, "10K");
    root.querySelector<HTMLButtonElement>('[data-testid="split-submit"]')!.click();
    expect(callbacks.onConfirm).not.toHaveBeenCalled();
    expect(root.querySelector('[data-testid="split-error"]')).not.toBeNull();

    type(custom, "100K");
    const manifest = root.querySelector<HTMLSelectElement>('[data-testid="split-manifest"]')!;
    manifest.value = "crc";
    manifest.dispatchEvent(new Event("change", { bubbles: true }));

    root.querySelector<HTMLButtonElement>('[data-testid="split-submit"]')!.click();
    expect(callbacks.onConfirm).toHaveBeenCalledWith({
      part_size_bytes: 100 * 1024,
      manifest: "crc",
      destination_dir: "/w/right",
    });
  });
});

describe("CombineFilesDialog DOM", () => {
  it("defaults verify_manifest to true, prefills derived destination, and submits CombineFilesArgs", () => {
    const root = host();
    const callbacks = { onConfirm: vi.fn(), onCancel: vi.fn() };
    dispose = render(
      () =>
        createComponent(CombineFilesDialog, {
          inputSummary: "backup.bin.001",
          initialDestination: "/w/right/backup.bin",
          ...callbacks,
        }),
      root,
    );
    const verify = root.querySelector<HTMLInputElement>('[data-testid="combine-verify-manifest"]')!;
    expect(verify.checked).toBe(true);
    const dest = root.querySelector<HTMLInputElement>('[data-testid="combine-destination"]')!;
    expect(dest.value).toBe("/w/right/backup.bin");

    root.querySelector<HTMLButtonElement>('[data-testid="combine-submit"]')!.click();
    expect(callbacks.onConfirm).toHaveBeenCalledWith({
      destination: "/w/right/backup.bin",
      verify_manifest: true,
    });

    verify.checked = false;
    verify.dispatchEvent(new Event("change", { bubbles: true }));
    key("Enter", dest);
    expect(callbacks.onConfirm).toHaveBeenLastCalledWith({
      destination: "/w/right/backup.bin",
      verify_manifest: false,
    });
    expect(leaked).not.toHaveBeenCalled();
  });
});

describe("main.tsx wiring for attributes/split/combine dialogs", () => {
  it("queries LocationCapabilities, fails cleanly on error, and mounts all three dialogs via argumentPromptKind", () => {
    const main = readFileSync(resolve(__dirname, "../main.tsx"), "utf8");
    expect(main).toContain("LocationCapabilities");
    expect(main).not.toContain("Keep fail-closed capabilities if the query fails");
    expect(main).toMatch(/argumentPromptKind\(id\(\)\) === "attributes"[\s\S]*?<ChangeAttributesDialog/);
    expect(main).toMatch(/argumentPromptKind\(id\(\)\) === "split"[\s\S]*?<SplitFileDialog/);
    expect(main).toMatch(/argumentPromptKind\(id\(\)\) === "combine"[\s\S]*?<CombineFilesDialog/);
  });
});
