import { displayPath } from "../nativePath";
import { For, Show } from "solid-js";
import type { ProjectPlacesState } from "../generated/api";

/** Display only: execution always uses the captured context and opaque row ID. */
export function projectRootName(root?: string | null): string {
  return root?.split(/[/\\]/).filter(Boolean).at(-1) ?? "Project";
}

export function ProjectRootDetails(props: { root?: string | null }) {
  return <details><summary class="favorites-picker__section-label">Project · {projectRootName(props.root)}</summary>
    <Show when={props.root}>{root => <p class="favorites-picker__full-path" tabindex="0" aria-label="Project root path">{displayPath(root())}</p>}</Show>
  </details>;
}

export function ProjectPlacesNotice(props: { project?: ProjectPlacesState | null; onShowFile?: () => void; disabled?: boolean; menu?: boolean }) {
  return <>
    <Show when={props.project?.status === "pending"}><p class="favorites-picker__status" role="status" data-testid="project-pending">Checking project places…</p></Show>
    <Show when={props.project?.status === "invalid" || props.project?.status === "unavailable"}>
      <details class="favorites-picker__status favorites-picker__project-warning" data-testid="project-warning">
        <summary role={props.menu ? "menuitem" : undefined} tabindex={props.menu ? -1 : undefined}>Project places {props.project?.status === "invalid" ? "are invalid" : "are unavailable"}</summary>
        <Show when={props.project?.root}>{root => <p class="favorites-picker__full-path">{displayPath(root())}</p>}</Show>
        <ul><For each={props.project?.diagnostics ?? []}>{diagnostic => <li>
          {diagnostic.field}{diagnostic.index == null ? "" : ` · place ${diagnostic.index + 1}`}{diagnostic.line == null ? "" : ` · line ${diagnostic.line}`}: {diagnostic.message}
        </li>}</For></ul>
        <Show when={props.project?.file}><button type="button" role={props.menu ? "menuitem" : undefined} tabindex={props.menu ? -1 : undefined} class="favorites-picker__link" disabled={props.disabled} onClick={props.onShowFile}>Show places file</button></Show>
      </details>
    </Show>
  </>;
}
