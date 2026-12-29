import { onCleanup, onMount } from "solid-js";
import type { PaneSide } from "../generated/api";
import { paneDriveMenuTestId } from "./paneTestIds";

// The same 24-unit artwork as the approved network prototype.
const shapes = {
  grid: () => <><rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/></>,
  net: () => <><rect x="8" y="2" width="8" height="6" rx="1"/><path d="M12 8v4M5 16v-4h14v4"/><rect x="2" y="16" width="6" height="5" rx="1"/><rect x="16" y="16" width="6" height="5" rx="1"/></>,
  server: () => <><rect x="3" y="3" width="18" height="8" rx="2" fill="currentColor" fill-opacity=".08"/><rect x="3" y="13" width="18" height="8" rx="2" fill="currentColor" fill-opacity=".08"/><path d="M6.5 7h1M6.5 17h1M14 7h3M14 17h3"/></>,
  drive: () => <><path d="M2 14l3-9h14l3 9M6 17h.5M10 17h.5"/><rect x="2" y="13" width="20" height="7" rx="2"/></>,
  terminal: () => <><rect x="2" y="4" width="20" height="16" rx="2" fill="currentColor" fill-opacity=".09"/><path d="m6 9 3 3-3 3m6 0h5"/></>,
  folder: () => <><path d="M2 7V5a1 1 0 0 1 1-1h6l2 3h10a1 1 0 0 1 1 1v11H2z" fill="currentColor" fill-opacity=".15"/><path d="M2 10h20"/></>,
  share: () => <><path d="M3 16H2V5h7l2 2h11v9h-1" fill="currentColor" fill-opacity=".12"/><path d="M2 10h20M12 14v4M6 20v-2h12v2M4 21h4m8 0h4"/></>,
  search: () => <><circle cx="10.5" cy="10.5" r="7"/><path d="m16 16 5 5"/></>,
  down: () => <><path d="m5 9 7 7 7-7"/></>,
  back: () => <><path d="M20 12H4m7-7-7 7 7 7"/></>,
  next: () => <><path d="m9 6 6 6-6 6"/></>,
  plus: () => <><path d="M5 12h14M12 5v14"/></>,
  ok: () => <><circle cx="12" cy="12" r="9"/><path d="m8 12 3 3 5-6"/></>,
  lock: () => <><rect x="5" y="10" width="14" height="11" rx="2"/><path d="M8 10V7a4 4 0 0 1 8 0v3M12 14v3"/></>,
  alert: () => <><circle cx="12" cy="12" r="9"/><path d="M12 7v6m0 3v.2"/></>,
  refresh: () => <><path d="M20 6v5h-5m5 0a8 8 0 1 0-1.6 6"/></>,
  pin: () => <><path d="m14 3 7 7-3 1-4 5-1 4-9-9 4-1 5-4zM8 16l-5 5"/></>,
  edit: () => <><path d="m3 21 5-1L21 7l-4-4L4 16zM14 6l4 4"/></>,
};

export function NetworkIcon(props: { name: keyof typeof shapes }) {
  return <svg class="net-icon" data-icon={props.name} aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor"
    stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">{shapes[props.name]()}</svg>;
}

export function NetworkHeader(props: { side: PaneSide; title: string; onPlaces?: () => void }) {
  return <header class="net-top">
    <button type="button" class="net-places" data-testid={paneDriveMenuTestId(props.side)} onClick={props.onPlaces}><NetworkIcon name="grid" /> Locations <NetworkIcon name="down" /></button>
    <strong><NetworkIcon name="net" />{props.title}</strong>
    <span>{props.side === "left" ? "Left" : "Right"} pane</span>
  </header>;
}

export function NetworkFooter(props: { side: PaneSide; count?: string }) {
  return <footer class="net-foot">
    <span><b>↑ ↓</b> Choose</span><span><b>Enter</b> Open</span><span><b>Esc</b> Back</span>
    {props.count && <span class="net-count">{props.count}</span>}
    <span><b>{props.side === "left" ? "Alt + F1" : "Alt + F2"}</b> Locations</span>
  </footer>;
}

// Keep native dialog focus, Escape and modality. Fit the sheet over the
// invoking pane even after a resize. Very narrow panes need a wider sheet.
export function positionNetworkSheet(dialog: () => HTMLDialogElement | undefined, side: () => PaneSide | undefined) {
  onMount(() => {
    const node = dialog();
    const pane = document.querySelector<HTMLElement>(`.pane[data-side="${side()}"]`);
    if (!node || !pane || !side() || typeof ResizeObserver === "undefined") return;
    function fit() {
      if (!node || !pane) return;
      const rect = pane.getBoundingClientRect();
      if (!rect.width || !rect.height) return;
      const top = pane.querySelector(".tabstrip")?.getBoundingClientRect().bottom ?? rect.top;
      const width = Math.min(innerWidth, Math.max(rect.width, 420));
      const height = Math.min(innerHeight, Math.max(rect.bottom - top, 400));
      Object.assign(node.style, {
        left: Math.max(0, Math.min(rect.left, innerWidth - width)) + "px",
        top: Math.max(0, Math.min(top, innerHeight - height)) + "px",
        width: width + "px", height: height + "px",
      });
    }
    fit();
    const observer = new ResizeObserver(fit);
    observer.observe(pane);
    window.addEventListener("resize", fit);
    onCleanup(() => { observer.disconnect(); window.removeEventListener("resize", fit); });
  });
}
