import { Show } from "solid-js";
import type { IconSet } from "../generated/api";
import { PHOSPHOR_VIEWBOX, phosphorPaths, type PhosphorIconName } from "./phosphor";

type Drawing = { line: string; linea: string; offset: string; color: string; detail?: string };
const drawings: Partial<Record<PhosphorIconName, Drawing>> = {
  arrowLeft: { line: "M20 12H4M11 5L4 12L11 19", color: "blue",
    linea: "M15 5 8 12l7 7",
    offset: "M11 5l-8 7 8 7M3 12h16M15 5h6" },
  arrowRight: { line: "M4 12H20M13 5L20 12L13 19", color: "blue",
    linea: "M9 5l7 7-7 7",
    offset: "M13 5l8 7-8 7M21 12H5M3 19h6" },
  arrowUp: { line: "M12 20V4M5 11L12 4L19 11", color: "teal",
    linea: "M5 11l7-7 7 7M12 4v16",
    offset: "M4 10l8-7 8 7M12 3v14M5 22l14-3" },
  file: { line: "M5 2H14L20 8V22H5Z", detail: "M13 3V9H19M9 13H16M9 17H14", color: "blue",
    linea: "M5 4a1.5 1.5 0 0 1 1.5-1.5H14l5 5V20a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 5 20ZM14 3v5h5",
    offset: "M3 5l11-3 4 4v11L3 20ZM14 2v5l4-1M21 9v11L9 23" },
  dir: { line: "M2 5Q2 4 4 4H9L12 7H20Q22 7 22 9V18Q22 20 20 20H4Q2 20 2 18Z", detail: "M3 11H13L16 9H21", color: "orange",
    linea: "M2 7a2 2 0 0 1 2-2h5l3 3h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2Z",
    offset: "M2 18V5l6-2 4 3 7-2v5M2 18l4-7 16-3-3 11-14 2Z" },
  star: { line: "M12 2L15.2 8.5 22 9.5 17 14.5 18.3 21.5 12 18 5.7 21.5 7 14.5 2 9.5 8.8 8.5Z", color: "yellow",
    linea: "M12 2.5 15 9l7 .8-5.2 4.8 1.4 7L12 18l-6.2 3.6 1.4-7L2 9.8 9 9Z",
    offset: "M12 2l2.8 5.6L21 8.5 16.5 13l1.1 6.1L12 16l-5.6 3.1L7.5 13 3 8.5l6.2-.9ZM7 22l5-2.8 5 2.8" },
  eye: { line: "M1.5 12Q12 -3 22.5 12Q12 27 1.5 12Z", detail: "M15.5 12A3.5 3.5 0 1 1 8.5 12A3.5 3.5 0 1 1 15.5 12Z", color: "teal",
    linea: "M1.5 12q10.5-14 21 0-10.5 14-21 0ZM15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0Z",
    offset: "M1.5 11Q12-2 22.5 11 12 23 1.5 11ZM15 11a3 3 0 1 1-6 0 3 3 0 1 1 6 0ZM6 18q6 5 12 0" },
  magnifyingGlass: { line: "M17 10A7 7 0 1 1 3 10A7 7 0 1 1 17 10ZM15 15L22 22", detail: "M7 10Q7 7 10 7", color: "purple",
    linea: "M17.5 10.5a7 7 0 1 1-14 0 7 7 0 1 1 14 0ZM15.5 15.5 21 21",
    offset: "M16 9a7 7 0 1 1-14 0 7 7 0 1 1 14 0ZM14 14l7 7m-4-9 5 5" },
  wrench: { line: "M14 4Q16 2 20 3L16 7 18 9 22 5Q23 14 15 13L7 21Q3 23 2 18L11 9Q10 6 14 4Z", color: "orange",
    linea: "M20.9 6.8a6 6 0 0 1-7.5 7.5L7 20.7a2.6 2.6 0 0 1-3.7-3.7l6.4-6.4a6 6 0 0 1 7.5-7.5l-4 4 3.7 3.7Z",
    offset: "M10 10l-7 7 4 4 7-7h4l4-4V5l-5 5-3-3 5-5h-6l-3 4ZM7 17l2-2" },
  gear: { line: "M10 2H14L15 5 17 6 20 5 22 9 20 11V13L22 15 20 19 17 18 15 19 14 22H10L9 19 7 18 4 19 2 15 4 13V11L2 9 4 5 7 6 9 5Z", detail: "M15 12A3 3 0 1 1 9 12A3 3 0 1 1 15 12Z", color: "muted",
    linea: "M3 7h5m5 0h8M3 17h8m5 0h5M13 7a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0Zm3 10a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0Z",
    offset: "M12 2l9 5v10l-9 5-9-5V7ZM16 12a4 4 0 1 1-8 0 4 4 0 1 1 8 0ZM12 2v3m9 12-3-1.5M3 17l3-1.5" },
};

export function ToolbarArtwork(props: { name: PhosphorIconName; set: IconSet; class?: string }) {
  const shape = () => props.set === "system" ? undefined : drawings[props.name];
  const lineKey = () => {
    const set = props.set;
    return set === "linea" || set === "offset" ? set : "line";
  };
  const color = () => props.set === "prism" ? "var(--file-color-" + shape()?.color + ")" : "currentColor";
  return (
    <svg class={props.class} viewBox={shape() ? "0 0 24 24" : PHOSPHOR_VIEWBOX} data-toolbar-set={props.set}
      fill="currentColor" aria-hidden="true">
      <Show when={shape()} fallback={<path d={phosphorPaths[props.name]} />}>
        {(art) => (
          <g stroke={color()} stroke-linejoin="round" stroke-linecap="round"
            stroke-width={props.set === "solid" ? 2.5 : lineKey() === "line" ? 1.9 : 1.8}>
            <path d={art()[lineKey()]} fill={color()} fill-opacity={props.set === "solid" ? 1 : props.set === "prism" ? .26 : 0} />
            <path d={lineKey() === "line" ? art().detail : undefined} fill="none" stroke-width="1.8"
              stroke={props.set === "solid" ? "var(--surface-chrome)" : color()} />
          </g>
        )}
      </Show>
    </svg>
  );
}
