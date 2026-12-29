/**
 * The single shell-owned context behind Help → Settings/Keymap → Help.
 *
 * One owner, not two cooperating dialogs: Help closes *before* Settings
 * opens (they are never simultaneously modal), the visit remembers Help's
 * filters and the exact command id it was opened for, and only a
 * Help-originated visit shows "Back to Keyboard Help". Done ends the visit
 * and hands the workspace back its origin focus.
 */
import { initialHelpFilters, type HelpFilters } from "./help";

export interface HelpKeymapVisit {
  /** Help's filters at the moment Customize was chosen — restored on Back. */
  filters: HelpFilters;
  /** The exact command to select in Keymap, or `null` for a general visit. */
  commandId: string | null;
}

export interface HelpKeymapHandoffDeps {
  closeHelp: () => void;
  openHelp: (filters: HelpFilters, focusCommandId: string | null) => void;
  openKeymap: (targetCommandId: string | null) => void;
  closeSettings: () => Promise<void> | void;
  restoreOrigin: () => void;
}

export class HelpKeymapHandoff {
  #visit: HelpKeymapVisit | null = null;
  /** True across the close-Help/open-Settings gap, where neither is open. */
  #transitioning = false;

  constructor(private readonly deps: HelpKeymapHandoffDeps) {}

  visit(): HelpKeymapVisit | null {
    return this.#visit;
  }

  active(): boolean {
    return this.#visit !== null;
  }

  /** No modal is up yet workspace chords must still not reach core. */
  transitioning(): boolean {
    return this.#transitioning;
  }

  targetCommandId(): string | null {
    return this.#visit?.commandId ?? null;
  }

  /** Customize shortcuts (footer) or Customize this shortcut (a row). */
  customize(filters: HelpFilters, commandId: string | null): void {
    this.#visit = { filters: { ...filters }, commandId };
    this.deps.closeHelp();
    this.deps.openKeymap(commandId);
  }

  /**
   * Back to Keyboard Help. Waits for whatever Keymap already dispatched —
   * a pending write is never discarded to make the transition look fast —
   * then reopens Help on its remembered filters with a fresh registry.
   */
  async back(): Promise<void> {
    const visit = this.#visit;
    if (visit === null) return;
    this.#transitioning = true;
    await this.deps.closeSettings();
    this.#visit = null;
    this.deps.openHelp(visit.filters, visit.commandId);
    this.#transitioning = false;
  }

  /** Done in Settings ends the visit; the workspace regains its origin. */
  done(): void {
    this.#visit = null;
    this.#transitioning = false;
    this.deps.restoreOrigin();
  }

  /** Help dismissed on its own — the next opening starts clean. */
  reset(): HelpFilters {
    this.#visit = null;
    this.#transitioning = false;
    return initialHelpFilters();
  }
}
