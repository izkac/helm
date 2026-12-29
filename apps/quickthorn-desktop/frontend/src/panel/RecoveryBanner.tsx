/**
 * The N13 retry banner (workspace-network-recovery, task 5.1) — a live
 * remote `file` route whose provider is genuinely mid-retry. It renders
 * above the listing (inside `FilePanel`'s banner slot, below the
 * breadcrumbs) with the provider's own stage and next-retry observation —
 * never a UI retry timer (remote-connect spec: there is one retry owner,
 * and it is the provider).
 *
 * Stop retrying addresses the provider attempt by id; its outcome —
 * including the affected jobs/tabs scope — is shown inline, never as a
 * harmless view-only confirmation.
 */
import { Show } from "solid-js";

import type { PaneSide, ProviderRecoveryRef } from "../generated/api";
import { PHOSPHOR_VIEWBOX, phosphorPaths } from "../icons/phosphor";
import {
  paneRecoveryOutcomeTestId,
  paneRecoveryTestId,
  paneStopRetryTestId,
} from "./paneTestIds";
import { retryBannerCopy } from "./recoveryPane";

export interface RecoveryBannerProps {
  side: PaneSide;
  /** The live provider retry reference from this tab's recovery row. */
  retry: ProviderRecoveryRef;
  /** The stored Stop outcome still visible for this tab, or null. */
  stopOutcome: string | null;
  onStopRetrying: () => void;
}

export function RecoveryBanner(props: RecoveryBannerProps) {
  const copy = () => retryBannerCopy(props.retry);
  return (
    <>
      <div class="panel__recovery" role="status" data-testid={paneRecoveryTestId(props.side)}>
        <svg
          class="panel__recovery-icon"
          viewBox={PHOSPHOR_VIEWBOX}
          fill="currentColor"
          aria-hidden="true"
        >
          <path d={phosphorPaths.warning} />
        </svg>
        <span class="panel__recovery-stage">{copy().stage}</span>
        <Show when={copy().hint}>
          {(hint) => <span class="panel__recovery-hint">{hint()}</span>}
        </Show>
        <button
          type="button"
          class="panel__recovery-stop"
          data-testid={paneStopRetryTestId(props.side)}
          onClick={() => props.onStopRetrying()}
        >
          Stop retrying
        </button>
      </div>
      <Show when={props.stopOutcome}>
        {(text) => (
          <p
            class="panel__recovery-outcome"
            role="status"
            data-testid={paneRecoveryOutcomeTestId(props.side)}
          >
            {text()}
          </p>
        )}
      </Show>
    </>
  );
}
