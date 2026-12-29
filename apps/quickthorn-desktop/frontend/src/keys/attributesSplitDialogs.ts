/**
 * Pure validation, formatting, and payload-building models for the Change
 * Attributes (`file.change_attributes`), Split File (`file.split`), and
 * Combine Files (`file.combine`) dialogs.
 *
 * Kept pure so every rule is unit-tested without DOM or IPC.
 */
import type {
  ChangeAttributesArgs,
  CombineFilesArgs,
  LocationCapabilities,
  SplitFileArgs,
  SplitManifestKind,
} from "../generated/api";

export type TriState = "unchanged" | "set" | "clear";
export type TimestampMode = "unchanged" | "now" | "custom" | "reference";

export const MIN_SPLIT_PART_SIZE_BYTES = 64 * 1024;

export interface SplitSizePreset {
  readonly id: string;
  readonly label: string;
  readonly bytes: number | null;
}

export const SPLIT_SIZE_PRESETS: readonly SplitSizePreset[] = [
  { id: "1m", label: "1 MB", bytes: 1024 * 1024 },
  { id: "10m", label: "10 MB", bytes: 10 * 1024 * 1024 },
  { id: "100m", label: "100 MB", bytes: 100 * 1024 * 1024 },
  { id: "700m", label: "700 MB", bytes: 700 * 1024 * 1024 },
  { id: "1g", label: "1 GB", bytes: 1024 * 1024 * 1024 },
  { id: "custom", label: "Custom", bytes: null },
];

export const DEFAULT_SPLIT_PRESET_ID = "10m";

export const SPLIT_MANIFEST_OPTIONS: readonly { readonly id: SplitManifestKind; readonly label: string }[] = [
  { id: "none", label: "None" },
  { id: "crc", label: "CRC (.crc)" },
  { id: "sha256", label: "SHA-256 (.sha256)" },
];

export interface ChangeAttributesDraft {
  timestampMode: TimestampMode;
  mtimeInput: string;
  atimeInput: string;
  referencePath: string;
  readOnly: TriState;
  hidden: TriState;
  archive: TriState;
  posixModeInput: string;
  recursive: boolean;
}

export function defaultChangeAttributesDraft(): ChangeAttributesDraft {
  return {
    timestampMode: "unchanged",
    mtimeInput: "",
    atimeInput: "",
    referencePath: "",
    readOnly: "unchanged",
    hidden: "unchanged",
    archive: "unchanged",
    posixModeInput: "",
    recursive: false,
  };
}

export function hasAnyAttributeCapability(capabilities: LocationCapabilities): boolean {
  return capabilities.set_mtime || capabilities.set_windows_attrs || capabilities.set_posix_mode;
}

/**
 * Parse a timestamp input as Unix epoch seconds. Accepts either a signed
 * integer epoch string (`1700000000`) or an ISO-8601 date/time string
 * (`2026-01-15`, `2026-01-15T12:30:00`, `2026-01-15 12:30:00`,
 * `2026-01-15T12:30:00Z`, `2026-01-15T14:30:00+02:00`).
 *
 * Offset-less ISO-8601 values are interpreted as UTC, matching `quickthorn-tui`
 * (`parse_iso_utc`) so identical text produces the exact same epoch on every
 * frontend and timezone.
 */
export function parseMtimeSeconds(raw: string): number | null {
  const trimmed = raw.trim();
  if (trimmed.length === 0) return null;
  if (/^-?\d+$/.test(trimmed)) {
    const parsed = Number.parseInt(trimmed, 10);
    return Number.isSafeInteger(parsed) ? parsed : null;
  }
  const match =
    /^(\d{4})-(\d{2})-(\d{2})(?:[T\s](\d{2}):(\d{2})(?::(\d{2}))?)?(Z|z|([+-])(\d{2}):(\d{2}))?$/.exec(
      trimmed,
    );
  if (!match) return null;
  const year = Number.parseInt(match[1]!, 10);
  const month = Number.parseInt(match[2]!, 10);
  const day = Number.parseInt(match[3]!, 10);
  const hour = match[4] !== undefined ? Number.parseInt(match[4], 10) : 0;
  const minute = match[5] !== undefined ? Number.parseInt(match[5], 10) : 0;
  const second = match[6] !== undefined ? Number.parseInt(match[6], 10) : 0;
  if (month < 1 || month > 12 || day < 1 || day > 31 || hour > 23 || minute > 59 || second > 59) {
    return null;
  }
  const utcMs = Date.UTC(year, month - 1, day, hour, minute, second);
  const check = new Date(utcMs);
  if (
    check.getUTCFullYear() !== year ||
    check.getUTCMonth() !== month - 1 ||
    check.getUTCDate() !== day
  ) {
    return null;
  }
  let offsetSeconds = 0;
  if (match[8] !== undefined) {
    const sign = match[8] === "-" ? -1 : 1;
    const oh = Number.parseInt(match[9]!, 10);
    const om = Number.parseInt(match[10]!, 10);
    if (oh > 23 || om > 59) return null;
    offsetSeconds = sign * (oh * 3600 + om * 60);
  }
  return Math.floor(utcMs / 1000) - offsetSeconds;
}

