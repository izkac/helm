/**
 * Git revision picker (`git-revision-browse`).
 *
 * Lists branches, tags, remote branches, and recent commits from `Query::GitRevisions`
 * and accepts any typed Git revision (commit SHA, `HEAD~3`, etc.), then dispatches
 * `Command::OpenGitRevision` to open the pinned commit read-only in the active pane.
 */
import { createMemo, createSignal, For, Match, onCleanup, onMount, Show, Switch } from "solid-js";
import { query } from "../api";
import { coreCommands } from "../coreCommandGateway";
import type { GitRevisionRef, GitRevisionRefKind, GitRevisionsAnswer } from "../generated/api";

function kindLabel(kind: GitRevisionRefKind): string {
  switch (kind) {
    case "branch": return "Branch";
    case "tag": return "Tag";
    case "remote_branch": return "Remote";
    case "commit": return "Commit";
  }
}

export function filterRevisionRefs(refs: readonly GitRevisionRef[], rawFilter: string): GitRevisionRef[] {
  const needle = rawFilter.trim().toLowerCase();
  if (!needle) return [...refs];
  return refs.filter((item) =>
    item.name.toLowerCase().includes(needle)
    || item.short_oid.toLowerCase().includes(needle)
    || item.oid.toLowerCase().startsWith(needle)
    || item.summary.toLowerCase().includes(needle),
  );
}

