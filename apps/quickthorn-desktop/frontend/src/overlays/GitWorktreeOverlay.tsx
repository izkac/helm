/**
 * Git sibling worktree picker (`git-stage-and-worktrees`).
 *
 * Lists worktrees from `Query::GitWorktrees` with branch, main/current,
 * locked, prunable, and missing state, then dispatches
 * `Command::OpenGitWorktree` to open the chosen worktree in the opposite pane
 * at the same relative folder (or its root with a fallback notice).
 */
import { createMemo, createSignal, For, Match, onCleanup, onMount, Show, Switch } from "solid-js";
import { query } from "../api";
import { coreCommands } from "../coreCommandGateway";
import type { GitWorktreeInfo, GitWorktreesAnswer } from "../generated/api";

export function filterWorktrees(
  worktrees: readonly GitWorktreeInfo[],
  rawFilter: string,
): GitWorktreeInfo[] {
  const needle = rawFilter.trim().toLowerCase();
  if (!needle) return [...worktrees];
  return worktrees.filter((wt) =>
    wt.path.toLowerCase().includes(needle)
    || (wt.branch ?? "").toLowerCase().includes(needle)
    || (wt.head ?? "").toLowerCase().startsWith(needle)
    || worktreeStateBadges(wt).some((badge) => badge.toLowerCase().includes(needle)),
  );
}

export function worktreeStateBadges(wt: GitWorktreeInfo): string[] {
  const badges: string[] = [];
  if (wt.is_main) badges.push("Main");
  if (wt.is_current) badges.push("Current");
  if (wt.bare) badges.push("Bare");
  if (wt.detached) badges.push("Detached");
  if (wt.locked != null) badges.push("Locked");
  if (wt.prunable != null) badges.push("Prunable");
  if (wt.missing) badges.push("Missing");
  return badges;
}

export function GitWorktreeOverlay(props: {
  onClose: () => void;
  onOpened: (notice?: string) => void;
}) {
  const [answer, setAnswer] = createSignal<GitWorktreesAnswer | "Loading">("Loading");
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

  const filtered = createMemo(() => filterWorktrees(ready()?.worktrees ?? [], filter()));
  const active = () => Math.max(0, Math.min(highlight(), Math.max(0, filtered().length - 1)));

  async function load() {
    try {
      const result = await query("GitWorktrees");
      if (!alive) return;
      if (typeof result === "object" && "GitWorktrees" in result) {
        setAnswer(result.GitWorktrees);
      } else {
        setAnswer({ Unavailable: "Missing worktree response." });
      }
    } catch (failure) {
      if (alive) setAnswer({ Unavailable: String(failure) });
    }
  }

  async function openWorktree(wt: GitWorktreeInfo) {
    if (busy()) return;
    if (!wt.can_open) {
      setError(
        wt.missing
          ? `Worktree path is missing and cannot be opened: ${wt.path}`
          : `Worktree cannot be opened: ${wt.path}`,
      );
      return;
    }
    setBusy(true);
    setError("");
    try {
      const result = await coreCommands.dispatch({ OpenGitWorktree: { path: wt.path, side: null } });
      const notice =
        result && typeof result === "object" && "GitWorktreeOpened" in result
          ? (result.GitWorktreeOpened.message ?? undefined)
          : undefined;
      props.onOpened(notice);
      props.onClose();
    } catch (failure) {
      setError(String(failure));
    } finally {
      setBusy(false);
    }
  }

  function onKeyDown(event: KeyboardEvent) {
    if (event.key === "Escape") {
      event.preventDefault();
      props.onClose();
      return;
    }
    const items = filtered();
    if (event.key === "ArrowDown" && items.length > 0) {
      event.preventDefault();
      setHighlight((n) => Math.min(n + 1, items.length - 1));
    } else if (event.key === "ArrowUp" && items.length > 0) {
      event.preventDefault();
      setHighlight((n) => Math.max(n - 1, 0));
    } else if (event.key === "Enter") {
      event.preventDefault();
      const chosen = items[active()];
      if (chosen) void openWorktree(chosen);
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
      class="shell-overlay git-revision"
      data-testid="git-worktree-overlay"
      tabIndex={-1}
      aria-label="Open Sibling Git Worktree"
      onClose={props.onClose}
      onKeyDown={onKeyDown}
    >
      <header class="shell-overlay__header">
        <h2 class="shell-overlay__title">Open Sibling Git Worktree</h2>
        <p class="shell-overlay__hint">
          Opens the chosen worktree in the opposite pane at the same relative folder (or its root if absent) without changing any branch.
        </p>
      </header>

      <div class="shell-overlay__body">
        <Show when={ready()}>
          <input
            ref={inputEl}
            type="text"
            class="shell-overlay__input"
            data-testid="git-worktree-input"
            placeholder="Filter worktrees by branch, path, or state…"
            value={filter()}
            onInput={(e) => {
              setFilter(e.currentTarget.value);
              setHighlight(0);
              setError("");
            }}
          />
        </Show>

        <Switch>
          <Match when={answer() === "Loading"}>
            <p class="shell-overlay__hint" role="status">Loading worktrees…</p>
          </Match>
          <Match when={answer() === "Disabled"}>
            <p class="shell-overlay__hint" data-testid="git-worktree-disabled">
              Git integration is off. Turn it on in Settings → Version control.
            </p>
          </Match>
          <Match when={unavailable()}>
            {(message) => (
              <p class="shell-overlay__error" role="alert" data-testid="git-worktree-unavailable">
                {message()}
              </p>
            )}
          </Match>
          <Match when={ready()}>
            <ul class="shell-overlay__list" role="listbox" data-testid="git-worktree-list">
              <For each={filtered()}>
                {(wt, index) => (
                  <li
                    class="shell-overlay__row"
                    classList={{ "shell-overlay__row--active": index() === active() }}
                    role="option"
                    aria-selected={index() === active()}
                    aria-disabled={!wt.can_open ? "true" : undefined}
                    data-testid={`git-worktree-row-${index()}`}
                    onClick={() => {
                      setHighlight(index());
                      void openWorktree(wt);
                    }}
                  >
                    <span class="git-revision__name">
                      {wt.branch
                        ?? (wt.detached
                          ? (wt.head ? `Detached HEAD (${wt.head.slice(0, 7)})` : "Detached HEAD")
                          : wt.bare ? "Bare" : "Worktree")}
                    </span>
                    <span class="git-revision__summary">{wt.path}</span>
                    <Show when={worktreeStateBadges(wt).length > 0}>
                      <span class="git-revision__kind">{worktreeStateBadges(wt).join(" · ")}</span>
                    </Show>
                  </li>
                )}
              </For>
            </ul>
          </Match>
        </Switch>

        <Show when={error()}>
          {(message) => <p class="shell-overlay__error" role="alert">{message()}</p>}
        </Show>
      </div>

      <footer class="shell-overlay__actions">
        <button
          type="button"
          class="shell-overlay__btn"
          onClick={() => props.onClose()}
        >
          Cancel
        </button>
        <button
          type="button"
          class="shell-overlay__btn shell-overlay__btn--primary"
          disabled={busy() || !filtered()[active()]?.can_open}
          onClick={() => {
            const chosen = filtered()[active()];
            if (chosen) void openWorktree(chosen);
          }}
        >
          Open in opposite pane
        </button>
      </footer>
    </dialog>
  );
}
