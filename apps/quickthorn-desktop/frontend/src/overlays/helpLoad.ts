/**
 * Keyboard Help's registry load lifecycle: loading, a usable failure, and a
 * successful-but-empty registry, with the two staleness rules the dialog
 * cannot express as a bare `createResource`.
 *
 * A retry issues a *newer* request; the older one may still land. Whichever
 * lands last must not win — only the newest generation may publish. And once
 * the dialog is dismissed, nothing may publish at all: the component is gone
 * and its signals belong to an unmounted tree.
 */
import type { CommandInfo } from "../generated/api";

export type HelpLoadState =
  | { kind: "loading" }
  | { kind: "ready"; commands: readonly CommandInfo[] }
  | { kind: "error"; message: string };

export interface HelpRegistryLoaderDeps {
  load: () => Promise<readonly CommandInfo[]>;
  onChange: (state: HelpLoadState) => void;
}

export class HelpRegistryLoader {
  #generation = 0;
  #disposed = false;
  #state: HelpLoadState = { kind: "loading" };

  constructor(private readonly deps: HelpRegistryLoaderDeps) {}

  state(): HelpLoadState {
    return this.#state;
  }

  /** Open, Retry and Reload all take this one path — a fresh full query. */
  request(): Promise<void> {
    this.#generation += 1;
    const generation = this.#generation;
    this.#publish({ kind: "loading" });
    return this.deps.load().then(
      (commands) => {
        this.#settle(generation, { kind: "ready", commands });
      },
      (err: unknown) => {
        const message = err instanceof Error ? err.message : String(err);
        this.#settle(generation, { kind: "error", message });
      },
    );
  }

  /** The dialog closed — later completions must not touch it. */
  dispose(): void {
    this.#disposed = true;
  }

  #settle(generation: number, state: HelpLoadState): void {
    if (generation !== this.#generation) return;
    this.#publish(state);
  }

  #publish(state: HelpLoadState): void {
    if (this.#disposed) return;
    this.#state = state;
    this.deps.onChange(state);
  }
}
