import { createSignal, For, onCleanup, Show } from "solid-js";
import type { PaneViewMode } from "../generated/api";
import { PHOSPHOR_VIEWBOX, phosphorPaths } from "../icons/phosphor";
import { crumbMenuStep } from "./breadcrumbFit";

const views = {
  details: {
    label: "Details",
    path: "M32 48h32v32H32zM88 56h136v16H88zM32 112h32v32H32zM88 120h136v16H88zM32 176h32v32H32zM88 184h136v16H88z",
  },
  compact: { label: "Compact", path: "M24 40h92v20H24zM140 40h92v20h-92zM24 92h92v20H24zM140 92h92v20h-92zM24 144h92v20H24zM140 144h92v20h-92zM24 196h92v20H24zM140 196h92v20h-92z" },
  tiles: { label: "Tiles", path: "M24 36h76v76H24zM124 44h108v18H124zM124 84h72v18h-72zM24 144h76v76H24zM124 152h108v18H124zM124 192h72v18h-72z" },
  thumbnails: { label: "Thumbnails", path: phosphorPaths.squaresFour },
  timeline: { label: "Timeline", path: "M40 24h40v40H68v44h12v40H68v44h12v40H40v-40h12v-44H40v-40h12V64H40zM104 36h128v16H104zm0 84h88v16h-88zm0 84h112v16H104z" },
  grouped: { label: "Grouped", path: "M24 28h208v28H24zM60 76h146v16H60zM60 106h110v16H60zM24 146h208v28H24zM60 194h146v16H60z" },
  space_usage: { label: "Space usage", path: "M24 40h208v36H24zM24 110h140v36H24zM24 180h84v36H24z" },
} satisfies Record<PaneViewMode, { label: string; path: string }>;
const modes = Object.keys(views) as PaneViewMode[];

export function PaneViewPicker(props: {
  id: string;
  pane: string;
  mode: PaneViewMode;
  local: boolean;
  onChoose: (mode: PaneViewMode) => void;
}) {
  const available = () => props.local ? modes : modes.filter(mode => mode !== "space_usage");
  const [open, setOpen] = createSignal(false);
  let trigger!: HTMLButtonElement;
  let menu: HTMLDivElement | undefined;
  function close() {
    setOpen(false);
    document.removeEventListener("pointerdown", outside, true);
  }
  function outside(event: PointerEvent) {
    if (!trigger.contains(event.target as Node) && !menu?.contains(event.target as Node)) close();
  }
  onCleanup(close);
  function show() {
    setOpen(true);
    document.addEventListener("pointerdown", outside, true);
    queueMicrotask(() => {
      if (open()) menu?.querySelector<HTMLButtonElement>('[aria-checked="true"]')?.focus();
    });
  }
  return <>
    <button type="button" class="panel__view-picker" ref={trigger} data-testid={props.id}
      aria-label={`${props.pane} view, ${views[props.mode].label}`}
      title={`Change view (${views[props.mode].label})`}
      aria-haspopup="menu" aria-expanded={open()} aria-controls={open() ? props.id + "-menu" : undefined}
      onClick={() => open() ? close() : show()}
      on:keydown={event => {
        if (!["Enter", " ", "ArrowDown", "ArrowUp"].includes(event.key)) return;
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) show();
      }}>
      <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true"><path d={views[props.mode].path} /></svg>
      <svg class="panel__favorites-chevron" viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true"><path d={phosphorPaths.caretDown} /></svg>
    </button>
    <Show when={open()}>
      <div ref={menu} class="panel__breadcrumb-menu panel__view-menu" id={props.id + "-menu"}
        role="menu" aria-label={`${props.pane} view`}
        onFocusOut={event => {
          if (event.relatedTarget !== trigger && !menu?.contains(event.relatedTarget as Node | null)) close();
        }}>
        <For each={available()}>{(mode, index) =>
          <button type="button" role="menuitemradio" aria-checked={props.mode === mode} tabIndex={-1}
            class="panel__breadcrumb-menu-item"
            onClick={() => { close(); props.onChoose(mode); }}
            on:keydown={event => {
              event.stopPropagation();
              const next = crumbMenuStep(event.key, index(), available().length);
              if (next != null) {
                event.preventDefault();
                menu?.querySelectorAll("button")[next]?.focus();
              } else if (event.key === "Escape") {
                event.preventDefault();
                close();
                trigger.focus();
              } else if (event.key === "Enter" || event.key === " ") {
                event.preventDefault();
                if (!event.repeat) event.currentTarget.click();
              }
            }}>
            <svg viewBox={PHOSPHOR_VIEWBOX} aria-hidden="true"><path d={views[mode].path} /></svg>
            {views[mode].label}
            <svg viewBox={PHOSPHOR_VIEWBOX} aria-hidden="true">
              <Show when={props.mode === mode}><path d={phosphorPaths.check} /></Show>
            </svg>
          </button>
        }</For>
      </div>
    </Show>
  </>;
}
