/**
 * Theme state for the Settings popover.
 *
 * Appearance's ThemeListController applies on every arrow. This picker must
 * not: arrows move a pending highlight; Enter/Space/click writes through the
 * same `selectTheme` path Appearance uses. Writes are
 * serialized. A dismissed panel does not cancel an in-flight write.
 */
import type { SystemDarkTheme, ThemeChoice, UiSettingsSnapshot } from "../generated/api";
import { selectTheme, THEME_OPTIONS } from "../overlays/appearance";
import { loadSettingsSnapshot } from "../overlays/setting-controls";

/** Pictured order: Daylight, Night Quickthorn, System, Dark. */
const MENU_THEME_ORDER = ["light", "night-quickthorn", "system", "dark"] as const;

type ThemeCopy = { label: string; subtitle?: string };

/**
 * Exhaustive over ThemeChoice so a new id is a compile error here, not a missing row.
 *
 * UX-29: Night Quickthorn and Dark are two real themes, not an alias — Night Quickthorn is
 * measured from the approved navy reference (blue-tinted ink, vivid blue
 * selection), Dark is Quickthorn's original neutral graphite palette, kept for
 * existing users (VISUAL-CONTRACT item 4). Their near-black bases looked
 * identical in the menu, so every row says what it is in one line.
 */
const MENU_THEME_COPY: Record<ThemeChoice, ThemeCopy> = {
  light: { label: "Daylight", subtitle: "Bright, light panes" },
  "night-quickthorn": { label: "Night Quickthorn", subtitle: "Navy ink, vivid blue selection" },
  system: { label: "System", subtitle: "Match your device" },
  dark: { label: "Dark", subtitle: "Neutral graphite, softer selection" },
};

export interface MenuThemeOption {
  id: ThemeChoice;
  label: string;
  subtitle?: string;
}

export const MENU_THEME_OPTIONS: readonly MenuThemeOption[] = MENU_THEME_ORDER.map((id) => ({
  id,
  label: MENU_THEME_COPY[id].label,
  ...(MENU_THEME_COPY[id].subtitle ? { subtitle: MENU_THEME_COPY[id].subtitle } : {}),
}));

export const LOADING_THEME_COPY = "Loading theme…";
export const LOAD_THEME_ERROR_COPY = "Could not load the current theme";

export function themeDisplayLabel(id: ThemeChoice): string {
  return MENU_THEME_COPY[id].label;
}

export function savingThemeHeadline(pending: ThemeChoice): string {
  return `Saving ${themeDisplayLabel(pending)}…`;
}

export function savingThemeDetail(current: ThemeChoice): string {
  return `${themeDisplayLabel(current)} stays active until saved.`;
}

export function savingThemeStatus(pending: ThemeChoice, current: ThemeChoice): string {
  return `${savingThemeHeadline(pending)} ${savingThemeDetail(current)}`;
}

export function saveThemeErrorCopy(pending: ThemeChoice): string {
  return `Could not save ${themeDisplayLabel(pending)}. Your previous theme is still active.`;
}

export type ThemeReadState = "loading" | "ready" | "read-error";
export type ThemeWriteState = "idle" | "saving" | "save-error";

export interface SettingsMenuThemeSnapshot {
  read: ThemeReadState;
  write: ThemeWriteState;
  /** Acknowledged stored value. Null while loading or after a failed read. */
  current: ThemeChoice | null;
  highlight: ThemeChoice | null;
  pending: ThemeChoice | null;
  /** The theme System uses on a dark device, for its color sample. */
  systemDarkTheme: SystemDarkTheme;
  readError: string | null;
  saveError: string | null;
  status: string | null;
}

export interface SettingsMenuThemeCallbacks {
  onChange: (snapshot: SettingsMenuThemeSnapshot) => void;
  /** Fired when a write fails after the popover has been dismissed. */
  onLateError?: (message: string) => void;
}

export interface SettingsMenuThemeIo {
  load?: () => Promise<ThemeChoice | Pick<UiSettingsSnapshot, "theme" | "system_dark_theme">>;
  write?: (theme: ThemeChoice) => Promise<ThemeChoice>;
}

function emptySnapshot(): SettingsMenuThemeSnapshot {
  return {
    read: "loading",
    write: "idle",
    current: null,
    highlight: null,
    pending: null,
    systemDarkTheme: "dark",
    readError: null,
    saveError: null,
    status: LOADING_THEME_COPY,
  };
}

function indexOf(id: ThemeChoice | null): number {
  if (id == null) return 0;
  const found = MENU_THEME_OPTIONS.findIndex((option) => option.id === id);
  return found === -1 ? 0 : found;
}

/**
 * Prove every THEME_OPTIONS id is on this roster. A theme Appearance knows
 * that this menu omitted would fail this check at module load in tests.
 */
export function menuThemeIdsMatchAppearance(): boolean {
  const menu = new Set(MENU_THEME_OPTIONS.map((option) => option.id));
  const appearance = new Set(THEME_OPTIONS.map((option) => option.id));
  if (menu.size !== appearance.size) return false;
  for (const id of appearance) {
    if (!menu.has(id)) return false;
  }
  return true;
}