/** Parse a POSIX octal mode string (`0644`, `755`, `0o4755`) in `0..=0o7777`. */
export function parsePosixMode(raw: string): number | null {
  const trimmed = raw.trim();
  if (trimmed.length === 0) return null;
  const digits = trimmed.replace(/^0[oO]/, "");
  if (!/^[0-7]{1,4}$/.test(digits)) return null;
  const parsed = Number.parseInt(digits, 8);
  if (parsed < 0 || parsed > 0o7777) return null;
  return parsed;
}

function triStateToBool(state: TriState): boolean | undefined {
  if (state === "set") return true;
  if (state === "clear") return false;
  return undefined;
}

export type ValidationResult<T> = { ok: true; args: T } | { ok: false; error: string };

export function buildChangeAttributesArgs(
  draft: ChangeAttributesDraft,
  capabilities: LocationCapabilities,
): ValidationResult<ChangeAttributesArgs> {
  if (!hasAnyAttributeCapability(capabilities)) {
    return {
      ok: false,
      error: "This location does not support changing file attributes.",
    };
  }

  const args: ChangeAttributesArgs = {};
  let hasChange = false;

  if (draft.timestampMode !== "unchanged") {
    if (!capabilities.set_mtime) {
      return { ok: false, error: "Changing timestamps is not supported on this location." };
    }
    if (draft.timestampMode === "now") {
      args.set_now = true;
      hasChange = true;
    } else if (draft.timestampMode === "custom") {
      const mtimeRaw = draft.mtimeInput.trim();
      const atimeRaw = draft.atimeInput.trim();
      if (mtimeRaw.length === 0 && atimeRaw.length === 0) {
        return {
          ok: false,
          error: "Enter a modification time, an access time, or both (UTC ISO-8601 or Unix epoch seconds).",
        };
      }
      if (mtimeRaw.length > 0) {
        const mtime = parseMtimeSeconds(mtimeRaw);
        if (mtime == null) {
          return {
            ok: false,
            error: "Enter a valid modification time (UTC ISO-8601 or Unix epoch seconds).",
          };
        }
        args.mtime = mtime;
      }
      if (atimeRaw.length > 0) {
        const atime = parseMtimeSeconds(atimeRaw);
        if (atime == null) {
          return {
            ok: false,
            error: "Enter a valid access time (UTC ISO-8601 or Unix epoch seconds).",
          };
        }
        args.atime = atime;
      }
      hasChange = true;
    } else if (draft.timestampMode === "reference") {
      const refPath = draft.referencePath.trim();
      if (refPath.length === 0) {
        return { ok: false, error: "Enter a reference file path to copy its timestamp." };
      }
      args.reference_path = refPath;
      hasChange = true;
    }
  }

  const readOnly = triStateToBool(draft.readOnly);
  const hidden = triStateToBool(draft.hidden);
  const archive = triStateToBool(draft.archive);
  if (readOnly !== undefined || hidden !== undefined || archive !== undefined) {
    if (!capabilities.set_windows_attrs) {
      return { ok: false, error: "Windows file attributes are not supported on this location." };
    }
    if (readOnly !== undefined) args.read_only = readOnly;
    if (hidden !== undefined) args.hidden = hidden;
    if (archive !== undefined) args.archive = archive;
    hasChange = true;
  }

  const posixRaw = draft.posixModeInput.trim();
  if (posixRaw.length > 0) {
    if (!capabilities.set_posix_mode) {
      return { ok: false, error: "POSIX mode bits are not supported on this location." };
    }
    const mode = parsePosixMode(posixRaw);
    if (mode == null) {
      return {
        ok: false,
        error: "Enter a valid octal mode between 0000 and 7777 (for example, 0644).",
      };
    }
    args.posix_mode = mode;
    hasChange = true;
  }

  if (!hasChange) {
    return {
      ok: false,
      error: "Choose at least one attribute or timestamp change to apply.",
    };
  }

  if (draft.recursive) {
    args.recursive = true;
  }

  return { ok: true, args };
}

