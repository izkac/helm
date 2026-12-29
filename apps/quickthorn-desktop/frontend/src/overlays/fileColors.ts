/**
 * Pure helpers and core bridge calls for Settings -> File colours.
 *
 * The desktop never evaluates colour rules or re-implements validation:
 * all matching and validation come from core (`Query::FileColorRules`,
 * `Query::FileColorPreview`, and `Command::SetFileColorRules`).
 */
import { query } from "../api";
import { dispatch } from "../coreCommandGateway";
import { CoreError } from "../coreError";
import type {
  FileColorKind,
  FileColorPreviewResult,
  FileColorRule,
  FileColorRulesResult,
  FileColorSaveResult,
  FileColorSlot,
  FileColorValidationIssue,
  Row,
} from "../generated/api";
import type { VisibleFileWindow } from "../panel/fileSource";

export const FILE_COLOR_SLOTS: readonly FileColorSlot[] = [
  "red",
  "orange",
  "yellow",
  "green",
  "teal",
  "blue",
  "purple",
  "pink",
  "muted",
];

export const PLATFORM_ATTRIBUTES_HINT =
  "Read-only uses the Windows flag or Unix mode bits. System is known on Windows. Executable is unknown on Windows (use an extension rule for exe). Unknown attributes match neither Yes nor No.";

export const SUGGESTED_FILE_COLOR_RULES: readonly FileColorRule[] = [
  {
    id: "archives",
    name: "Archives",
    color: "orange",
    enabled: true,
    names: ["*.tar.gz"],
    extensions: ["zip", "7z"],
  },
  {
    id: "large-files",
    name: "Large files",
    color: "purple",
    enabled: true,
    min_size: "100 MB",
  },
  {
    id: "programs",
    name: "Programs",
    color: "green",
    enabled: true,
    extensions: ["exe", "msi"],
  },
  {
    id: "temp-and-backups",
    name: "Temp and backups",
    color: "red",
    enabled: true,
    extensions: ["tmp", "bak"],
  },
  {
    id: "recently-changed",
    name: "Recently changed",
    color: "teal",
    enabled: true,
    newer_than: "1h",
  },
  {
    id: "hidden-files",
    name: "Hidden files",
    color: "muted",
    enabled: true,
    kind: "file",
    hidden: true,
  },
  {
    id: "folders",
    name: "Folders",
    color: "blue",
    enabled: true,
    kind: "dir",
  },
  {
    id: "read-only",
    name: "Read-only",
    color: "pink",
    enabled: false,
    readonly: true,
  },
];

export function slotLabel(slot: FileColorSlot): string {
  return slot[0]!.toUpperCase() + slot.slice(1);
}

export function splitCommaItems(text: string): string[] {
  const items: string[] = [];
  let item = "";
  for (let i = 0; i < text.length; i++) {
    const ch = text[i]!;
    if (ch === "\\" && (text[i + 1] === "," || text[i + 1] === "\\")) {
      item += text[i + 1]!;
      i += 1;
    } else if (ch === ",") {
      const trimmed = item.trim();
      if (trimmed) items.push(trimmed);
      item = "";
    } else {
      item += ch;
    }
  }
  const last = item.trim();
  if (last) items.push(last);
  return items;
}

export function joinCommaItems(items: readonly string[] | undefined): string {
  if (!items || items.length === 0) return "";
  return items
    .map((item) => item.replace(/\\/g, "\\\\").replace(/,/g, "\\,"))
    .join(", ");
}

export function generateRuleId(name: string, existingIds: ReadonlySet<string>): string {
  const base = name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 34) || "rule";
  if (!existingIds.has(base)) return base;
  for (let n = 2; n < 10_000; n++) {
    const suffix = `-${n}`;
    const candidate = `${base.slice(0, 40 - suffix.length)}${suffix}`;
    if (!existingIds.has(candidate)) return candidate;
  }
  return `rule-${Date.now().toString(36).slice(-8)}`;
}

export function ruleHasConditions(rule: FileColorRule): boolean {
  return Boolean(
    (rule.names && rule.names.length > 0) ||
      (rule.extensions && rule.extensions.length > 0) ||
      rule.kind != null ||
      rule.hidden != null ||
      rule.readonly != null ||
      rule.system != null ||
      rule.executable != null ||
      rule.min_size != null ||
      rule.max_size != null ||
      rule.newer_than != null ||
      rule.older_than != null,
  );
}

const KIND_SUMMARY: Record<FileColorKind, string> = {
  file: "Files",
  dir: "Folders",
  symlink: "Symbolic links",
};

export function summarizeRuleConditions(rule: FileColorRule): string {
  const parts: string[] = [];
  const namePart = [
    rule.names?.length ? rule.names.join(", ") : "",
    rule.extensions?.length
      ? rule.extensions.map((ext) => `.${ext.replace(/^\./, "")}`).join(", ")
      : "",
  ]
    .filter(Boolean)
    .join(" or ");
  if (namePart) parts.push(namePart);
  if (rule.kind) parts.push(KIND_SUMMARY[rule.kind]);
  const attrs: Array<[string, boolean | null | undefined]> = [
    ["Hidden", rule.hidden],
    ["Read-only", rule.readonly],
    ["System", rule.system],
    ["Executable", rule.executable],
  ];
  for (const [label, value] of attrs) {
    if (value != null) parts.push(`${label} ${value ? "yes" : "no"}`);
  }
  if (rule.min_size) parts.push(`At least ${rule.min_size}`);
  if (rule.max_size) parts.push(`Below ${rule.max_size}`);
  if (rule.newer_than) parts.push(`Modified within ${rule.newer_than}`);
  if (rule.older_than) parts.push(`Modified at least ${rule.older_than} ago`);
  return parts.join(" · ") || "Everything else";
}