export class SettingsMenuThemeController {
  readonly #load: NonNullable<SettingsMenuThemeIo["load"]>;
  readonly #write: (theme: ThemeChoice) => Promise<ThemeChoice>;
  readonly #onChange: (snapshot: SettingsMenuThemeSnapshot) => void;
  readonly #onLateError?: (message: string) => void;

  #panelOpen = false;
  #readGeneration = 0;
  #writeGeneration = 0;
  #writing = false;
  #snapshot: SettingsMenuThemeSnapshot = emptySnapshot();

  constructor(callbacks: SettingsMenuThemeCallbacks, io: SettingsMenuThemeIo = {}) {
    this.#load = io.load ?? (async () => (await loadSettingsSnapshot()).ui);
    this.#write = io.write ?? selectTheme;
    this.#onChange = callbacks.onChange;
    this.#onLateError = callbacks.onLateError;
  }

  snapshot(): SettingsMenuThemeSnapshot {
    return this.#snapshot;
  }

  panelOpen(): boolean {
    return this.#panelOpen;
  }

  /** Start (or resume) a read. An in-flight write is left alone. */
  open(): Promise<void> {
    this.#panelOpen = true;
    if (this.#writing) {
      this.#emit();
      return Promise.resolve();
    }
    return this.#readCurrent();
  }

  close(): void {
    this.#panelOpen = false;
  }

  moveHighlight(delta: number): void {
    if (this.#snapshot.read !== "ready") return;
    const count = MENU_THEME_OPTIONS.length;
    const next = indexOf(this.#snapshot.highlight) + delta;
    const clamped = next < 0 ? 0 : next >= count ? count - 1 : next;
    const highlight = MENU_THEME_OPTIONS[clamped]!.id;
    this.#snapshot = { ...this.#snapshot, highlight };
    this.#emit();
  }

  highlight(id: ThemeChoice): void {
    if (this.#snapshot.read !== "ready") return;
    this.#snapshot = { ...this.#snapshot, highlight: id };
    this.#emit();
  }

  commit(id?: ThemeChoice): Promise<void> {
    if (this.#writing || this.#snapshot.read !== "ready") return Promise.resolve();
    const target = id ?? this.#snapshot.highlight;
    if (target == null || target === this.#snapshot.current) return Promise.resolve();
    return this.#persist(target);
  }

  retry(): Promise<void> {
    if (this.#snapshot.read === "read-error") return this.#readCurrent();
    if (this.#snapshot.write === "save-error" && this.#snapshot.pending != null) {
      return this.#persist(this.#snapshot.pending);
    }
    return Promise.resolve();
  }

  async #readCurrent(): Promise<void> {
    const generation = ++this.#readGeneration;
    this.#snapshot = {
      ...emptySnapshot(),
      write: this.#snapshot.write === "saving" ? "saving" : "idle",
      pending: this.#snapshot.write === "saving" ? this.#snapshot.pending : null,
    };
    this.#emit();
    try {
      const loaded = await this.#load();
      if (generation !== this.#readGeneration || this.#writing) return;
      const ui = typeof loaded === "string" ? { theme: loaded } : loaded;
      const current = ui.theme;
      this.#snapshot = {
        systemDarkTheme: ui.system_dark_theme ?? "dark",
        read: "ready",
        write: "idle",
        current,
        highlight: current,
        pending: null,
        readError: null,
        saveError: null,
        status: null,
      };
      this.#emit();
    } catch {
      if (generation !== this.#readGeneration || this.#writing) return;
      this.#snapshot = {
        systemDarkTheme: "dark",
        read: "read-error",
        write: "idle",
        current: null,
        highlight: null,
        pending: null,
        readError: LOAD_THEME_ERROR_COPY,
        saveError: null,
        status: LOAD_THEME_ERROR_COPY,
      };
      this.#emit();
    }
  }

  async #persist(target: ThemeChoice): Promise<void> {
    const current = this.#snapshot.current;
    if (current == null) return;
    this.#writing = true;
    const generation = ++this.#writeGeneration;
    this.#snapshot = {
      ...this.#snapshot,
      write: "saving",
      pending: target,
      highlight: target,
      saveError: null,
      status: savingThemeStatus(target, current),
    };
    this.#emit();
    try {
      const persisted = await this.#write(target);
      if (generation !== this.#writeGeneration) return;
      this.#writing = false;
      this.#snapshot = {
        systemDarkTheme: this.#snapshot.systemDarkTheme,
        read: "ready",
        write: "idle",
        current: persisted,
        highlight: persisted,
        pending: null,
        readError: null,
        saveError: null,
        status: null,
      };
      this.#emit();
    } catch {
      if (generation !== this.#writeGeneration) return;
      this.#writing = false;
      const message = saveThemeErrorCopy(target);
      this.#snapshot = {
        ...this.#snapshot,
        write: "save-error",
        pending: target,
        current,
        highlight: target,
        saveError: message,
        status: message,
      };
      this.#emit();
      if (!this.#panelOpen) this.#onLateError?.(message);
    }
  }

  #emit(): void {
    this.#onChange(this.#snapshot);
  }
}
