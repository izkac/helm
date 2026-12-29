/**
 * Whether a job's own row should render in the attention role (Part A,
 * task 4.2 brief): "needs your decision", distinct from `--danger`
 * ("something failed") and `--accent` (keyboard focus). Shared by
 * `ActivityRow.tsx` (the band's awaiting-decision presentation) and
 * `JobPanel.tsx` (the drawer's attention row) so the two surfaces agree on
 * the one trigger — AwaitingDecision — rather than each re-deriving it.
 */
import type { JobInfo } from "../generated/api";

export function isAttentionState(job: JobInfo): boolean {
  return job.state === "AwaitingDecision";
}
