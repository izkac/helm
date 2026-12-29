/**
 * Grouped Files and Tools popovers with actions projected from
 * the live command registry, reusing `.toolbar-popover*` surfaces and tokens.
 */
import { For, Show } from "solid-js";

import { PHOSPHOR_VIEWBOX, phosphorPaths, type PhosphorIconName } from "../icons/phosphor";
import type { SettingsPopoverBounds } from "./settingsMenuGeometry";
import {
  TOOLBAR_TOOLS_POPOVER_TEST_ID,
  toolbarToolsItemTestId,
  type ToolbarToolsGroup,
} from "./toolsMenu";

function Glyph(props: { name: PhosphorIconName; class?: string }) {
  return (
    <svg
      class={props.class ?? "toolbar-popover__icon"}
      viewBox={PHOSPHOR_VIEWBOX}
      fill="currentColor"
      aria-hidden="true"
    >
      <path d={phosphorPaths[props.name]} />
    </svg>
  );
}

export interface ToolsPopoverProps {
  files?: boolean;
  groups: readonly ToolbarToolsGroup[];
  bounds: SettingsPopoverBounds;
  onActivate: (id: string) => void;
  popoverRef: (el: HTMLDivElement) => void;
}

export function ToolsPopover(props: ToolsPopoverProps) {
  let rootEl: HTMLDivElement | undefined;
  const prefix = () => props.files ? "toolbar-files" : "toolbar-tools";

  function moveFocus(delta: number) {
    const items = Array.from(
      rootEl?.querySelectorAll<HTMLButtonElement>("button.toolbar-popover__action") ?? [],
    );
    if (items.length === 0) return;
    const current = items.indexOf(document.activeElement as HTMLButtonElement);
    const next =
      current === -1
        ? delta > 0
          ? 0
          : items.length - 1
        : (current + delta + items.length) % items.length;
    items[next]?.focus();
  }

  function focusEdge(edge: "first" | "last") {
    const items = Array.from(
      rootEl?.querySelectorAll<HTMLButtonElement>("button.toolbar-popover__action") ?? [],
    );
    if (items.length === 0) return;
    (edge === "first" ? items[0] : items[items.length - 1])?.focus();
  }

  function onKeyDown(event: KeyboardEvent) {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      moveFocus(1);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      moveFocus(-1);
    } else if (event.key === "Home") {
      event.preventDefault();
      focusEdge("first");
    } else if (event.key === "End") {
      event.preventDefault();
      focusEdge("last");
    }
  }

  return (
    <div
      class="toolbar-popover"
      classList={{ "toolbar-popover--files": props.files }}
      id={`${prefix()}-popover`}
      role={props.files ? "dialog" : "region"}
      aria-labelledby={`${prefix()}-title`}
      data-testid={props.files ? "toolbar-files-popover" : TOOLBAR_TOOLS_POPOVER_TEST_ID}
      ref={(el) => {
        rootEl = el;
        props.popoverRef(el);
      }}
      onKeyDown={onKeyDown}
      style={{
        left: `${props.bounds.left}px`,
        top: `${props.bounds.top}px`,
        width: `${props.bounds.width}px`,
        "max-height": `${props.bounds.maxHeight}px`,
      }}
    >
      <div class="toolbar-popover__body">
        <h2 class="toolbar-popover__title" id={`${prefix()}-title`}>
          {props.files ? "Files" : "Tools"}
        </h2>

        <For each={props.groups}>
          {(group, index) => (
            <>
              <Show when={index() > 0}>
                <div class="toolbar-popover__divider" role="separator" />
              </Show>
              <p class="toolbar-popover__heading">{group.heading}</p>
              <For each={group.actions}>
                {(action) => (
                  <button
                    type="button"
                    class="toolbar-popover__action"
                    data-testid={props.files ? `toolbar-files-menu-${action.id.replace(/[._]/g, "-")}` : toolbarToolsItemTestId(action.id)}
                    onClick={() => props.onActivate(action.id)}
                  >
                    <Glyph name={action.icon} />
                    <span class="toolbar-popover__action-title">{action.title}</span>
                    <Show when={action.badge}>
                      {(badge) => <span class="toolbar-popover__shortcut" data-testid="tools-managed-badge">{badge()}</span>}
                    </Show>
                    <Show when={action.binding}>
                      {(binding) => <span class="toolbar-popover__shortcut">{binding()}</span>}
                    </Show>
                  </button>
                )}
              </For>
            </>
          )}
        </For>
      </div>
    </div>
  );
}
