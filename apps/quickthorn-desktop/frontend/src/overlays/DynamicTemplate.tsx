import { For } from "solid-js";

/** Emphasis only. Core supplies canonical text and owns every grammar rule. */
export function DynamicTemplate(props: { template: string }) {
  return <span class="favorites-picker__template"><For each={props.template.split(/(\{\{|\}\}|\{[^{}]*\})/g)}>{part =>
    part.startsWith("{") && part.endsWith("}") && part !== "{{" && part !== "}}"
      ? <span class="favorites-picker__token">{part}</span> : part
  }</For></span>;
}
