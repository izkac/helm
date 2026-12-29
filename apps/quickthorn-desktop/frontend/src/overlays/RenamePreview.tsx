import { createEffect, createMemo, createSignal, For, on, Show } from "solid-js";
import type { MultiRenamePreviewRow } from "../generated/api";
import { Glyph } from "./Glyph";
import { rowStatusClass, type MultiRenameSnapshot, type MultiRenameRulesState } from "./multirename";

const PAGE_SIZE = 100;
type Filter = "all" | "changes" | "issues";

export function counterText(rules: MultiRenameRulesState, index: number) {
  const value = BigInt(rules.counter_start) + BigInt(rules.counter_step) * BigInt(index);
  const max = (1n << 64n) - 1n;
  return String(value > max ? max : value).padStart(Math.min(4096, rules.counter_width), "0");
}

function highlighted(row: MultiRenamePreviewRow, counter: string) {
  const { source, destination } = row;
  if (source === destination) return destination;
  if (!destination) return "(empty name)";
  // Highlight the sequence only if the generated value is present. A
  // replacement, manual edit or case rule can change the entire name.
  const dot = destination.lastIndexOf(".");
  const at = counter ? destination.lastIndexOf(counter, dot > 0 ? dot : destination.length) : -1;
  if (at >= 0)
    return (
      <>
        {destination.slice(0, at)}
        <mark>{counter}</mark>
        {destination.slice(at + counter.length)}
      </>
    );
  let first = 0;
  let end = destination.length;
  while (first < end && source[first] === destination[first]) first++;
  let tail = source.length;
  while (end > first && tail > first && source[tail - 1] === destination[end - 1]) {
    end--;
    tail--;
  }
  if (first === end) return destination;
  if (first > 0 && /[\uDC00-\uDFFF]/.test(destination[first]!)) first--;
  if (end < destination.length && /[\uDC00-\uDFFF]/.test(destination[end]!)) end++;
  return (
    <>
      {destination.slice(0, first)}
      <mark>{destination.slice(first, end)}</mark>
      {destination.slice(end)}
    </>
  );
}

export function previewCounts(rows: MultiRenamePreviewRow[]) {
  let changes = 0;
  let issues = 0;
  for (const row of rows) {
    if (row.status === "ok") changes++;
    else if (row.status !== "unchanged") issues++;
  }
  return { all: rows.length, changes, issues };
}

