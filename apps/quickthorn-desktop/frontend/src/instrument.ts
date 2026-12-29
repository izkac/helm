/**
 * Measurement collection points, for the acceptance run only.
 *
 * # Why a module-level collector
 *
 * The alternative is threading a measurement sink through every component's
 * props. That pollutes the component API with a concern no component has, and
 * the panel would carry a prop it uses only when nobody is watching. A single
 * collector keeps the instrumentation out of the shapes the product uses.
 *
 * # Why production pays nothing
 *
 * Collection is **off unless the acceptance run turned it on**. In an
 * interactive window `record()` is a boolean test and a return, and the
 * buffers stay empty — so a session left open for a week does not accumulate
 * a roundtrip sample per scroll.
 *
 * Even when on, the buffers are bounded rings. An unbounded array here would
 * turn a long run into a memory leak that the leak itself would then be
 * blamed for perturbing.
 */

/** Most samples any one series keeps. */
const MAX_SAMPLES = 4096;

let enabled = false;

const roundtrips: number[] = [];
let events = 0;

/** Turn collection on. Called once, only when the shell asked for a run. */
export function enableInstrumentation(): void {
  enabled = true;
}

export function isInstrumented(): boolean {
  return enabled;
}

/** Record one windowed-query roundtrip, in milliseconds. */
export function recordRoundtrip(ms: number): void {
  if (!enabled) return;
  roundtrips.push(ms);
  if (roundtrips.length > MAX_SAMPLES) {
    roundtrips.shift();
  }
}

/** Record one invalidation event received from the shell. */
export function recordEvent(): void {
  if (!enabled) return;
  events += 1;
}

export function roundtripSamples(): number[] {
  return [...roundtrips];
}

export function eventCount(): number {
  return events;
}

/** For tests: forget everything and turn collection back off. */
export function resetInstrumentation(): void {
  enabled = false;
  roundtrips.length = 0;
  events = 0;
  panelScroller = null;
  panelRows = null;
}

/** How the acceptance run reaches the panel it must drive. */
let panelScroller: (() => HTMLElement | undefined) | null = null;
let panelRows: (() => number) | null = null;

/**
 * Let the run find the panel.
 *
 * The **first** panel to register wins: two panes are rendered and either
 * would do, but measuring one consistently beats measuring whichever mounted
 * last. A no-op when instrumentation is off, so an interactive window holds
 * no references to its own DOM here.
 */
export function registerPanel(
  scroller: () => HTMLElement | undefined,
  rows: () => number,
): void {
  if (!enabled || panelScroller !== null) return;
  panelScroller = scroller;
  panelRows = rows;
}

export function panelUnderTest(): HTMLElement | undefined {
  return panelScroller?.();
}

export function renderedRowCount(): number {
  return panelRows?.() ?? 0;
}
