import { createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { query } from "../api";
import { applyReviewedSync, execute, executeComparisonControl } from "../coreCommandGateway";
import { onComparisonChanged } from "../events";
import type { CompareFilesArgs, DiffWindowAnswer, SyncWindowAnswer, SyncPlanPreview, SyncStartArgs } from "../generated/api";
import { displayPath } from "../nativePath";
import { closeShellDialog, restoreDialogFocus } from "./dialog";
import { SyncDetail, SyncTable } from "./SyncTable";
import { syncScroll, SYNC_ROW_HEIGHT, SYNC_WINDOW } from "./syncScroll";
import "./comparison.css";

const WINDOW_ROWS = 32;
const HEX_BYTES = 16;
const BUTTON = "shell-overlay__btn";
const binaryReasons = {
  binary_content: "Binary content",
  text_size_limit: "File exceeds the text size limit",
  text_line_limit: "Line exceeds the text length limit",
  text_work_limit: "Text comparison reached its work limit",
};
const quantity = (value: number) => value.toLocaleString();
const label = (value: string) => value.replaceAll("_", " ");

function permanentDeletes(plan: SyncPlanPreview): number {
  return "permanent_delete_count" in plan && typeof plan.permanent_delete_count === "number"
    ? plan.permanent_delete_count
    : plan.delete_count;
}

export function ComparisonOverlay(props: { kind: "diff" | "sync"; startArgs?: Record<string, unknown>; onClose: () => void }) {
  const isDiff = props.kind === "diff";
  const initialDiff = isDiff ? props.startArgs as CompareFilesArgs | undefined : undefined;
  const initialSync = !isDiff ? props.startArgs as SyncStartArgs | undefined : undefined;
  const title = isDiff ? "Compare Files by Content" : "Synchronize Directories";
  let dialog!: HTMLDialogElement;
  let heading!: HTMLHeadingElement;
  let results!: HTMLDivElement;
  let alive = true;
  let reading = false;
  let refreshAgain = false;
  let revision = 0;
  let session: number | undefined;
  let wantedPreview = false;
  let reviewRevision = 0;
  const [replaced, setReplaced] = createSignal(false);
  const [offset, setOffset] = createSignal(0);
  const [diff, setDiff] = createSignal<DiffWindowAnswer>();
  const [sync, setSync] = createSignal<SyncWindowAnswer>();
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string>();
  const [ignoreWhitespace, setIgnoreWhitespace] = createSignal(initialDiff?.ignore_whitespace ?? false);
  const [ignoreCase, setIgnoreCase] = createSignal(initialDiff?.ignore_case ?? false);
  const [textLimit, setTextLimit] = createSignal(initialDiff?.text_limit_bytes);
  const [syncOptions, setSyncOptions] = createSignal<SyncStartArgs>({ subdirs: true, ...initialSync });
  const [moreOptions, setMoreOptions] = createSignal(!!initialSync?.filter || !!initialSync?.ignore_date || !!initialSync?.timestamp_tolerance_secs);
  const [optionsDirty, setOptionsDirty] = createSignal(false);
  const [rowFilter, setRowFilter] = createSignal<"all" | "different" | "issues">("all");
  const [selectedPath, setSelectedPath] = createSignal<string>();
  const [reviewedDigest, setReviewedDigest] = createSignal<string>();

  const [scrollTop, setScrollTop] = createSignal(0);
  const [height, setHeight] = createSignal(600);
  const geometry = createMemo(() => {
    const view = sync();
    return syncScroll(view?.total_rows ?? 0, height(), scrollTop(), view?.offset ?? 0, view?.rows.length ?? 0);
  });
  const selected = () => sync()?.rows.find(row => row.relative_path === selectedPath());

  function scrollSync() {
    if (isDiff || !sync() || replaced()) return;
    setScrollTop(results.scrollTop);
    if (busy() || !sync()?.rows.length) return;
    const next = geometry().start;
    if (next === offset()) return;
    revision += 1;
    setOffset(next);
    void refresh();
  }

  function measureSync() {
    if (!alive || isDiff || !sync()) return;
    const header = results.querySelector("thead")?.offsetHeight ?? 0;
    setHeight(Math.max(1, results.clientHeight - header));
    scrollSync();
  }

  function filterSync(filter: "all" | "different" | "issues") {
    if (busy() || replaced() || filter === rowFilter()) return;
    revision += 1;
    setReviewedDigest(undefined);
    setSelectedPath(undefined);
    setRowFilter(filter);
    setOffset(0);
    setScrollTop(0);
    results.scrollTop = 0;
    setSync(previous => previous && { ...previous, total_rows: previous.counts[filter], offset: 0, rows: [] });
    void refresh();
  }

  const current = () => diff() ?? sync();
  const textRows = () => {
    const window = diff()?.window;
    return window?.kind === "text" ? window.rows : [];
  };
  const hexRows = () => {
    const window = diff()?.window;
    return window?.kind === "binary" ? window.rows : [];
  };
  const clearReview = () => {
    reviewRevision += 1;
    wantedPreview = false;
    setReviewedDigest(undefined);
  };
  const allowNewSession = () => {
    session = undefined;
    setReplaced(false);
    setOffset(0);
    setScrollTop(0);
    results.scrollTop = 0;
    setDiff(undefined);
    setSync(undefined);
    setSelectedPath(undefined);
  };

  async function refresh() {
    if (!alive || busy() || replaced()) return;
    if (reading) { refreshAgain = true; return; }
    reading = true;
    const from = offset();
    const observedRevision = revision;
    const request = { offset: from, len: isDiff ? WINDOW_ROWS : SYNC_WINDOW };
    try {
      const answer = await query(isDiff ? { DiffWindow: request } : { SyncWindow: { ...request, show: rowFilter() } });
      if (!alive || busy() || observedRevision !== revision) return;
      const window = "DiffWindow" in answer ? answer.DiffWindow :
        "SyncWindow" in answer ? answer.SyncWindow : undefined;
      if (!window) throw new Error("Comparison results are unavailable.");
      if (session != null && session !== window.session) {
        clearReview();
        setReplaced(true);
        setError("This comparison was replaced. Close this window to return to the panes.");
        return;
      }
      session = window.session;
      setError(undefined);
      if ("DiffWindow" in answer) setDiff(answer.DiffWindow);
      if ("SyncWindow" in answer) {
        const next = answer.SyncWindow;
        const hadFocus = results.contains(document.activeElement);
        setSync(next);
        if (hadFocus) restoreDialogFocus(dialog, () => results);
        queueMicrotask(measureSync);
        if (wantedPreview && next.plan_status === "previewed" && next.preview) {
          setReviewedDigest(next.preview.plan_digest);
          wantedPreview = false;
        }
        if (reviewedDigest() !== next.preview?.plan_digest || next.plan_status !== "previewed") {
          setReviewedDigest(undefined);
        }
        if (next.plan_status === "failed") clearReview();
      }
    } catch (err) {
      if (alive && !busy() && observedRevision === revision) {
        clearReview();
        setError(String(err));
      }
    } finally {
      reading = false;
      if (refreshAgain) {
        refreshAgain = false;
        if (observedRevision !== revision || !diff()?.error) void refresh();
      }
    }
  }

  async function command(send: () => Promise<unknown>, onSuccess?: () => void, focus?: () => HTMLElement | null) {
    if (busy() || replaced()) return;
    revision += 1;
    setBusy(true);
    setError(undefined);
    let failure: string | undefined;
    try {
      await send();
      if (alive) onSuccess?.();
    } catch (err) {
      clearReview();
      failure = String(err);
    } finally {
      setBusy(false);
      if (alive) {
        if (failure) setError(failure);
        else await refresh();
        restoreDialogFocus(dialog, () => focus?.() ?? heading);
      }
    }
  }

  function close() {
    if (busy()) return;
    const activeDiff = diff();
    const scan = sync();
    const cancel = !replaced() && (isDiff
      ? activeDiff?.status === "comparing" || activeDiff?.mode === "binary"
      : scan?.status === "scanning" || scan?.plan_status === "preparing");
    if (cancel && session != null) {
      void executeComparisonControl(session, isDiff ? "compare.cancel" : "sync.cancel").catch(() => {});
    }
    closeShellDialog(dialog);
  }

  onMount(() => {
    dialog.showModal();
    if (!isDiff && typeof ResizeObserver !== "undefined") {
      const resize = new ResizeObserver(measureSync);
      resize.observe(results);
      onCleanup(() => resize.disconnect());
    }
    heading.focus();
    void onComparisonChanged((kind, changed) => {
      if (kind !== props.kind || (session != null && changed < session)) return;
      if (session != null && changed > session) {
        revision += 1;
        clearReview();
      }
      // A failed binary range is retried by the Retry button. Its error event
      // may arrive during the read that first reports the error.
      if (!isDiff || changed !== session || !diff()?.error) void refresh();
    }).then((unlisten) => {
      if (alive) onCleanupListener = unlisten;
      else unlisten();
    }).catch(() => {});
    void refresh();
  });
  let onCleanupListener: (() => void) | undefined;
  const timer = setInterval(() => {
    if (diff()?.status === "comparing" || diff()?.window_pending ||
        sync()?.status === "scanning" || ["preparing", "applying"].includes(sync()?.plan_status ?? "")) {
      void refresh();
    }
  }, 500);
  onCleanup(() => { alive = false; clearInterval(timer); onCleanupListener?.(); });

  function control(id: "compare.cancel" | "sync.cancel" | "sync.preview" | "sync.set_action", args?: Record<string, unknown>) {
    if (session == null) return Promise.reject(new Error("Comparison results are unavailable."));
    return executeComparisonControl(session, id, args);
  }

  const pageSize = () => isDiff && diff()?.mode === "binary" ? WINDOW_ROWS * HEX_BYTES : WINDOW_ROWS;
  const extent = () => isDiff
    ? (diff()?.total_rows ?? 0) * (diff()?.mode === "binary" ? HEX_BYTES : 1)
    : sync()?.total_rows ?? 0;
  function move(next: number) {
    if (busy() || replaced() || next === offset()) return;
    clearReview();
    setSelectedPath(undefined);
    revision += 1;
    setOffset(next);
    results.scrollTop = 0;
    setDiff((previous) => previous && { ...previous, window: null, error: null });
    void refresh();
  }

  function changeDiff(whitespace: boolean, caseInsensitive: boolean, limit = textLimit()) {
    const view = diff();
    if (!view) return;
    void command(() => execute("compare.files", {
      session: view.session, ignore_whitespace: whitespace, ignore_case: caseInsensitive, text_limit_bytes: limit,
    }), () => {
      setIgnoreWhitespace(whitespace);
      setIgnoreCase(caseInsensitive);
      setTextLimit(limit);
      allowNewSession();
    });
  }

  function editOptions(options: SyncStartArgs) {
    clearReview();
    setOptionsDirty(true);
    setSyncOptions((previous) => ({ ...previous, ...options }));
  }

  const syncLocked = () => busy() || replaced() || sync()?.status === "scanning" ||
    sync()?.plan_status === "preparing" || sync()?.plan_status === "applying";
  const readOnly = () => syncLocked() || optionsDirty() || sync()?.status !== "ready" ||
    sync()?.plan_status === "applied" || (sync()?.completed_jobs ?? 0) > 0;
  const preview = () => {
    const plan = sync()?.preview;
    return plan && reviewedDigest() === plan.plan_digest ? plan : undefined;
  };
  const readError = () => error() ?? diff()?.error?.reason ?? sync()?.plan_error;

  function hex(bytes: number[], offset: number, different: number[]) {
    return <code class="comparison-hex"><For each={Array.from({ length: HEX_BYTES }, (_, index) => index)}>{(index) =>
      <span classList={{ "comparison-byte-changed": different.includes(offset + index) }}>
        {bytes[index]?.toString(16).padStart(2, "0") ?? "  "}
      </span>
    }</For></code>;
  }

  return (
    <dialog ref={dialog} class="shell-overlay comparison-overlay" classList={{ "sync-overlay": !isDiff }} aria-label={title}
      onCancel={(event) => { event.preventDefault(); close(); }} onClose={() => props.onClose()}>
      <header class="shell-overlay__header">
        <h2 ref={heading} tabIndex={-1} class="shell-overlay__title">{title}</h2>
        <Show when={!isDiff}>
          <select aria-label="Sync mode" disabled={syncLocked()} value={syncOptions().asymmetric ? "mirror" : "both"}
            onChange={(e) => editOptions({ asymmetric: e.currentTarget.value === "mirror" })}>
            <option value="both">Two-way sync</option><option value="mirror">Mirror left to right</option>
          </select>
        </Show>
        <button class={BUTTON} type="button" data-testid="comparison-close" onClick={close} aria-disabled={busy()}>Close</button>
      </header>
      <Show when={isDiff && current()}>{(view) => {
        // Git comparisons name their sides ("Staged: …", "On disk: …").
        const labels = () => diff()?.labels;
        const side = (index: 0 | 1, path: string) => labels()?.[index] ?? `${index === 0 ? "Left" : "Right"} · ${displayPath(path)}`;
        return <div class="comparison-roots" data-testid="comparison-roots">
          <span title={displayPath(view().left)}>{side(0, view().left)}</span>
          <span title={displayPath(view().right)}>{side(1, view().right)}</span>
        </div>;
      }}</Show>

      <Show when={isDiff} fallback={
        <div class="comparison-controls sync-tools">
          <div class="sync-tabs">
            <For each={["all", "different", "issues"] as const}>{(filter) => {
              const name = filter.charAt(0).toUpperCase() + filter.slice(1);
              return <button type="button" aria-label={name} aria-pressed={rowFilter() === filter}
                disabled={busy() || replaced()} onClick={() => filterSync(filter)}>
                {name} <span>{quantity(sync()?.counts[filter] ?? 0)}</span>
              </button>;
            }}</For>
          </div>
          <label>Compare by <select aria-label="Compare by" disabled={syncLocked()} value={syncOptions().by_content ? "content" : "metadata"}
            onChange={(e) => editOptions({ by_content: e.currentTarget.value === "content" })}>
            <option value="metadata">{syncOptions().ignore_date ? "Size only" : "Size and date"}</option><option value="content">Content</option>
          </select></label>
          <label><input type="checkbox" disabled={syncLocked()} checked={syncOptions().subdirs}
            onChange={(e) => editOptions({ subdirs: e.currentTarget.checked })} /> Include subdirectories</label>
          <button class={BUTTON} type="button" aria-expanded={moreOptions()} onClick={() => setMoreOptions(!moreOptions())}>Options{!moreOptions() && syncOptions().filter ? " (filtered)" : ""}</button>
          <button class={BUTTON} classList={{ "shell-overlay__btn--primary": optionsDirty() }} type="button" disabled={syncLocked() || !sync()} onClick={() => {
            const view = sync();
            if (!view) return;
            clearReview();
            void command(() => execute("sync.start", { ...syncOptions(), left: view.left, right: view.right }), () => {
              setOptionsDirty(false);
              allowNewSession();
            });
          }}>Compare</button>
          <Show when={sync()?.status === "scanning" || sync()?.plan_status === "preparing" || sync()?.plan_status === "applying"}>
            <button class={BUTTON} type="button" disabled={busy()} onClick={() => {
              clearReview();
              void command(() => control("sync.cancel"));
            }}>Stop</button>
          </Show>
          <Show when={moreOptions()}>
            <fieldset disabled={syncLocked()} class="sync-options">
              <label>File wildcard <input class="shell-overlay__filter" maxLength={256} value={syncOptions().filter ?? ""}
                onInput={(e) => editOptions({ filter: e.currentTarget.value || null })} /></label>
              <label><input type="checkbox" checked={syncOptions().ignore_date ?? false} disabled={syncOptions().by_content}
                onChange={(e) => editOptions({ ignore_date: e.currentTarget.checked })} /> Ignore dates</label>
              <label>Timestamp tolerance <select value={syncOptions().timestamp_tolerance_secs ?? 0}
                disabled={syncOptions().by_content || syncOptions().ignore_date}
                onChange={(e) => editOptions({ timestamp_tolerance_secs: Number(e.currentTarget.value) })}>
                <option value={0}>Exact</option><option value={2}>2 seconds</option>
              </select></label>
            </fieldset>
          </Show>
          <Show when={optionsDirty()}><span>Compare again to use these options.</span></Show>
          <Show when={syncOptions().asymmetric}>
            <div class="sync-notice">Mirroring can overwrite newer files on the right and delete right-only entries.</div>
          </Show>
          <Show when={sync()?.status === "truncated"}>
            <div role="alert" class="sync-notice"><strong>Incomplete comparison.</strong> A scan or path safety limit was reached. Sync is blocked.
              Open a smaller folder and compare again.</div>
          </Show>
          <Show when={sync()?.status === "cancelled"}>
            <div class="sync-notice">Comparison stopped. Compare again before syncing.</div>
          </Show>
        </div>
      }>
        <div class="comparison-controls">
          <label><input type="checkbox" disabled={busy() || !diff() || replaced()} checked={ignoreWhitespace()}
            onChange={(e) => { const checked = e.currentTarget.checked; e.currentTarget.checked = ignoreWhitespace(); changeDiff(checked, ignoreCase()); }} /> Ignore whitespace</label>
          <label><input type="checkbox" disabled={busy() || !diff() || replaced()} checked={ignoreCase()}
            onChange={(e) => { const checked = e.currentTarget.checked; e.currentTarget.checked = ignoreCase(); changeDiff(ignoreWhitespace(), checked); }} /> Ignore case</label>
          <label><input type="checkbox" disabled={busy() || !diff() || replaced()} checked={textLimit() === 0}
            onChange={(e) => { const checked = e.currentTarget.checked; e.currentTarget.checked = textLimit() === 0; changeDiff(ignoreWhitespace(), ignoreCase(), checked ? 0 : null); }} /> Hex</label>
          <button class={BUTTON} type="button" disabled={busy() || diff()?.previous_hunk == null}
            onClick={() => move(diff()?.previous_hunk ?? 0)}>Previous change</button>
          <button class={BUTTON} type="button" disabled={busy() || diff()?.next_hunk == null}
            onClick={() => move(diff()?.next_hunk ?? offset())}>Next change</button>
          <Show when={diff()?.status === "comparing"}>
            <button class={BUTTON} type="button" disabled={busy()} onClick={() => void command(() => control("compare.cancel"))}>Stop</button>
          </Show>
        </div>
      </Show>

      <Show when={isDiff}>
        <div class="comparison-controls">
          <button class={BUTTON} type="button" disabled={busy() || offset() === 0}
            onClick={() => move(Math.max(0, offset() - pageSize()))}>Previous page</button>
          <button class={BUTTON} type="button" disabled={busy() || offset() + pageSize() >= extent()}
            onClick={() => move(offset() + pageSize())}>Next page</button>
          <span>{isDiff && diff()?.mode === "binary" ? "Byte offset " : "Row "}{quantity(offset() + (isDiff && diff()?.mode === "binary" ? 0 : 1))}</span>
        </div>
      </Show>

      <div ref={results} class="comparison-window" tabIndex={0} aria-label="Comparison results" onScroll={scrollSync} onKeyDown={(event) => {
        if (event.target !== event.currentTarget) return;
        if (!isDiff) {
          const { scale, max } = geometry();
          const step = SYNC_ROW_HEIGHT / scale;
          const page = Math.max(1, Math.floor(height() / SYNC_ROW_HEIGHT)) * step;
          const positions: Record<string, number> = {
            Home: 0, End: max, PageUp: results.scrollTop - page, PageDown: results.scrollTop + page,
            ArrowUp: results.scrollTop - step, ArrowDown: results.scrollTop + step,
          };
          const next = positions[event.key];
          if (next != null) {
            event.preventDefault();
            results.scrollTop = Math.max(0, Math.min(max, next));
            scrollSync();
          }
          return;
        }
        if (event.key === "PageUp" || event.key === "PageDown") {
          event.preventDefault();
          if (event.key === "PageUp") move(Math.max(0, offset() - pageSize()));
          else if (offset() + pageSize() < extent()) move(offset() + pageSize());
        }
      }}>
        <Show when={diff()?.window}>{(rows) =>
          <table class="comparison-diff" classList={{ "comparison-diff--hex": rows().kind === "binary" }}>
            <thead><tr><th scope="col">{rows().kind === "binary" ? "Offset" : "Left line"}</th><th scope="col">Left</th>
              <th scope="col">{rows().kind === "binary" ? "Offset" : "Right line"}</th><th scope="col">Right</th></tr></thead>
            <tbody>
              <For each={textRows()}>{(row) =>
                <tr classList={{ "comparison-changed": row.hunk != null }}>
                  <td>{row.left?.number}</td><td><code>{row.left?.text}</code></td>
                  <td>{row.right?.number}</td><td><code>{row.right?.text}</code></td>
                </tr>
              }</For>
              <For each={hexRows()}>{(row) =>
                <tr classList={{ "comparison-changed": row.different_offsets.length > 0 }}>
                  <td>{row.offset.toString(16)}</td><td>{hex(row.left, row.offset, row.different_offsets)}</td>
                  <td>{row.offset.toString(16)}</td><td>{hex(row.right, row.offset, row.different_offsets)}</td>
                </tr>
              }</For>
            </tbody>
          </table>
        }</Show>
        <Show when={sync()}>{(view) =>
          <SyncTable view={view()} before={geometry().before} after={geometry().after} options={syncOptions()}
            locked={readOnly()} selected={selectedPath()} select={(path) => {
              // Browsing dismisses an open review, but must not lose a pending preview.
              setReviewedDigest(undefined);
              setSelectedPath(path);
            }}
            override={(path, action) => {
              if (readOnly()) return;
              clearReview();
              setSelectedPath(path);
              void command(() => control("sync.set_action", { relative_path: path, action }), undefined,
                () => results.querySelector(".comparison-selected select"));
            }} />
        }</Show>
      </div>

      <Show when={selected()}>{row => <SyncDetail row={row()} />}</Show>
      <Show when={readError()}><div class="comparison-controls" role="alert">
        <span>{readError()}</span>
        <Show when={!replaced() && (error() || diff()?.status === "ready" && diff()?.error)}>
          <button class={BUTTON} type="button" disabled={busy()} onClick={() => void refresh()}>
            {isDiff ? "Retry window" : "Refresh results"}
          </button>
        </Show>
      </div></Show>
      <div class="comparison-controls" classList={{ "sync-footer": !isDiff }} role="status">
        <Show when={diff()}>{(view) =>
          <span>{label(view().status)} · {view().mode === "binary"
            ? `Hex · ${view().binary_reason ? binaryReasons[view().binary_reason!] + " · " : ""}${quantity(view().different_bytes ?? 0)} differing bytes`
            : view().mode === "text" ? `Text · ${quantity(view().hunk_count ?? 0)} changes`
            : `${view().bytes_read.map(quantity).join(" / ")} bytes read`}{view().window_pending ? " · Loading window" : ""}</span>
        }</Show>
        <Show when={sync()}>{(view) =>
          <Show when={view().plan_status === "preparing"} fallback={
            <span>{label(view().status)} · <Show when={view().total_rows > 0}>
              {quantity(geometry().first + 1)}–{quantity(geometry().end)} of{" "}
            </Show>{quantity(view().total_rows)} results · {quantity(view().unreadable)} unreadable
            <Show when={["applying", "applied"].includes(view().plan_status) || view().completed_jobs > 0}>
              {" · "}{label(view().plan_status)} · {quantity(view().completed_jobs)} jobs completed
            </Show></span>
          }>
            <section class="sync-preparation" aria-label="Preparing sync plan">
              <strong>Preparing sync plan</strong>
              <span>No files changed</span>
              <Show when={view().plan_progress} fallback={
                <><span>Counting proposed actions…</span><progress aria-label="Counting proposed actions" /></>
              }>{progress => {
                const total = () => progress().copy_count + progress().overwrite_count +
                  progress().create_directories + progress().delete_count;
                return <>
                  <span class="sync-checks">{quantity(progress().checked_actions)} of {quantity(total())} actions checked</span>
                  <progress aria-label="Actions checked" value={progress().checked_actions} max={Math.max(1, total())} />
                  <span>Checking paths and file contents for all results</span>
                  <span class="sync-counts">Copy {quantity(progress().copy_count)} · Overwrite {quantity(progress().overwrite_count)}
                    {" · "}Create folders {quantity(progress().create_directories)} · Delete {quantity(progress().delete_count)}</span>
                </>;
              }}</Show>
            </section>
          </Show>
        }</Show>
        <Show when={sync() && sync()?.plan_status !== "preparing" && !preview()}>
          <button class={`${BUTTON} shell-overlay__btn--primary`} type="button" disabled={readOnly()}
            onClick={() => {
              clearReview();
              const request = reviewRevision;
              void command(() => control("sync.preview"), () => {
                wantedPreview = request === reviewRevision;
              });
            }} data-testid="sync-preview">Preview plan</button>
        </Show>
      </div>
      <Show when={sync()}>{(view) =>
        <Show when={preview()}>{(plan) =>
          <section class="comparison-review" aria-label="Review synchronization plan">
            <strong>Review synchronization plan · All results</strong>
            <span>Copy {quantity(plan().copy_count)} · Overwrite {quantity(plan().overwrite_count)}
              {" · "}Create folders {quantity(plan().create_directories)} · {quantity(plan().known_bytes)} known bytes
              {" · "}{quantity(plan().skipped_unreadable)} unreadable skipped</span>
            <Show when={plan().delete_count > permanentDeletes(plan())}>
              <span>Move to Trash {quantity(plan().delete_count - permanentDeletes(plan()))}</span>
            </Show>
            <Show when={permanentDeletes(plan()) > 0}>
              <strong class="sync-permanent">Permanently delete {quantity(permanentDeletes(plan()))}</strong>
            </Show>
            <Show when={plan().deletions_blocked}><span>Deletion is blocked for this scan.</span></Show>
            <Show when={plan().blocked_reason}><span>{plan().blocked_reason}</span></Show>
            <div class="sync-review-buttons">
              <button class={BUTTON} type="button" onClick={clearReview}>Back to comparison</button>
              <button class={`${BUTTON} shell-overlay__btn--primary`} type="button"
                disabled={busy() || optionsDirty() || view().status !== "ready" || !!plan().blocked_reason}
                onClick={() => {
                  const digest = reviewedDigest();
                  if (!digest || view().preview?.plan_digest !== digest || view().session !== session) return;
                  clearReview();
                  void command(() => applyReviewedSync(view().session, digest));
                }} data-testid="sync-approve">Approve and apply</button>
            </div>
          </section>
        }</Show>
      }</Show>
    </dialog>
  );
}
