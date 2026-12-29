import { createUniqueId, Match, Show, Switch } from "solid-js";
import { roleColors, type FileRole, type IconOptions } from "./iconSets";
import linea from "../../../../../docs/examples/linea-icons.json";
import offset from "../../../../../docs/examples/offset-icons.json";

const page = "M12 10Q12 5 17 5H37L52 20V54Q52 59 47 59H17Q12 59 12 54Z";
const frame = "M6 17Q6 10 13 10H51Q58 10 58 17V47Q58 54 51 54H13Q6 54 6 47Z";
const circle = "M59 32A27 27 0 1 1 5 32A27 27 0 1 1 59 32Z";
const shapes: Partial<Record<FileRole, string>> = {
  folder: "M5 17Q5 12 10 12H24L31 19H54Q59 19 59 24V47Q59 53 53 53H11Q5 53 5 47Z",
  archive: "M11 13Q11 7 17 7H47Q53 7 53 13V51Q53 57 47 57H17Q11 57 11 51Z",
  image: frame, code: frame, audio: circle, video: frame, application: frame, slides: frame,
  database: "M9 16C9 2 55 2 55 16V48C55 62 9 62 9 48Z",
};
const marks: Record<FileRole, string> = {
  folder: "M6 30H33L40 25H58",
  file: "M37 6V20H51",
  image: "M7 43L21 30 31 40 43 26 57 40M27 21A5 5 0 1 1 17 21A5 5 0 1 1 27 21Z",
  pdf: "M37 6V20H51M20 32H41M20 43H33",
  archive: "M25 12H31M33 20H39M25 28H31M27 37H38V48H27Z",
  code: "M21 23L12 32 21 41M43 23L52 32 43 41M36 17L28 47",
  audio: "M26 42V23L45 18V37M26 27L45 22M26 42A6 5 0 1 1 14 42A6 5 0 1 1 26 42M45 37A6 5 0 1 1 33 37A6 5 0 1 1 45 37",
  video: "M25 21L44 32 25 43Z",
  text: "M37 6V20H51M21 28H42M21 37H42M21 46H33",
  document: "M37 6V20H51M20 29L25 46 32 33 39 46 44 29",
  sheet: "M37 6V20H51M21 28H43V48H21ZM21 38H43M31 28V48",
  database: "M9 16C9 30 55 30 55 16M9 32C9 46 55 46 55 32",
  application: "M7 23H57M15 17H16M23 17H24M16 32L22 38 16 44M29 44H40",
  slides: "M17 43V36M27 43V28M37 43V21M47 43V33",
  font: "M37 6V20H51M20 48L31 23 43 48M24 40H39",
};

