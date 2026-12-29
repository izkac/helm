/**
 * Transcribing a browser `KeyboardEvent` into a chord string core understands.
 *
 * # Transcription is not mapping
 *
 * This file converts a physical key event into a *name* — `ArrowUp` becomes
 * `"Up"`, `PageDown` becomes `"PgDn"`. It never decides what that name does.
 * The distinction is the whole reason `quickthorn-core` owns the keymap: a
 * transcription table is unavoidable at any frontend boundary (the DOM's key
 * names are the DOM's, not Quickthorn's), while a key→command table is the thing
 * that would make a second frontend a rewrite instead of a data file.
 *
 * The test suite enforces the line: no command id may appear anywhere in this
 * directory.
 *
 * # Grammar
 *
 * `[Ctrl+][Alt+][Shift+][Meta+]<key>`, matching `quickthorn_core::keymap::chord` exactly —
 * named keys `Tab Enter Backspace Insert Space Delete PgUp PgDn Up Down Left
 * Right Home End F1..F12 Comma Equal`, the numeric pad as `Num +` / `Num -` /
 * `Num *` / `Num /` (the space is part of the key name), or a single character
 * normalised to uppercase.
 */

/**
 * DOM key names that differ from Quickthorn's.
 *
 * Only the ones that actually differ: everything else (`Enter`, `Tab`,
 * `Home`, `F1`…) already agrees, and listing agreeing names would invite the
 * table to drift into a place where a key could be *renamed* rather than
 * transcribed.
 */
import { isTextEntryKey, type TextInputKeyEvent } from "./textInput";

const DOM_KEY_RENAMES: Readonly<Record<string, string>> = {
  ArrowUp: "Up",
  ArrowDown: "Down",
  ArrowLeft: "Left",
  ArrowRight: "Right",
  PageUp: "PgUp",
  PageDown: "PgDn",
  " ": "Space",
  Spacebar: "Space", // older WebKit
  // Core spells the comma key `Comma`: a literal `,` is its sequence separator.
  ",": "Comma",
  // Core spells `=` as `Equal` (e.g. `Ctrl+Equal` for nav.match_other_pane).
  "=": "Equal",
};

/**
 * Named keys core's grammar parses under the DOM's own spelling. Any other
 * multi-character `key` (Escape, ContextMenu, F13, media keys, …) has no name
 * in core, so it is not a chord: sending it made core answer "invalid key
 * chord" instead of "unbound" (UX audit 2026-11-17, K1).
 */
const CORE_NAMED_KEYS: ReadonlySet<string> = new Set([
  "Tab",
  "Enter",
  "Backspace",
  "Insert",
  "Delete",
  "Home",
  "End",
]);

/** Numeric-pad keys, which are identified by physical code, not by `key`. */
const NUMPAD_CODES: Readonly<Record<string, string>> = {
  NumpadAdd: "Num +",
  NumpadSubtract: "Num -",
  NumpadMultiply: "Num *",
  NumpadDivide: "Num /",
};

/**
 * Punctuation keys identified by position when held with Ctrl, so these
 * shortcuts do not depend on the keyboard layout. On Slovenian the US `\`, `=`
 * and `` ` `` keys type `ž`, `+` and a dead key. Covers the punctuation keys
 * the default keymap binds.
 */
const CTRL_PUNCTUATION_CODES: Readonly<Record<string, string>> = {
  Backquote: "`",
  Backslash: "\\",
  Comma: "Comma",
  Equal: "Equal",
};

/** Keys that are only modifiers — pressing one is not a chord. */
const MODIFIER_KEYS: ReadonlySet<string> = new Set([
  "Control",
  "Shift",
  "Alt",
  "Meta",
  "AltGraph",
  "CapsLock",
  "NumLock",
  "ScrollLock",
  "OS",
]);

/** The subset of a `KeyboardEvent` this needs — so tests need no DOM. */
export interface KeyEventLike extends TextInputKeyEvent {
  key: string;
  code?: string;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  metaKey?: boolean;
  repeat?: boolean;
}

/**
 * The chord string for `event`, or `null` if it is not a chord at all.
 *
 * `null` for a bare modifier press — otherwise every `Ctrl` held down would
 * send a resolution query, and a user holding Ctrl to reach `Ctrl+PgUp` would
 * generate a burst of round trips before the real chord arrived.
 */
export function chordFromEvent(event: KeyEventLike): string | null {
  if (isTextEntryKey(event)) return null;
  if (MODIFIER_KEYS.has(event.key)) {
    return null;
  }

  const key = keyName(event);
  if (key === null) {
    return null;
  }

  const parts: string[] = [];
  if (event.ctrlKey) parts.push("Ctrl");
  if (event.altKey) parts.push("Alt");
  // Shift is reported only for keys where it is a *modifier* rather than part
  // of producing the character. `Shift+/` arrives as `?` with shiftKey set;
  // emitting "Shift+?" would be a chord core cannot parse and no keymap
  // contains, so the shift is dropped where the character already reflects it.
  if (event.shiftKey && shiftIsModifier(key)) parts.push("Shift");
  if (event.metaKey) parts.push("Meta");
  parts.push(key);
  return parts.join("+");
}

/** Is `key` one where Shift adds meaning rather than changing the character? */
function shiftIsModifier(key: string): boolean {
  // A single character already encodes its shifted form; a named key does not.
  return key.length > 1 || /^[A-Z]$/.test(key);
}

/** Quickthorn's name for the key in `event`, or `null` if it has none. */
function keyName(event: KeyEventLike): string | null {
  const numpad = event.code ? NUMPAD_CODES[event.code] : undefined;
  if (numpad) {
    return numpad;
  }

  // An ASCII letter or digit still goes by the layout: Dvorak types `w` on the
  // US comma key, and Ctrl+W must stay Ctrl+W there.
  const punctuation = event.code ? CTRL_PUNCTUATION_CODES[event.code] : undefined;
  if (punctuation && event.ctrlKey && !event.altKey && !event.shiftKey && !/^[a-z0-9]$/i.test(event.key)) {
    return punctuation;
  }

  const renamed = DOM_KEY_RENAMES[event.key];
  if (renamed) {
    return renamed;
  }

  // F1–F12 pass through unchanged.
  if (/^F([1-9]|1[0-2])$/.test(event.key)) {
    return event.key;
  }

  // A single character, normalised to uppercase like core does.
  if ([...event.key].length === 1) {
    return event.key.toUpperCase();
  }

  // A named key core also knows (Enter, Tab, Home, …) passes through; any
  // other is not something a keymap can bind.
  return CORE_NAMED_KEYS.has(event.key) ? event.key : null;
}
