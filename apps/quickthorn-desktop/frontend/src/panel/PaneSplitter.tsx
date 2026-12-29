import { createPaneSplitterInteraction } from "./PaneSplitterInteraction";
import { MAX_SPLIT_PERCENT, MIN_SPLIT_PERCENT } from "./splitter";

interface PaneSplitterProps {
  value: number;
  onPreview: (percent: number) => void;
  onComplete: (percent: number) => void;
}

export function PaneSplitter(props: PaneSplitterProps) {
  const interaction = createPaneSplitterInteraction({
    getValue: () => props.value,
    onPreview: props.onPreview,
    onComplete: props.onComplete,
  });

  return (
    <div
      class="pane-separator"
      data-testid="pane-separator"
      role="separator"
      aria-label="Resize file panes"
      aria-orientation="vertical"
      aria-valuemin={MIN_SPLIT_PERCENT}
      aria-valuemax={MAX_SPLIT_PERCENT}
      aria-valuenow={props.value}
      aria-valuetext={props.value + "%"}
      tabindex="0"
      onPointerDown={interaction.onPointerDown}
      onPointerMove={interaction.onPointerMove}
      onPointerUp={interaction.onPointerUp}
      onPointerCancel={interaction.onPointerCancel}
      onKeyDown={interaction.onKeyDown}
      onDblClick={interaction.onDoubleClick}
    />
  );
}
