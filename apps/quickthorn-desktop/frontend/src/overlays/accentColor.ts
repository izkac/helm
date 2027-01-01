/**
 * The logic behind the Accent color control: the color code field, the notes
 * core's report turns into, and the custom color preview.
 */
import { query } from "../api";
import type { AccentPalettes, AccentRoles, BackgroundChoice } from "../generated/api";

export const ACCENT_PRESET_OPTIONS = [
  { id: "brass", label: "Brass" },
  { id: "teal", label: "Teal" },
  { id: "green", label: "Green" },
  { id: "violet", label: "Violet" },
  { id: "pink", label: "Pink" },
  { id: "graphite", label: "Graphite" },
] as const;

/** What an accent is called. In Modern the default accent is each theme's own
 *  color, so "Brass" would be wrong there. */
export function accentLabel(option: { id: string; label: string }, background: BackgroundChoice): string {
  return option.id === "brass" && background === "modern" ? "Theme color" : option.label;
}

export const COLOR_CODE_ERROR = "Enter a color like #2A9D8F.";

/** `#rrggbb` in lowercase from a typed code, or `null` if it is not a color. */
export function parseColorCode(text: string): string | null {
  const digits = /^#?([0-9a-f]{6})$/i.exec(text.trim())?.[1];
  return digits ? `#${digits.toLowerCase()}` : null;
}

/** What the user should know about a custom color on the theme on screen. */
export function accentNotes(roles: AccentRoles): string {
  return [
    roles.adjustment === "darker" && "Made darker so it stays visible on this background.",
    roles.adjustment === "lighter" && "Made lighter so it stays visible on this background.",
    roles.close_to_selection && "Close to the selection color, so the current file may be harder to spot.",
    roles.close_to_warning && "Close to the warning and error colors.",
  ]
    .filter(Boolean)
    .join(" ");
}

/** Core's colors for any accent, without saving it. */
export async function resolveAccent(background: BackgroundChoice, accent: string): Promise<AccentPalettes> {
  const result = await query({ AccentColors: { background, accent } });
  if (!("AccentColors" in result)) {
    throw new Error(`expected an AccentColors result, got ${Object.keys(result)[0]}`);
  }
  return result.AccentColors;
}

export interface ResolvedAccent {
  color: string;
  palettes: AccentPalettes;
}

/**
 * Colors for a color that is still being picked. One request runs at a time,
 * so answers arrive in order and the sample follows the drag; colors passed
 * over meanwhile are skipped and the latest is always asked for last.
 */
export class AccentPreview {
  #wanted: string | null = null;
  #running = false;
  /** Moves on when the preview is over, so its late answer is not shown. */
  #epoch = 0;
  /** Whether a color was asked for since the last `stop`. */
  #asked = false;

  constructor(
    private readonly resolve: (color: string) => Promise<AccentPalettes>,
    private readonly show: (preview: ResolvedAccent | null) => void,
    private readonly fail: (error: unknown) => void,
  ) {}

  /** Whether a color is still being picked, rather than already being saved. */
  get active(): boolean {
    return this.#asked;
  }

  ask(color: string): void {
    this.#asked = true;
    this.#wanted = color;
    if (!this.#running) void this.#run();
  }

  /** Ask for nothing more; what is shown stays until {@link clear}. */
  stop(): number {
    this.#wanted = null;
    this.#asked = false;
    return ++this.#epoch;
  }

  /** Remove the preview, unless one was started after `stop` answered `epoch`. */
  clear(epoch = this.stop()): void {
    if (epoch === this.#epoch && !this.#asked) this.show(null);
  }

  async #run(): Promise<void> {
    this.#running = true;
    while (this.#wanted !== null) {
      const color = this.#wanted;
      const epoch = this.#epoch;
      this.#wanted = null;
      try {
        const palettes = await this.resolve(color);
        if (epoch === this.#epoch) this.show({ color, palettes });
      } catch (error) {
        if (epoch === this.#epoch) this.fail(error);
      }
    }
    this.#running = false;
  }
}
