import { createEffect, createMemo, createSignal, For, onCleanup, onMount } from "solid-js";
import { Portal } from "solid-js/web";

import {
  handleContextMenuKey,
  openContextMenuController,
} from "./contextMenuKeyboard";
import {
  clampContextMenuPosition,
  type FixedPosition,
  type Point,
} from "./contextMenuGeometry";
import {
  CONTEXT_MENU_TEST_ID,
  type ContextMenuCommand,
  type ContextMenuEntry,
} from "./contextMenuModel";
import { formatContextMenuScope } from "./contextMenuOrchestration";
import type { ContextScope } from "../generated/api";

export interface ContextMenuProps {
  anchor: Point;
  entries: readonly ContextMenuEntry[];
  origin: HTMLElement;
  scope?: Pick<ContextScope, "name" | "count">;
  scopeCaption?: string;
  onActivate: (id: string, command: ContextMenuCommand) => void;
  onDismiss: () => void;
}

const VIEWPORT_INSET = 8;

export function ContextMenu(props: ContextMenuProps) {
  const entries = createMemo(() => props.entries);
  const commands = createMemo(() =>
    entries().filter((entry): entry is ContextMenuCommand => entry.kind === "command"));
  const [keyboard, setKeyboard] = createSignal(openContextMenuController(commands().length));
  const [position, setPosition] = createSignal<FixedPosition>({
    left: props.anchor.x,
    top: props.anchor.y,
  });
  const [measured, setMeasured] = createSignal(false);
  const itemRefs: HTMLButtonElement[] = [];
  let menu!: HTMLDivElement;

  function dismiss(restoreFocus = false) {
    const origin = restoreFocus ? props.origin : null;
    props.onDismiss();
    if (origin) window.requestAnimationFrame(() => origin.focus());
  }

  function activate(command: ContextMenuCommand) {
    if (command.disabledReason != null) return;
    props.onActivate(command.id, command);
    props.onDismiss();
  }

  function place(reveal: boolean) {
    const bounds = menu.getBoundingClientRect();
    setPosition(
      clampContextMenuPosition({
        anchor: props.anchor,
        menu: { width: bounds.width, height: bounds.height },
        viewport: { width: window.innerWidth, height: window.innerHeight },
        inset: VIEWPORT_INSET,
      }),
    );
    if (reveal) setMeasured(true);
  }

  createEffect(() => {
    const index = keyboard().focusedIndex;
    if (index != null) queueMicrotask(() => itemRefs[index]?.focus());
  });

  onMount(() => {
    // Portal children can mount before WebKit has completed their first layout,
    // and the popup width can change once its first clamped position lands.
    // Keep it hidden for that first move, then remeasure and reveal next frame.
    let placementFrame = 0;
    const schedulePlacement = () => {
      window.cancelAnimationFrame(placementFrame);
      placementFrame = window.requestAnimationFrame(() => {
        place(false);
        placementFrame = window.requestAnimationFrame(() => {
          place(true);
          itemRefs[keyboard().focusedIndex ?? -1]?.focus();
        });
      });
    };
    schedulePlacement();
    const onResize = () => schedulePlacement();
    const onScroll = () => props.onDismiss();
    const onPointerDown = (event: PointerEvent) => {
      if (!menu.contains(event.target as Node)) props.onDismiss();
    };
    const onFocusIn = () => {
      queueMicrotask(() => {
        if (!menu.contains(document.activeElement)) props.onDismiss();
      });
    };

    window.addEventListener("resize", onResize);
    window.addEventListener("scroll", onScroll, true);
    document.addEventListener("pointerdown", onPointerDown, true);
    document.addEventListener("focusin", onFocusIn);
    onCleanup(() => {
      window.cancelAnimationFrame(placementFrame);
      window.removeEventListener("resize", onResize);
      window.removeEventListener("scroll", onScroll, true);
      document.removeEventListener("pointerdown", onPointerDown, true);
      document.removeEventListener("focusin", onFocusIn);
    });
  });

  return (
    <Portal>
      <div
        ref={menu}
        class="context-menu"
        role="menu"
        data-testid={CONTEXT_MENU_TEST_ID}
        style={{
          position: "fixed",
          left: `${position().left}px`,
          top: `${position().top}px`,
          visibility: measured() ? "visible" : "hidden",
        }}
        onContextMenu={(event) => event.preventDefault()}
        onKeyDown={(event) => {
          const result = handleContextMenuKey(keyboard(), event.key, commands().length);
          if (result.state !== keyboard() || result.request != null) {
            event.preventDefault();
            event.stopPropagation();
          }
          setKeyboard(result.state);
          if (result.request?.type === "close") dismiss(true);
          if (result.request?.type === "activate") {
            const command = commands()[result.request.index];
            if (command != null) activate(command);
          }
        }}
      >
        {props.scope != null ? (
          <div class="context-menu__scope" data-testid="context-menu-scope">
            {props.scopeCaption ?? formatContextMenuScope(props.scope)}
          </div>
        ) : null}
        <For each={entries()}>
          {(entry) => {
            if (entry.kind === "separator") {
              return (
                <div
                  class="context-menu__separator"
                  role="separator"
                  data-testid={entry.testId}
                />
              );
            }
            const commandIndex = () => commands().indexOf(entry);
            return (
              <button
                ref={(element) => {
                  itemRefs[commandIndex()] = element;
                }}
                type="button"
                class="context-menu__item"
                role="menuitem"
                data-testid={entry.testId}
                aria-disabled={entry.disabledReason != null ? "true" : undefined}
                title={entry.disabledReason}
                tabindex={keyboard().focusedIndex === commandIndex() ? 0 : -1}
                onPointerMove={() => setKeyboard({ focusedIndex: commandIndex() })}
                onClick={() => activate(entry)}
              >
                <span class="context-menu__label">{entry.title}</span>
                {entry.disabledReason != null ? (
                  <span class="context-menu__reason">{entry.disabledReason}</span>
                ) : null}
                <span class="context-menu__shortcut">{entry.shortcut}</span>
              </button>
            );
          }}
        </For>
      </div>
    </Portal>
  );
}
