import { createMemo, Show } from "solid-js";
import type { Observation } from "../generated/api";
import { formatBytes } from "../panel/format";
import { waitingRef } from "./bandText";

type Sample = { second: number; rate: number };

// One point per elapsed second, bounded even when a transfer lasts days.
export function appendRate(samples: Sample[], second: number, rate: number): Sample[] {
  const visible = samples.filter(point => point.second > second - 60 && point.second < second);
  return [...visible, { second, rate }];
}

export function SpeedHistory(props: { job: number; running: boolean; observation?: Observation }) {
  const history = createMemo<{ job: number; samples: Sample[] }>(previous => {
    const obs = props.observation;
    const samples = previous?.job === props.job ? previous.samples : [];
    const elapsed = obs?.timing.elapsed;
    const rate = obs?.timing.rate_bytes_per_sec;
    if (!props.running || !obs || waitingRef(obs) || !elapsed || elapsed === "Unavailable" || rate == null) {
      return { job: props.job, samples };
    }
    return { job: props.job, samples: appendRate(samples, Math.floor(elapsed.KnownMs / 1000), rate) };
  });
  const peak = () => Math.max(0, ...history().samples.map(sample => sample.rate));
  const points = () => {
    const samples = history().samples;
    const latest = samples.at(-1)?.second ?? 0;
    return samples.map(({ second, rate }) =>
      `${(59 + second - latest) * 10},${58 - rate / Math.max(1, peak()) * 54}`).join(" ");
  };
  return (
    <details class="speed-history">
      <summary>Speed history</summary>
      <Show when={history().samples.length > 1} fallback={<span>Waiting for speed samples…</span>}>
        <svg viewBox="0 0 590 60" preserveAspectRatio="none" role="img" aria-label="Transfer speed over the last minute">
          <path d="M0 5H590M0 31H590M0 58H590" stroke="var(--border-subtle)" />
          <polyline points={points()} vector-effect="non-scaling-stroke" fill="none" stroke="var(--action)" stroke-width="2" />
        </svg>
        <span>Last minute · Peak {formatBytes(peak())}/s</span>
      </Show>
    </details>
  );
}
