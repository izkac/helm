import { createSignal } from "solid-js";
import { updatesNative, type UpdatesNative, type UpdateStatus } from "./native";

/** Late enough to stay out of the way of startup. */
const FIRST_CHECK_MS = 10_000;
/** Core asks GitHub once a day; this only notices that a day has passed. */
const REPEAT_MS = 60 * 60 * 1000;

export type UpdateView =
  | { kind: "checking" }
  | { kind: "available"; status: UpdateStatus }
  | { kind: "current"; status: UpdateStatus }
  | { kind: "failed"; reason: string };

export type Updates = ReturnType<typeof createUpdates>;

/** What the window says about new versions. Whether to ask is core's decision. */
export function createUpdates(native: UpdatesNative = updatesNative) {
  const [view, setView] = createSignal<UpdateView | null>(null);
  /** Closed without skipping: quiet until the next start. */
  let dismissed: string | null = null;
  /** A newer request, or the user's answer, makes an older reply stale. */
  let turn = 0;
  const failed = (error: unknown) =>
    setView({ kind: "failed", reason: error instanceof Error ? error.message : String(error) });
  const available = () => {
    const shown = view();
    return shown?.kind === "available" ? shown.status : null;
  };

  /** The check nobody asked for: silent unless there is news. */
  async function automatic(): Promise<void> {
    if (view()?.kind === "checking") return;
    const mine = ++turn;
    const status = await native.automatic().catch(() => null);
    if (mine === turn && status != null && status.latest !== dismissed) {
      setView({ kind: "available", status });
    }
  }

  /** Check for Updates: always says how it ended. */
  async function check(): Promise<void> {
    if (view()?.kind === "checking") return;
    const mine = ++turn;
    setView({ kind: "checking" });
    try {
      const status = await native.check();
      if (mine === turn) setView({ kind: status.available ? "available" : "current", status });
    } catch (error) {
      if (mine === turn) failed(error);
    }
  }

  function dismiss(): void {
    turn++;
    dismissed = available()?.latest ?? dismissed;
    setView(null);
  }

  async function skip(): Promise<void> {
    const version = available()?.latest;
    if (version == null) return;
    dismiss();
    await native.skip(version).catch(failed);
  }

  async function open(): Promise<void> {
    const version = available()?.latest;
    if (version != null) await native.openRelease(version).catch(failed);
  }

  return {
    view,
    check,
    dismiss,
    skip,
    open,
    /** The result of a finished check goes away with the next command; news stays. */
    settle(): void {
      const kind = view()?.kind;
      if (kind === "current" || kind === "failed") setView(null);
    },
    /** The setting was switched. Off also takes away news that is showing. */
    settingChanged(on: boolean): void {
      if (on) void automatic();
      else if (view()?.kind !== "checking") {
        turn++;
        setView(null);
      }
    },
    start(): () => void {
      const first = setTimeout(() => void automatic(), FIRST_CHECK_MS);
      const repeat = setInterval(() => void automatic(), REPEAT_MS);
      return () => {
        clearTimeout(first);
        clearInterval(repeat);
      };
    },
  };
}

/** The sentence for one state, the same in the status bar and in Settings. */
export function updateText(view: UpdateView): string {
  switch (view.kind) {
    case "checking":
      return "Checking for updates…";
    case "available":
      return `Quickthorn ${view.status.latest} is available. You have ${view.status.current}.`;
    case "current":
      return `Quickthorn ${view.status.current} is up to date.`;
    case "failed":
      return view.reason;
  }
}