/**
 * Parse a positive byte size with optional case-insensitive binary suffix
 * (`B`, `K`/`KB`/`KiB`, `M`/`MB`/`MiB`, `G`/`GB`/`GiB`), matching `quickthorn-cli`.
 */
export function parseByteSize(raw: string): number | null {
  const trimmed = raw.trim();
  if (trimmed.length === 0) return null;
  const match = /^(\d+)\s*([a-zA-Z]*)$/.exec(trimmed);
  if (!match) return null;
  const amount = Number.parseInt(match[1]!, 10);
  if (!Number.isSafeInteger(amount) || amount <= 0) return null;
  const suffix = match[2]!.toLowerCase();
  let multiplier: number;
  switch (suffix) {
    case "":
    case "b":
      multiplier = 1;
      break;
    case "k":
    case "kb":
    case "kib":
      multiplier = 1024;
      break;
    case "m":
    case "mb":
    case "mib":
      multiplier = 1024 * 1024;
      break;
    case "g":
    case "gb":
    case "gib":
      multiplier = 1024 * 1024 * 1024;
      break;
    default:
      return null;
  }
  const bytes = amount * multiplier;
  if (!Number.isSafeInteger(bytes) || bytes <= 0) return null;
  return bytes;
}

export function buildSplitFileArgs(draft: {
  partSizeInput: string;
  manifest: SplitManifestKind;
  destinationDir: string;
}): ValidationResult<SplitFileArgs> {
  const bytes = parseByteSize(draft.partSizeInput);
  if (bytes == null) {
    return {
      ok: false,
      error: "Enter a valid part size (bytes or K / KB / M / MB / G / GB).",
    };
  }
  if (bytes < MIN_SPLIT_PART_SIZE_BYTES) {
    return {
      ok: false,
      error: "Part size must be at least 64 KB (65,536 bytes).",
    };
  }
  const args: SplitFileArgs = {
    part_size_bytes: bytes,
    manifest: draft.manifest,
  };
  const dest = draft.destinationDir.trim();
  if (dest.length > 0) {
    args.destination_dir = dest;
  }
  return { ok: true, args };
}

/**
 * Strip a canonical numeric split-part suffix (`.001`..`.999`, `.1000`..),
 * matching `quickthorn-core` / `quickthorn-cli` (KF8: 3+ digits with no extra leading zeros).
 */
export function deriveCombineStem(name: string): string | null {
  const dot = name.lastIndexOf(".");
  if (dot <= 0) return null;
  const stem = name.slice(0, dot);
  const ext = name.slice(dot + 1);
  if (ext.length < 3 || !/^\d+$/.test(ext)) return null;
  const idx = Number.parseInt(ext, 10);
  if (!Number.isSafeInteger(idx) || idx < 1) return null;
  if (String(idx).padStart(3, "0") !== ext) return null;
  return stem;
}

/**
 * Join `<folder>/<derived_stem>` only when there is no active selection
 * (`selectedCount === 0`, i.e., core uses the cursor row) and the focused row
 * is a canonical split part. Whenever any item is selected (`selectedCount > 0`)
 * or the focused row is not a canonical part suffix, return `""` so `destination`
 * is omitted and core derives `<other_pane>/<stem>` from `chosen_paths()`.
 */
export function defaultCombineDestination(
  folder: string | null,
  firstName: string | null,
  selectedCount = 0,
): string {
  if (selectedCount > 0 || !folder || !firstName) return "";
  const stem = deriveCombineStem(firstName);
  if (!stem) return "";
  const sep = folder.includes("\\") && !folder.includes("/") ? "\\" : "/";
  const trimmed = folder.endsWith("/") || folder.endsWith("\\") ? folder.slice(0, -1) : folder;
  return `${trimmed}${sep}${stem}`;
}

export function buildCombineFilesArgs(draft: {
  destination: string;
  verifyManifest: boolean;
}): ValidationResult<CombineFilesArgs> {
  const args: CombineFilesArgs = {
    verify_manifest: draft.verifyManifest,
  };
  const dest = draft.destination.trim();
  if (dest.length > 0) {
    args.destination = dest;
  }
  return { ok: true, args };
}
