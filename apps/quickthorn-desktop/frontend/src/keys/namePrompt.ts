/**
 * Gate for file commands that need a UI-collected name before Execute.
 *
 * Core's `file.mkdir` / `file.create` take `NameArgs { name }`. Chord bindings
 * omit the name — the shell must prompt. `file.pack` and the pattern
 * selection commands are prompted the same way, each by its own dialog.
 *
 * `file.rename` is deliberately **not** in that set any more
 * (`pane-inline-rename`): it opens the row's inline editor, whose draft is the
 * name. It takes the dedicated `RenameArgs` — the name plus the captured row
 * identity — and it is submitted from the editor, never from this dialog. The
 * one decision of *which* command collects a name where lives here, so the
 * shell route, the chord resolver and the fn-bar cannot disagree about it.
 *
 * Copy / move / delete_permanent are selection-based and must not open this
 * prompt.
 *
 * Conflict policy stays in core (Ask for mkdir/rename; Fail for create).
 * This module never carries a policy field.
 */

import { requiresPatternPrompt } from "../overlays/patternPrompt";

/**
 * Which argument dialog a prompted command opens. `file.pack` (`PackArgs`)
 * gets the Pack dialog (archive name, format and optional encryption);
 * `select.pattern` / `select.pattern_deselect` (`PatternArgs`) get the
 * pattern dialog (UX-02). Their chords and palette rows carry no argument,
 * so — like mkdir/create — the shell must prompt before Execute.
 */
export type ArgumentPromptKind = "link" | "name" | "pack" | "pattern" | "attributes" | "split" | "combine" | "unpack";

export const UNPACK_COMMAND = "file.unpack";

const PROMPT_KIND: Readonly<Record<string, ArgumentPromptKind>> = {
  "file.mkdir": "name",
  "file.create": "name",
  "file.create_link": "link",
  "file.pack": "pack",
  [UNPACK_COMMAND]: "unpack",
  "file.change_attributes": "attributes",
  "file.split": "split",
  "file.combine": "combine",
};

/** The dialog `id` opens, or null when it needs none. */
export function argumentPromptKind(id: string): ArgumentPromptKind | null {
  if (requiresPatternPrompt(id)) return "pattern";
  return PROMPT_KIND[id] ?? null;
}

/**
 * True when the resolved command id must collect its argument in a dialog
 * (see {@link argumentPromptKind}) before Execute.
 */
export function requiresNamePrompt(id: string): boolean {
  return argumentPromptKind(id) != null;
}

/**
 * True when the resolved command id must open the row's inline rename editor.
 *
 * The editor is not a name dialog: it is anchored to one captured row, it
 * validates that row's listing identity, and it submits `RenameArgs`. Nothing
 * else routes here.
 */
export function requiresInlineRename(id: string): boolean {
  return id === "file.rename";
}

/**
 * Trim and validate a prompted name for `Execute` args.
 * Empty / whitespace-only → null (caller must not dispatch).
 */
export function confirmedNameArgs(raw: string): { name: string } | null {
  const name = raw.trim();
  if (name.length === 0) {
    return null;
  }
  return { name };
}

/**
 * Build `file.create` `Execute` args from a prompted name plus the optional
 * per-prompt "Open in editor" toggle. Empty / whitespace-only → null.
 */
export function confirmedFileCreateArgs(
  raw: string,
  openInEditor?: boolean,
): { name: string; open_in_editor?: boolean } | null {
  const base = confirmedNameArgs(raw);
  if (base == null) {
    return null;
  }
  return openInEditor === undefined ? base : { name: base.name, open_in_editor: openInEditor };
}

/**
 * Why `file.mkdir` would refuse `raw` (UX-12), or `null` when it can create
 * it. Mirrors core's `new_folder_segments` so the New folder dialog can say so
 * inline and stay open instead of closing on a refusal: a folder name or a
 * relative folder path (`a/b/c`, `a\b\c`, trailing separator ignored) is
 * fine; absolute paths, `.`/`..` segments and empty segments are not. Core
 * re-validates on dispatch either way.
 */
export function newFolderPathProblem(raw: string): string | null {
  const name = raw.trim();
  if (name.length === 0) return "Enter a folder name.";
  if (name.includes("\0")) return "A folder name cannot contain a NUL character.";
  if (/^[\\/]/.test(name) || /^[A-Za-z]:/.test(name)) {
    return "Use a name or a path inside this folder, not an absolute path.";
  }
  const segments = name.replace(/[\\/]+$/, "").split(/[\\/]/);
  for (const segment of segments) {
    if (segment === "") return "A folder path cannot contain an empty name.";
    if (segment === "." || segment === "..") return "\u201c.\u201d and \u201c..\u201d cannot be used in a folder path.";
    if (segment.trim() === "") return "A folder name cannot be only spaces.";
  }
  return null;
}

/** Dialog title for a name-requiring command. */
export function namePromptTitle(commandId: string): string {
  switch (commandId) {
    case "file.mkdir":
      return "New folder";
    case "file.create":
      return "New file";
    default:
      return "Rename";
  }
}
