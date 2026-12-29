/**
 * Viewport clamping for the Settings popover. Preferred 350 CSS px, 12px
 * inset, right-aligned with the trigger, internal scroll via max-height.
 */
export const SETTINGS_POPOVER_WIDTH_PX = 350;
export const SETTINGS_POPOVER_INSET_PX = 12;
export const SETTINGS_POPOVER_GAP_PX = 4;

export interface Rect {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

export interface ViewportSize {
  width: number;
  height: number;
}

export interface SettingsPopoverBounds {
  left: number;
  top: number;
  width: number;
  maxHeight: number;
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), Math.max(min, max));
}

export function clampSettingsPopoverBounds({
  trigger,
  viewport,
  preferredWidth = SETTINGS_POPOVER_WIDTH_PX,
  inset = SETTINGS_POPOVER_INSET_PX,
  gap = SETTINGS_POPOVER_GAP_PX,
}: {
  trigger: Rect;
  viewport: ViewportSize;
  preferredWidth?: number;
  inset?: number;
  gap?: number;
}): SettingsPopoverBounds {
  const availableWidth = Math.max(0, viewport.width - inset * 2);
  const width = Math.min(preferredWidth, availableWidth);
  const left = clamp(trigger.right - width, inset, viewport.width - inset - width);
  const top = clamp(trigger.bottom + gap, inset, viewport.height - inset);
  const maxHeight = Math.max(0, viewport.height - inset - top);
  return { left, top, width, maxHeight };
}
