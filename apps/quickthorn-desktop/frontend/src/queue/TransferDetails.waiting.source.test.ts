/**
 * Source-grep wiring claims for the N13 operation-waiting surfaces
 * (workspace-network-recovery, task 5.3): the band/drawer state text, the
 * transfer-details waiting section with its attempt-addressed Stop retrying
 * control, and the shell dispatch that resolves the attempt's path.
 * Pure behavior lives in `bandText.test.ts` / `transferDetails.test.ts`;
 * these greps pin the DOM wiring those helpers are plugged into.
 */
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const details = readFileSync(new URL("./TransferDetails.tsx", import.meta.url), "utf8");
const band = readFileSync(new URL("./ActivityRow.tsx", import.meta.url), "utf8");
const drawer = readFileSync(new URL("./JobPanel.tsx", import.meta.url), "utf8");
const controls = readFileSync(new URL("./controls.ts", import.meta.url), "utf8");
const shell = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");

describe("band and drawer surface the waiting state", () => {
  it("both band row shapes and the drawer row carry the waiting styling hook", () => {
    // Single mode and compact (two/many) mode both render the state span.
    expect(band.match(/activity-row__state--waiting/g)?.length).toBeGreaterThanOrEqual(2);
    expect(drawer).toContain("job-panel__state--waiting");
    expect(styles).toMatch(/\.activity-row__state--waiting\s*\{[^}]*color:\s*var\(--attention\)/s);
    expect(styles).toMatch(/\.job-panel__state--waiting\s*\{[^}]*color:\s*var\(--attention\)/s);
  });

  it("the compact badge variant tints with the same attention token, not a raw color", () => {
    expect(styles).toContain(".activity-row__state--badge.activity-row__state--waiting");
    expect(styles).not.toMatch(/__state--waiting[^{]*\{[^}]*#[0-9a-f]{3,8}/i);
  });
});

describe("TransferDetails waiting section — N13 for one job", () => {
  it("renders the provider's waiting copy in a labelled section, gated on the observation", () => {
    expect(details).toContain('class="transfer-details__waiting"');
    expect(details).toContain('aria-label="Connection recovery"');
    expect(details).toContain("presented().waiting");
    expect(details).toContain('class="transfer-details__waiting-hint"');
  });

  it("offers Stop retrying only when the shell can address the attempt", () => {
    expect(details).toContain("props.stopRetryFor");
    expect(details).toContain("Stop retrying");
    expect(details).toContain('data-action="stop-retrying"');
    expect(details).toContain("waitingRef(props.observation)");
  });

  it("keeps the Stop outcome readable after the wait ends, and clears it for a newer attempt", () => {
    // The section stays mounted while its outcome is on screen — the footer
    // (Cancel included) does not jump the moment the wait ends.
    expect(details).toContain("visibleStopOutcome() != null");
    expect(details).toContain("ref.attempt_id !== outcome.attempt");
    expect(details).toMatch(/transfer-details__waiting-outcome" role="status"/);
  });

  it("never routes Stop retrying through the per-job action channel", () => {
    // The attempt-addressed control is separate from per-job Cancel —
    // `controls.ts`'s JobAction mapping stays job-scoped (queue-ui spec:
    // "ordinary Cancel SHALL remain job-scoped").
    expect(details).toContain("onClick={() => void runStopRetrying(run())}");
    const runBody = details.slice(
      details.indexOf("async function runStopRetrying"),
      details.indexOf("function onDialogClose"),
    );
    expect(runBody).not.toContain("props.onAction(");
    expect(controls).not.toContain("StopRecoveryAttempt");
  });

  it("styles the section with the shared attention token, quiet outcome and danger error roles", () => {
    expect(styles).toMatch(/\.transfer-details__waiting\s*\{[^}]*var\(--attention\)/s);
    expect(styles).toMatch(/\.transfer-details__waiting-outcome\s*\{[^}]*var\(--text-secondary\)/s);
    expect(styles).toMatch(/\.transfer-details__error\s*\{[^}]*var\(--danger\)/s);
  });
});

describe("main.tsx job-addressed Stop retrying", () => {
  it("wires the dialog's stopRetryFor to the recovery-snapshot resolver", () => {
    const mount = shell.slice(shell.indexOf("<TransferDetails"));
    expect(mount).toContain("stopRetryFor={(ref) => jobStopRetryRun(ref)}");
  });

  it("resolves the attempt's path from the recovery snapshot's attempt id — never guessed from the job's route", () => {
    expect(shell).toContain("entry.retry?.attempt_id === ref.attempt_id");
    expect(shell).toContain("if (row == null) return undefined;");
    expect(shell).toContain("StopRecoveryAttempt: { path: row.path, attempt: attemptId }");
  });

  it("discloses the shared scope through recoveryStopCopy, and records the outcome pane-side too", () => {
    expect(shell).toContain("recoveryStopCopy(result.RecoveryStop)");
    expect(shell).toContain("setStopOutcomes((previous) => ({ ...previous, [row.tab]: { attempt: attemptId, text } }))");
  });
});

describe("N13 banner / N14 pane responsive sweep (task 5.4)", () => {
  it("the retry banner wraps in a narrow pane so Stop retrying never overflows", () => {
    const narrow = styles.slice(styles.indexOf("@container file-pane (max-width: 30rem)"));
    expect(narrow).toMatch(/\.panel__recovery\s*\{[^}]*flex-wrap:\s*wrap/s);
    expect(narrow).toMatch(/\.panel__recovery-hint\s*\{[^}]*flex:\s*1 0 100%/s);
  });

  it("the new surfaces animate nothing — the reduced-motion budget has nothing to spend", () => {
    // The containers themselves carry no motion (control hover feedback on
    // `.panel__recovery-stop` is the pre-existing shared fast color fade,
    // covered by the global reduced-motion reset).
    expect(styles).not.toMatch(/\.panel__recovery\s*\{[^}]*(transition|animation)/s);
    expect(styles).not.toMatch(/\.transfer-details__waiting\s*\{[^}]*(transition|animation)/s);
  });
});
