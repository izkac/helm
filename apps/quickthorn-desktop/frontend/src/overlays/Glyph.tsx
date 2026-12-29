/**
 * One Phosphor path rendered as an inline `currentColor` SVG.
 *
 * Extracted from `SettingsOverlay.tsx`, which grew it first: the Keymap
 * section needs the same magnifier, close and reset glyphs, and two copies of
 * a four-line component drift apart. `aria-hidden` is not a choice per call
 * site — every glyph here decorates a control that already carries its own
 * accessible name, so none of them may be announced twice.
 */
import { PHOSPHOR_VIEWBOX, phosphorPaths, type PhosphorIconName } from "../icons/phosphor";

export function Glyph(props: { name: PhosphorIconName; class: string }) {
  return (
    <svg class={props.class} viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
      <path d={phosphorPaths[props.name]} />
    </svg>
  );
}