function normalizeRule(rule: FileColorRule): FileColorRule {
  return {
    id: rule.id,
    name: rule.name,
    color: rule.color,
    enabled: rule.enabled ?? true,
    names: rule.names ?? [],
    extensions: rule.extensions ?? [],
    kind: rule.kind ?? null,
    hidden: rule.hidden ?? null,
    readonly: rule.readonly ?? null,
    system: rule.system ?? null,
    executable: rule.executable ?? null,
    min_size: rule.min_size ?? null,
    max_size: rule.max_size ?? null,
    newer_than: rule.newer_than ?? null,
    older_than: rule.older_than ?? null,
  };
}

export function rulesEqual(a: readonly FileColorRule[], b: readonly FileColorRule[]): boolean {
  if (a.length !== b.length) return false;
  return JSON.stringify(a.map(normalizeRule)) === JSON.stringify(b.map(normalizeRule));
}

export interface MappedValidationErrors {
  fields: Record<string, string>;
  general: string | null;
}

export function formatIssueText(issue: FileColorValidationIssue): string {
  const msg = issue.message.trim().replace(/\.?$/, ".");
  const fix = issue.fix.trim();
  return fix ? `${msg} ${fix}` : msg;
}

export function mapValidationIssues(issues: readonly FileColorValidationIssue[]): MappedValidationErrors {
  const fields: Record<string, string> = {};
  const generalParts: string[] = [];
  for (const issue of issues) {
    const text = formatIssueText(issue);
    switch (issue.field) {
      case "name":
      case "names":
      case "extensions":
      case "min_size":
      case "max_size":
      case "newer_than":
      case "older_than":
      case "conditions":
        if (!fields[issue.field]) fields[issue.field] = text;
        break;
      case "min_size/max_size":
        if (!fields.max_size) fields.max_size = text;
        break;
      case "older_than/newer_than":
        if (!fields.newer_than) fields.newer_than = text;
        break;
      default:
        generalParts.push(text);
        break;
    }
  }
  return {
    fields,
    general: generalParts.length > 0 ? generalParts.join(" ") : null,
  };
}

export function previewExplanationForRow(
  row: Row,
  options: { isCursor: boolean; gitDimmed: boolean },
): string | null {
  if (row.is_parent) return null;
  if (row.selected) return "Selection text";
  if (options.gitDimmed) return "Git dimming";
  if (row.pending_cut) return "Pending cut · faded";
  if (row.is_hidden) return "Hidden · faded";
  if (options.isCursor) return "Cursor outline";
  return null;
}

export type ClassifiedFileColorError =
  | { kind: "conflict"; message: string }
  | { kind: "replace_required"; message: string }
  | { kind: "invalid"; issue: FileColorValidationIssue; message: string }
  | { kind: "other"; message: string };

export function classifyFileColorError(err: unknown): ClassifiedFileColorError {
  if (err instanceof CoreError) {
    const kind = err.api.kind;
    if (typeof kind === "object" && kind !== null) {
      if ("FileColorRulesConflict" in kind) {
        return { kind: "conflict", message: err.message };
      }
      if ("FileColorRuleInvalid" in kind) {
        return {
          kind: "invalid",
          issue: kind.FileColorRuleInvalid.issue,
          message: formatIssueText(kind.FileColorRuleInvalid.issue),
        };
      }
    }
    if (kind === "FileColorRulesReplaceRequired") {
      return { kind: "replace_required", message: err.message };
    }
    return { kind: "other", message: err.message };
  }
  return { kind: "other", message: err instanceof Error ? err.message : String(err) };
}

export async function loadFileColorRules(): Promise<FileColorRulesResult> {
  const result = await query("FileColorRules");
  if (!("FileColorRules" in result)) {
    throw new Error("Unexpected response when reading file colour rules.");
  }
  return result.FileColorRules;
}

export async function previewFileColorRules(
  rules: FileColorRule[],
  window: VisibleFileWindow,
  maxRows: number,
): Promise<FileColorPreviewResult> {
  const result = await query({
    FileColorPreview: {
      rules,
      tab: window.tab,
      offset: window.offset,
      len: Math.max(1, Math.min(window.len, maxRows)),
    },
  });
  if (!("FileColorPreview" in result)) {
    throw new Error("Unexpected response when previewing file colour rules.");
  }
  return result.FileColorPreview;
}

export async function validateFileColorRulesDryRun(
  expectedRevision: string,
  rules: FileColorRule[],
  replaceUnloadable: boolean,
): Promise<FileColorValidationIssue[]> {
  try {
    await dispatch({
      SetFileColorRules: {
        expected_revision: expectedRevision,
        rules,
        replace_unloadable: replaceUnloadable,
        dry_run: true,
      },
    });
    return [];
  } catch (err) {
    const classified = classifyFileColorError(err);
    if (classified.kind === "invalid") return [classified.issue];
    // Conflict / ReplaceRequired happen after core validation passes.
    if (classified.kind === "conflict" || classified.kind === "replace_required") return [];
    throw err;
  }
}

export async function saveFileColorRules(
  expectedRevision: string,
  rules: FileColorRule[],
  replaceUnloadable: boolean,
): Promise<FileColorSaveResult> {
  const result = await dispatch({
    SetFileColorRules: {
      expected_revision: expectedRevision,
      rules,
      replace_unloadable: replaceUnloadable,
      dry_run: false,
    },
  });
  if (result == null || !("FileColorRulesSaved" in result)) {
    throw new Error("The rules store did not confirm the write. Reload to check the file.");
  }
  return result.FileColorRulesSaved;
}