export function GitRevisionOverlay(props: { onClose: () => void; onOpened: () => void }) {
  const [answer, setAnswer] = createSignal<GitRevisionsAnswer | "Loading">("Loading");
  const [filter, setFilter] = createSignal("");
  const [highlight, setHighlight] = createSignal(0);
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  let dialog: HTMLDialogElement | undefined;
  let inputEl: HTMLInputElement | undefined;
  let alive = true;

  const ready = () => {
    const current = answer();
    return typeof current === "object" && "Ready" in current ? current.Ready : undefined;
  };
  const unavailable = () => {
    const current = answer();
    return typeof current === "object" && "Unavailable" in current ? current.Unavailable : undefined;
  };

  const filtered = createMemo(() => filterRevisionRefs(ready()?.refs ?? [], filter()));
  const active = () => Math.max(0, Math.min(highlight(), Math.max(0, filtered().length - 1)));

  async function load() {
    try {
      const result = await query("GitRevisions");
      if (!alive) return;
      if (typeof result === "object" && "GitRevisions" in result) {
        setAnswer(result.GitRevisions);
      } else {
        setAnswer({ Unavailable: "Missing revision response." });
      }
    } catch (failure) {
      if (alive) setAnswer({ Unavailable: String(failure) });
    }
  }

  async function openRevision(rev: string) {
    const trimmed = rev.trim();
    if (!trimmed || busy()) return;
    setBusy(true);
    setError("");
    try {
      await coreCommands.dispatch({ OpenGitRevision: { rev: trimmed, side: null } });
      props.onOpened();
      props.onClose();
    } catch (failure) {
      setError(String(failure));
    } finally {
      setBusy(false);
    }
  }

  function submitCurrent() {
    const items = filtered();
    if (items.length > 0) {
      const chosen = items[active()];
      if (chosen) {
        void openRevision(chosen.name);
        return;
      }
    }
    const typed = filter().trim();
    if (typed) {
      void openRevision(typed);
    } else {
      setError("Enter a Git revision name or commit SHA.");
    }
  }

  function onKeyDown(event: KeyboardEvent) {
    if (event.key === "Escape") {
      event.preventDefault();
      props.onClose();
      return;
    }
    const count = filtered().length;
    if (event.key === "ArrowDown" && count > 0) {
      event.preventDefault();
      setHighlight((n) => Math.min(n + 1, count - 1));
    } else if (event.key === "ArrowUp" && count > 0) {
      event.preventDefault();
      setHighlight((n) => Math.max(n - 1, 0));
    } else if (event.key === "Enter") {
      event.preventDefault();
      submitCurrent();
    }
  }

  onMount(() => {
    dialog?.showModal();
    inputEl?.focus();
    void load();
  });
  onCleanup(() => {
    alive = false;
  });

  return (
    <dialog
      ref={dialog}
      class="shell-overlay git-changes git-revision"
      data-testid="git-revision"
      aria-label="Open Git Revision"
      onClose={props.onClose}
      onKeyDown={onKeyDown}
    >
      <header class="shell-overlay__header git-changes__header">
        <div class="git-changes__title-row">
          <h2 class="shell-overlay__title">Open Git Revision</h2>
          <Show when={ready()}>
            {(result) => <span class="git-changes__branch" data-testid="git-revision-repo">{result().repo_root}</span>}
          </Show>
        </div>
        <p class="shell-overlay__hint">Browse a pinned Git commit read-only in the opposite pane.</p>
      </header>

      <div class="shell-overlay__body git-changes__body">
        <input
          ref={inputEl}
          type="text"
          class="shell-overlay__input"
          data-testid="git-revision-input"
          aria-label="Filter revisions or enter a Git ref or commit SHA"
          placeholder="Filter branches, tags, commits, or type any ref (e.g. v1, HEAD~3, SHA)…"
          value={filter()}
          onInput={(event) => {
            setFilter(event.currentTarget.value);
            setHighlight(0);
            setError("");
          }}
        />
        <Show when={error()}>
          {(msg) => <p class="git-changes__notice-text" role="alert" data-testid="git-revision-error">{msg()}</p>}
        </Show>

        <Switch>
          <Match when={answer() === "Loading"}>
            <p class="git-changes__state-title" role="status">Loading revisions…</p>
          </Match>
          <Match when={answer() === "Disabled"}>
            <p class="git-changes__state-title" data-testid="git-revision-disabled">
              Git integration is off. Turn it on in Settings → Version control.
            </p>
          </Match>
          <Match when={unavailable()}>
            {(message) => (
              <p class="git-changes__notice-text" role="alert" data-testid="git-revision-unavailable">
                <strong>Revisions unavailable.</strong> {message()}
              </p>
            )}
          </Match>
          <Match when={ready()}>
            <Show
              when={filtered().length > 0}
              fallback={
                <p class="git-changes__state-title" data-testid="git-revision-custom-hint">
                  {filter().trim()
                    ? `Press Enter to open custom revision “${filter().trim()}”.`
                    : "No revisions listed."}
                </p>
              }
            >
              <div class="git-changes__scroll">
                <ul
                  class="shell-overlay__list git-changes__list"
                  data-testid="git-revision-list"
                  role="listbox"
                  aria-label="Git revisions"
                  aria-activedescendant={`git-revision-row-${active()}`}
                >
                  <For each={filtered()}>
                    {(item, index) => (
                      <li
                        id={`git-revision-row-${index()}`}
                        class="shell-overlay__row git-changes__row"
                        classList={{ "shell-overlay__row--active": index() === active() }}
                        role="option"
                        aria-selected={index() === active()}
                        data-testid={`git-revision-row-${index()}`}
                        onClick={() => setHighlight(index())}
                        onDblClick={() => void openRevision(item.name)}
                      >
                        <code class="git-changes__marker">{kindLabel(item.kind)}</code>
                        <span class="git-changes__path">
                          <span class="git-changes__name">{item.name}</span>
                          <span class="git-changes__folder">
                            {item.short_oid}{item.summary ? ` · ${item.summary}` : ""}
                          </span>
                        </span>
                      </li>
                    )}
                  </For>
                </ul>
              </div>
            </Show>
          </Match>
        </Switch>
      </div>

      <footer class="shell-overlay__footer">
        <button type="button" class="shell-overlay__btn" onClick={() => props.onClose()}>
          Cancel
        </button>
        <button
          type="button"
          class="shell-overlay__btn shell-overlay__btn--primary"
          data-testid="git-revision-open"
          disabled={busy()}
          onClick={() => submitCurrent()}
        >
          Open read-only
        </button>
      </footer>
    </dialog>
  );
}
