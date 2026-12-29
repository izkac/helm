import { createSignal, createUniqueId, onCleanup, onMount, Show, splitProps } from "solid-js";
import { FolderTree, type FolderTreeProps } from "./FolderTree";

const MIN_WIDTH = 112;
const MAX_WIDTH = 360;

export function FolderTreeColumn(props: FolderTreeProps & {
  width?: number;
  onWidth: (width: number) => void;
}) {
  const [column, tree] = splitProps(props, ["width", "onWidth"]);
  const treeId = createUniqueId();
  const [visibleWidth, setVisibleWidth] = createSignal<number>();
  const defaultWidth = () => tree.side ? (window.matchMedia?.("(max-width: 64rem)").matches ? 166 : 204) : 224;
  let slot!: HTMLDivElement;
  let drag: { x: number; width: number } | undefined;
  const resize = (width: number) => column.onWidth(Math.round(Math.min(MAX_WIDTH, Math.max(MIN_WIDTH, width))));
  onMount(() => {
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => {
      const width = Math.round(slot.getBoundingClientRect().width);
      setVisibleWidth(width || undefined);
    });
    observer.observe(slot);
    onCleanup(() => observer.disconnect());
  });
  return (
    <div class="folder-tree-slot" ref={slot} style={{ "--tree-width": column.width == null ? undefined : `${column.width}px` }}>
      <FolderTree {...tree} treeId={treeId} />
      <Show when={!tree.temporary}>
        <div class="folder-tree-slot__separator" role="separator" aria-label={tree.side ? `Resize ${tree.side} folder tree` : "Resize shared folder tree"}
          aria-controls={treeId}
          aria-orientation="vertical" aria-valuemin={MIN_WIDTH} aria-valuemax={MAX_WIDTH}
          aria-valuenow={visibleWidth() ?? column.width ?? defaultWidth()} tabindex={0}
          onPointerDown={event => {
            if (event.button !== 0) return;
            drag = { x: event.clientX, width: slot.getBoundingClientRect().width };
            event.currentTarget.setPointerCapture(event.pointerId);
          }}
          onPointerMove={event => { if (drag) resize(drag.width + event.clientX - drag.x); }}
          onLostPointerCapture={() => { drag = undefined; }}
          onKeyDown={event => {
            if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
            event.preventDefault();
            event.stopPropagation();
            resize(slot.getBoundingClientRect().width + (event.key === "ArrowLeft" ? -12 : 12));
          }}
        />
      </Show>
    </div>
  );
}
