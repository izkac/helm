/**
 * The scripted acceptance run.
 *
 * Drives the real window with nobody at the keyboard: scroll the panel at a
 * fixed rate, measure frame intervals and windowed-query roundtrips, and hand
 * the numbers back to the shell, which judges them.
 *
 * # Scripted, never manual
 *
 * A human dragging a scrollbar produces a different velocity every run, and
 * comparing across machines is the entire point of measuring — R9 is a
 * question about *hardware*, and an input that varies per run cannot answer
 * it. So the scroll is driven by `requestAnimationFrame` at a fixed rate.
 *
 * # It measures what ships
 *
 * The same built assets serve the interactive window and this run; the shell
 * is asked whether autorun was requested rather than told at build time. A
 * separate "acceptance build" would measure something other than the product.
 */
import { invoke } from "@tauri-apps/api/core";

import { enableInstrumentation } from "./instrument";

/** Mirrors `Report` in `src/acceptance.rs`. */
export interface Report {
  rows_rendered: number;
  total: number;
  /** Invalidation events received during the scroll/event phase only. */
  events_received: number;
  frame_ms: number[];
  /** Windowed-query roundtrips measured with the main thread **idle**. */
  roundtrip_ms: number[];
  /** The same queries measured *during* the scripted scroll, for contrast. */
  roundtrip_under_scroll_ms: number[];
  /**
   * What `document.documentElement` actually resolved `data-theme` to
   * (`"dark" | "light" | "night-quickthorn"`; System resolves to one of them,
   * so `null` means settings could not be read — see `theme.ts`). F23 / route 1: `ui.theme_cycle` has no
   * reachable trigger in the shipped desktop (no default binding, no
   * command palette), so this is the only end-to-end evidence that a
   * persisted theme reaches the DOM before first render — the e2e script
   * sets `ui.theme` via `quickthorn-cli`, launches the desktop against that
   * store, and greps this field.
   */
  resolved_theme: string | null;
}

/** Idle windowed queries to time for R2. */
const ROUNDTRIP_SAMPLES = 60;

/**
 * Frames sampled during the scroll.
 *
 * Percentiles over a few hundred frames are stable, and a run somebody will
 * repeat on three machines has to finish in seconds. The R9 spike learned
 * this the expensive way: scrolling a 100k list to the end is ~44,000 frames,
 * twelve minutes to discover what 600 already showed.
 */
const FRAME_SAMPLES = 600;

/** Screens per second — brisk, sustained, faster than a human flick holds. */
const SCROLL_SCREENS_PER_SECOND = 3.5;

/** Let the JIT and the compositor settle before sampling. */
const WARMUP_MS = 400;

/** What the run needs from the app to do its job. */
export interface AcceptanceHooks {
  /** The panel's scrolling element. */
  scroller: () => HTMLElement | undefined;
  /** Rows currently in the DOM. */
  renderedRows: () => number;
  /** Entries the active tab reports. */
  total: () => number;
  /** Invalidation events received so far. */
  eventsReceived: () => number;
  /** Windowed-query roundtrips recorded so far, in milliseconds. */
  roundtrips: () => number[];
  /** Issue one windowed query against the tab under test and time it. */
  timeOneQuery: (offset: number) => Promise<number>;
}

/** Is the shell asking for a measured run rather than a window? */
export async function autorunRequested(): Promise<boolean> {
  try {
    return await invoke<boolean>("autorun_requested");
  } catch {
    return false;
  }
}

/**
 * Settle the autorun question *before* the first render, and turn collection
 * on while it still matters.
 *
 * `registerPanel` discards every call made while collection is off — that is
 * what keeps an interactive window from retaining references to its own DOM
 * through `instrument.ts`. Panels register at mount, so enabling from this
 * query's callback, which lands after the panes have mounted, enabled a
 * collector nobody was ever going to register with again: the run reported
 * zero rows and zero frames, and the shell judged it failed. Boot awaits this
 * alongside the theme snapshot and renders afterwards.
 *
 * Returns whether the shell asked. Boot currently discards that value and
 * `App`'s `onMount` asks again; the second call is an idempotent read, so the
 * duplicate is harmless rather than load-bearing. Do not read this return as a
 * promise that the question is only asked once.
 */
