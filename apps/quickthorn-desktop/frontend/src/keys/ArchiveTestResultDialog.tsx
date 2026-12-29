import { For, Show, onMount } from "solid-js";
import type { ArchiveTestFailureKind } from "../generated/api";
import { displayPath, displayPathText } from "../nativePath";
import { closeShellDialog } from "../overlays/dialog";
import { trapTabFocus } from "../overlays/focusTrap";
import { Glyph } from "../overlays/Glyph";
import type { ArchiveTestReport } from "./archiveTestResults";

function failureText(failure: ArchiveTestFailureKind): string {
  if (failure === "Encrypted") return failure;
  if ("Corrupt" in failure) return diagnostic("Corrupt", failure.Corrupt);
  if ("Unsupported" in failure) return diagnostic("Unsupported", failure.Unsupported);
  return diagnostic("Unreadable", failure.Unreadable);
}

function diagnostic(kind: string, reason: string): string {
  return reason ? kind + " — " + displayPathText(reason) : kind;
}

export function ArchiveTestResult(props: { report: ArchiveTestReport; completed?: boolean }) {
  const summary = () => props.report.summary;
  const moreArchives = () => props.report.archives.count - 1;
  return (
    <section aria-label="Archive test summary" style={{ "overflow-wrap": "anywhere" }}>
      <p>
        {displayPath(props.report.archives.representative)}
        <Show when={moreArchives() > 0}> and {moreArchives().toLocaleString()} more</Show>
      </p>
      <p>
        {summary().ok.toLocaleString()} of {summary().checked.toLocaleString()}
        {summary().checked === 1 ? " member verified" : " members verified"}
      </p>
      <Show when={summary().failures.length > 0}>
        <ul class="transfer-details__issue-list" aria-label="Archive test failures">
          <For each={summary().failures}>{(entry) => (
            <li>
              {displayPath(entry.archive)}{entry.member && " / " + entry.member}
              {" — "}{failureText(entry.failure)}
            </li>
          )}</For>
        </ul>
      </Show>
      <Show when={summary().overflow > 0}><p>{summary().overflow.toLocaleString()} additional failures</p></Show>
      <Show when={props.completed !== false && summary().failures.length === 0 && summary().overflow === 0}>
        <p>No errors</p>
      </Show>
    </section>
  );
}

export function ArchiveTestResultDialog(props: { report: ArchiveTestReport; onClose: () => void }) {
  let dialog!: HTMLDialogElement;

  onMount(() => dialog.showModal());

  return (
    <dialog ref={dialog} class="shell-overlay archive-result" aria-label="Test Archive result" onClose={() => props.onClose()}
      onKeyDown={(event) => {
        event.stopPropagation();
        trapTabFocus(dialog, event);
      }}
    >
      <header class="shell-overlay__header"><h2 class="shell-overlay__title">
        <Glyph class="operation-icon" name="provArchive" />Archive test results
      </h2></header>
      <div class="shell-overlay__body" role="region" aria-label="Verification results" tabIndex={0}>
        <ArchiveTestResult report={props.report} />
      </div>
      <div class="shell-overlay__actions">
        <button type="button" class="shell-overlay__btn shell-overlay__btn--primary"
          onClick={() => closeShellDialog(dialog)}>Close</button>
      </div>
    </dialog>
  );
}