export function RenamePreview(props: {
  state: MultiRenameSnapshot;
  counts: ReturnType<typeof previewCounts>;
  filter: Filter;
  select: (filter: Filter) => void;
  busy: boolean;
  editing: number | null;
  setEditing: (index: number | null) => void;
  commit: (index: number, name: string) => void;
  editNames: () => void;
  reload: () => void;
  clear: () => void;
}) {
  const [offset, setOffset] = createSignal(0);
  let scroll: HTMLDivElement | undefined;
  const filtered = createMemo(() => {
    const filter = props.filter;
    if (filter === "all") return null;
    const indices: number[] = [];
    props.state.rows.forEach((row, i) => {
      if (
        filter === "changes" ? row.status === "ok" : row.status === "collision" || row.status === "invalid"
      ) {
        indices.push(i);
      }
    });
    return indices;
  });
  const total = () => props.counts[props.filter];
  const start = () => Math.min(offset(), Math.max(0, Math.ceil(total() / PAGE_SIZE) - 1) * PAGE_SIZE);
  const page = createMemo(() => {
    const first = start();
    const indices = filtered();
    return Array.from(
      { length: Math.min(PAGE_SIZE, total() - first) },
      (_, n) => indices?.[first + n] ?? first + n,
    );
  });
  function go(to: number) {
    setOffset(to);
    if (scroll) scroll.scrollTop = 0;
  }
  // The footer can also change the filter. Always start with the first match.
  createEffect(on(() => props.filter, () => go(0), { defer: true }));
  function finish(index: number, value?: string) {
    if (props.editing !== index) return;
    props.setEditing(null);
    if (value !== undefined && value !== props.state.rows[index]?.destination) props.commit(index, value);
  }
  const usesCounter = () =>
    props.state.rules.mask.includes("[C]") || props.state.rules.replace.includes("[C]");
  const labels = { ok: "Ready", unchanged: "Unchanged", collision: "Conflict", invalid: "Invalid" };
  return (
    <section class="mr-preview" aria-label="Live preview">
      <div class="mr-tools">
        <strong>Preview</strong>
        <div class="mr-filters" role="group" aria-label="Preview rows">
          <For each={["all", "changes", "issues"] as const}>
            {(filter) => (
              <button
                type="button"
                class="mr-quiet"
                data-testid={`multi-rename-filter-${filter}`}
                classList={{ "mr-problem": filter === "issues" && props.counts.issues > 0 }}
                aria-pressed={props.filter === filter}
                onClick={() => props.select(filter)}
              >
                {{ all: "All", changes: "Changes", issues: "Issues" }[filter]} <b>{props.counts[filter]}</b>
              </button>
            )}
          </For>
        </div>
        <button
          class="mr-quiet mr-link"
          data-testid="multi-rename-edit-names"
          title="Edit the complete list in your external editor"
          disabled={props.busy || props.state.metadataPending || !props.counts.all || props.state.editorReady}
          onClick={props.editNames}
        >
          Edit names…
        </button>
      </div>
      <div ref={scroll} class="mr-scroll" tabindex="0" aria-label="Proposed filenames" role="region">
        <table class="multi-rename-table" data-testid="multi-rename-rows">
          <thead>
            <tr>
              <th scope="col">Old name</th>
              <th scope="col">New name</th>
              <th scope="col">Status</th>
            </tr>
          </thead>
          <tbody>
            <For each={page()}>
              {(index) => {
                const row = () => props.state.rows[index]!;
                const edited = () => props.state.editedRows.has(index);
                const problem = () => row().status === "collision" || row().status === "invalid";
                return (
                  <tr
                    class={rowStatusClass(row().status)}
                    data-testid={`multi-rename-row-${index}`}
                    data-status={row().status}
                  >
                    <td title={row().source} data-testid={`multi-rename-before-${index}`}>
                      <div class="mr-source">
                        <Glyph name="file" class="mr-icon" />
                        <span>{row().source}</span>
                        <Glyph name="arrowRight" class="mr-icon" />
                      </div>
                    </td>
                    <td title={row().destination} data-testid={`multi-rename-after-${index}`}>
                      <Show
                        when={props.editing === index}
                        fallback={
                          <button
                            type="button"
                            class="mr-name"
                            data-testid={`multi-rename-edit-${index}`}
                            disabled={props.busy || props.state.metadataPending || props.state.editorReady}
                            aria-label={`Edit new name for ${row().source}, ${row().destination}`}
                            onClick={() => props.setEditing(index)}
                          >
                            {highlighted(
                              row(),
                              usesCounter() && !edited() ? counterText(props.state.rules, index) : "",
                            )}
                          </button>
                        }
                      >
                        <input
                          class="shell-overlay__filter"
                          type="text"
                          aria-label={`New name for ${row().source}`}
                          autocomplete="off"
                          spellcheck={false}
                          value={row().destination}
                          ref={(input) =>
                            queueMicrotask(() => {
                              input.focus();
                              const dot = input.value.lastIndexOf(".");
                              input.setSelectionRange(0, dot > 0 ? dot : input.value.length);
                            })
                          }
                          onBlur={(event) => finish(index, event.currentTarget.value)}
                          onKeyDown={(event) => {
                            if (event.isComposing || (event.key !== "Escape" && event.key !== "Enter"))
                              return;
                            event.preventDefault();
                            event.stopPropagation();
                            finish(index, event.key === "Enter" ? event.currentTarget.value : undefined);
                            scroll?.focus({ preventScroll: true });
                          }}
                        />
                      </Show>
                    </td>
                    <td data-testid={`multi-rename-status-${index}`}>
                      <span class="mr-status">
                        <Show when={row().status !== "unchanged"}>
                          <Glyph name={problem() ? "warning" : "check"} class="mr-icon" />
                        </Show>
                        {edited() && row().status === "ok" ? "Edited" : labels[row().status]}
                      </span>
                      <Show when={row().note}>
                        <small>{row().note}</small>
                      </Show>
                    </td>
                  </tr>
                );
              }}
            </For>
          </tbody>
        </table>
        <Show when={!total() && !props.state.loading}>
          <p class="mr-empty">
            {props.state.error
              ? "Preview unavailable"
              : props.filter === "issues"
                ? "No issues found."
                : props.filter === "changes"
                  ? "No names would change."
                  : "No items selected."}
          </p>
        </Show>
      </div>
      <div class="mr-hint">
        <Show
          when={props.state.editorReady}
          fallback={
            <Show
              when={props.state.editedRows.size}
              fallback={
                <>
                  <Glyph name="info" class="mr-icon" />
                  Click a new name to edit it.
                </>
              }
            >
              {props.state.editedRows.size} edited · Rules affect the other names.
            </Show>
          }
        >
          {props.state.explicitNames ? "Showing edited names" : "Save in your editor, then reload here"}
          <button
            class="mr-quiet mr-link"
            data-testid="multi-rename-reload-names"
            disabled={props.busy}
            onClick={props.reload}
          >
            Reload edited names
          </button>
        </Show>
        <Show when={props.state.editorReady || props.state.editedRows.size}>
          <button
            class="mr-quiet mr-link"
            data-testid="multi-rename-clear-names"
            disabled={props.busy}
            onClick={props.clear}
          >
            Clear edited names
          </button>
        </Show>
        <Show when={total() > PAGE_SIZE}>
          <span class="mr-pages">
            <button class="mr-quiet" onClick={() => go(start() - PAGE_SIZE)} disabled={!start()}>
              Previous
            </button>
            {start() + 1}–{start() + page().length} of {total()}
            <button
              class="mr-quiet"
              onClick={() => go(start() + PAGE_SIZE)}
              disabled={start() + PAGE_SIZE >= total()}
            >
              Next
            </button>
          </span>
        </Show>
      </div>
    </section>
  );
}