export async function enableInstrumentationForAutorun(): Promise<boolean> {
  const wanted = await autorunRequested();
  if (wanted) enableInstrumentation();
  return wanted;
}

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

/**
 * Wait until the panel has rows to scroll, or give up.
 *
 * Bounded: if the panel never populates, the run must still report — with
 * zero rows, which the shell judges as a failure. Hanging here instead would
 * surrender the diagnosis to the watchdog's timeout, which cannot say
 * *what* was empty.
 */
async function waitForRows(hooks: AcceptanceHooks, timeoutMs: number): Promise<void> {
  const deadline = performance.now() + timeoutMs;
  while (performance.now() < deadline) {
    if (hooks.renderedRows() > 0 && hooks.total() > 0) {
      return;
    }
    await sleep(50);
  }
}

/** Scroll at a fixed rate, recording the interval between frames. */
async function measureFrames(scroller: HTMLElement): Promise<number[]> {
  const frames: number[] = [];
  const maxScroll = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
  const perFrame = (scroller.clientHeight * SCROLL_SCREENS_PER_SECOND) / 60;

  await new Promise<void>((resolve) => {
    let last = performance.now();
    let y = 0;
    let n = 0;
    const step = (now: number) => {
      frames.push(now - last);
      last = now;
      y += perFrame;
      // Wrap rather than stop: sitting at the bottom would measure a stalled
      // scroller for the remaining samples and flatter the result.
      if (y >= maxScroll) y = 0;
      scroller.scrollTop = y;
      if (++n >= FRAME_SAMPLES) {
        resolve();
        return;
      }
      requestAnimationFrame(step);
    };
    requestAnimationFrame((t) => {
      last = t;
      requestAnimationFrame(step);
    });
  });

  return frames;
}

/**
 * Run the scenario and hand the shell its numbers.
 *
 * Never throws: a run that fails must produce a *report*, because a report
 * the shell can judge is a diagnosis and a crashed webview is not.
 */
export async function runAcceptance(hooks: AcceptanceHooks): Promise<void> {
  let report: Report = {
    rows_rendered: 0,
    total: 0,
    events_received: 0,
    frame_ms: [],
    roundtrip_ms: [],
    roundtrip_under_scroll_ms: [],
    resolved_theme: null,
  };

  try {
    await waitForRows(hooks, 30_000);
    // Let rendering settle before idle queries. The event probe is armed
    // only after these samples, so its listing refresh cannot overlap them.
    await sleep(WARMUP_MS);

    // R2 first, with the main thread quiet.
    //
    // Measuring the roundtrip *during* the scroll conflates two costs: the
    // IPC itself, and how long the promise waits behind rAF callbacks on a
    // saturated main thread. R2 is a budget on the query, so the query is
    // timed while nothing else is running — and the contended figure is kept
    // separately, because the difference between them is the interesting
    // number.
    const idle: number[] = [];
    for (let i = 0; i < ROUNDTRIP_SAMPLES; i += 1) {
      // Vary the offset so no query can be served from a warm identical
      // window; a repeated identical read would measure a cache, not a
      // roundtrip.
      idle.push(await hooks.timeOneQuery(i * 37));
    }

    const beforeEvents = hooks.eventsReceived();
    await invoke("begin_acceptance_scroll");
    const beforeScroll = hooks.roundtrips().length;
    const scroller = hooks.scroller();
    const frames = scroller ? await measureFrames(scroller) : [];

    report = {
      rows_rendered: hooks.renderedRows(),
      total: hooks.total(),
      events_received: hooks.eventsReceived() - beforeEvents,
      frame_ms: frames,
      roundtrip_ms: idle,
      roundtrip_under_scroll_ms: hooks.roundtrips().slice(beforeScroll),
      // Read directly off the root element rather than threaded through
      // `hooks`: by the time `runAcceptance` runs, boot's `loadAndApplyTheme`
      // has already set (or cleared) the attribute — this reports what
      // actually landed on the DOM, not what was requested.
      resolved_theme: document.documentElement.getAttribute("data-theme"),
    };
  } catch (err) {
    // Reported rather than swallowed: the shell will fail the run on the
    // empty measurements, which is the correct outcome, and the message
    // reaches the log.
    console.error("acceptance run failed", err);
  }

  await invoke("report_acceptance", { report }).catch((err: unknown) => {
    console.error("could not deliver the acceptance report", err);
  });
}
