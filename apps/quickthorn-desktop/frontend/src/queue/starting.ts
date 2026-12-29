/**
 * The band's cue between pressing F5/F6/F8 and core answering.
 *
 * Submitting a huge selection takes core a couple of seconds (it pairs every
 * mark and journals every path before the job exists), and until the job
 * exists the band had nothing to show — the window looked idle after the key.
 * The label is set when the command is enqueued and cleared when it settles,
 * whatever the outcome: from then on the job itself (or the error) speaks.
 */
import { createSignal } from "solid-js";

const LABELS: Record<string, string> = {
  "file.copy": "Starting copy…",
  "file.move": "Starting move…",
  "file.trash": "Starting delete…",
  "file.delete_permanent": "Starting delete…",
};

const [label, setLabel] = createSignal<string | null>(null);
let inFlight = 0;

/** What the band shows while a file operation is being submitted, if anything. */
export const startingOperation = label;

/** Show `id`'s cue until `work` settles; other commands pass straight through. */
export function trackStarting<T>(id: string, work: Promise<T>): Promise<T> {
  const text = LABELS[id];
  if (text === undefined) return work;
  inFlight += 1;
  setLabel(text);
  const settle = () => {
    inFlight -= 1;
    if (inFlight === 0) setLabel(null);
  };
  work.then(settle, settle);
  return work;
}