export function FileArtwork(props: {
  role: FileRole;
  options: IconOptions;
  large?: boolean;
  class?: string;
}) {
  const gradient = "icon-" + createUniqueId();
  const linePath = () => {
    switch (props.options.file_icon_set) {
      case "linea": return linea[props.role];
      case "offset": return offset[props.role];
      case "imported": return props.options.icon_pack[props.role];
    }
  };
  const prism = () => props.options.file_icon_set === "prism";
  const solid = () => props.options.file_icon_set === "solid";
  const tint = () => props.role === "folder" && props.options.folder_color;
  const color = () => tint() || (solid() ? "currentColor" : "var(--file-color-" + roleColors[props.role] + ")");
  const label = () => props.role === "pdf" && props.large;
  const detailed = () => prism() && props.large;
  const gradientFill = "url(#" + gradient + ")";
  const ink = () => prism() ? "white" : solid() ? "var(--surface-base)" : color();
  return (
    <svg class={props.class ?? "row__icon"} viewBox="0 0 64 64" aria-hidden="true"
      data-icon-role={props.role} data-icon-set={props.options.file_icon_set}
      fill="none" stroke-linejoin="round" stroke-linecap="round">
      <Show when={linePath()} fallback={<>
        <Show when={prism()}>
          <defs>
            <linearGradient id={gradient} x1="0" x2="0.28" y1="0" y2="1">
              <stop stop-color={tint() || "var(--file-color-" + roleColors[props.role] + ")"} />
              <stop offset="1" stop-color={"color-mix(in srgb, " + color() + " 64%, black)"} />
            </linearGradient>
          </defs>
        </Show>
        <path d={shapes[props.role] ?? page}
          fill={prism() ? gradientFill : color()}
          fill-opacity={prism() || solid() ? 1 : .08}
          stroke={prism() || solid() ? "none" : color()} stroke-width={props.large ? 3.6 : 5} />
        <Switch fallback={
          <path d={label() ? marks.file : marks[props.role]} stroke={ink()}
            stroke-width={props.large ? 3.6 : 4.8}
            fill={props.role === "video" ? ink() : "none"} />
        }>
          <Match when={prism() && props.role === "folder"}>
            <rect x="11" y="22" width="42" height="22" rx="3" fill="white" fill-opacity=".92"/>
            <path d="M3 31Q2 26 8 26H56Q62 26 61 31L58 49Q57 54 52 54H12Q7 54 6 49Z"
              fill={gradientFill} stroke={color()} stroke-width="1.5"/>
            <path d="M43 46H51" stroke="white" stroke-opacity=".8" stroke-width="3"/>
          </Match>
          <Match when={detailed() && props.role === "image"}>
            <rect x="7" y="11" width="50" height="42" rx="6" stroke="white" stroke-opacity=".9" stroke-width="3"/>
            <circle cx="21" cy="24" r="5" fill="var(--file-color-yellow)"/>
            <path d="M9 43L22 32 41 51H13Q9 51 9 47Z" fill="white" fill-opacity=".5"/>
            <path d="M20 51L42 25 55 40V47Q55 51 51 51Z" fill="black" fill-opacity=".42"/>
            <path d="M33 36L42 25 50 34 44 32 40 36 39 33Z" fill="white"/>
          </Match>
          <Match when={detailed() && props.role === "archive"}>
            <path d="M10 22H54M10 40H54" stroke="black" stroke-opacity=".36" stroke-width="3"/>
            <path d="M32 7V57" stroke="black" stroke-opacity=".44" stroke-width="15"/>
            <path d="M27 11H31M33 17H37M27 23H31M33 29H37" stroke="white" stroke-width="3.5"/>
            <rect x="26" y="34" width="12" height="16" rx="3" fill="var(--file-color-yellow)"/>
            <rect x="29" y="41" width="6" height="6" rx="1" fill="black" fill-opacity=".55"/>
          </Match>
          <Match when={detailed() && props.role === "code"}>
            <path d="M6 22H58V47Q58 54 51 54H13Q6 54 6 47Z" fill="black" fill-opacity=".54"/>
            <circle cx="14" cy="16" r="2" fill="white"/><circle cx="21" cy="16" r="2" fill="white"/>
            <path d={marks.code} transform="translate(4 12) scale(.87 .8)" stroke="white" stroke-width="4"/>
          </Match>
          <Match when={detailed() && props.role === "audio"}>
            <circle cx="32" cy="32" r="21" stroke="white" stroke-opacity=".3" stroke-width="2"/>
            <path d={marks.audio} stroke="white" fill="white" stroke-width="3"/>
          </Match>
          <Match when={detailed() && props.role === "video"}>
            <path d="M6 22H58" stroke="black" stroke-opacity=".45" stroke-width="3"/>
            <path d="M13 18L18 12M28 18L33 12M43 18L48 12" stroke="white" stroke-width="4"/>
            <path d={marks.video} transform="translate(0 6)" fill="white"/>
          </Match>
        </Switch>
        <Show when={label()}>
          <rect x="4" y="29" width="56" height="22" rx="3" fill={solid() ? "currentColor" : color()} />
          <text x="32" y="46" font-weight="800" text-anchor="middle" font-size="17" fill="var(--surface-base)">PDF</text>
        </Show>
      </>}>
        {(path) => <path d={path()} stroke={color()} stroke-width={props.large ? 3.5 : 5} />}
      </Show>
    </svg>
  );
}
