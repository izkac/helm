/**
 * Grouped Settings popover: routed actions, explicit themes, truthful
 * load/save status. Decision logic lives in `settingsMenuTheme.ts`.
 */
import { For, Show } from "solid-js";

import type { SystemDarkTheme, ThemeChoice } from "../generated/api";
import { themeLabel, themeSwatchPanes } from "../overlays/appearance";
import { PHOSPHOR_VIEWBOX, phosphorPaths, type PhosphorIconName } from "../icons/phosphor";
import {
  MORE_APPEARANCE_LABEL,
  MORE_APPEARANCE_TEST_ID,
  TOOLBAR_POPOVER_TEST_ID,
  TOOLBAR_THEME_LIST_TEST_ID,
  toolbarMenuItemTestId,
  toolbarThemeOptionTestId,
  type ToolbarMenuAction,
} from "./toolbarMenu";
import type { SettingsPopoverBounds } from "./settingsMenuGeometry";
import {
  LOADING_THEME_COPY,
  LOAD_THEME_ERROR_COPY,
  MENU_THEME_OPTIONS,
  menuThemeSubtitle,
  savingThemeDetail,
  savingThemeHeadline,
  type SettingsMenuThemeController,
  type SettingsMenuThemeSnapshot,
} from "./settingsMenuTheme";

function Glyph(props: { name: PhosphorIconName; class?: string }) {
  return (
    <svg
      class={props.class ?? "toolbar-popover__icon"}
      viewBox={PHOSPHOR_VIEWBOX}
      fill="currentColor"
      aria-hidden="true"
    >
      <path d={phosphorPaths[props.name]} />
    </svg>
  );
}

function ThemeSwatch(props: { id: ThemeChoice; systemDarkTheme: SystemDarkTheme }) {
  return (
    <span class="toolbar-popover__swatch" aria-hidden="true">
      <For each={themeSwatchPanes(props.id, props.systemDarkTheme)}>
        {(theme) => <span class="toolbar-popover__swatch-pane" data-theme={theme} />}
      </For>
    </span>
  );
}

export interface SettingsPopoverProps {
  actions: readonly ToolbarMenuAction[];
  snapshot: SettingsMenuThemeSnapshot;
  bounds: SettingsPopoverBounds;
  controller: SettingsMenuThemeController;
  onActivate: (id: string) => void;
  onOpenAppearance: () => void;
  popoverRef: (el: HTMLDivElement) => void;
}

export function SettingsPopover(props: SettingsPopoverProps) {
  const snap = () => props.snapshot;
  const themesReady = () => snap().read === "ready";

  function onThemeKeyDown(event: KeyboardEvent) {
    if (!themesReady()) return;
    if (event.key === "ArrowDown" || event.key === "ArrowRight") {
      event.preventDefault();
      props.controller.moveHighlight(1);
      return;
    }
    if (event.key === "ArrowUp" || event.key === "ArrowLeft") {
      event.preventDefault();
      props.controller.moveHighlight(-1);
      return;
    }
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      event.stopPropagation();
      void props.controller.commit();
    }
  }

  const saving = () => snap().write === "saving";
  const savingCurrent = () => snap().current;
  const savingPending = () => snap().pending;

  return (
    <div
      class="toolbar-popover"
      id="toolbar-settings-popover"
      role="region"
      aria-labelledby="toolbar-settings-title"
      data-testid={TOOLBAR_POPOVER_TEST_ID}
      ref={props.popoverRef}
      style={{
        left: `${props.bounds.left}px`,
        top: `${props.bounds.top}px`,
        width: `${props.bounds.width}px`,
        "max-height": `${props.bounds.maxHeight}px`,
      }}
    >
      <div class="toolbar-popover__body">
        <h2 class="toolbar-popover__title" id="toolbar-settings-title">
          Settings
        </h2>

        <For each={props.actions}>
          {(action) => (
            <button
              type="button"
              class="toolbar-popover__action"
              data-testid={toolbarMenuItemTestId(action.id)}
              onClick={() => props.onActivate(action.id)}
            >
              <Glyph name={action.icon} />
              <span class="toolbar-popover__action-title">{action.title}</span>
              <Show when={action.binding}>
                {(binding) => <span class="toolbar-popover__shortcut">{binding()}</span>}
              </Show>
            </button>
          )}
        </For>

        <div class="toolbar-popover__divider" role="separator" />

        <p class="toolbar-popover__heading" id="toolbar-theme-heading">
          Theme
        </p>

        <Show when={snap().read === "loading"}>
          <div class="toolbar-popover__status" data-testid="toolbar-theme-loading" aria-live="polite">
            <span class="toolbar-popover__spinner" aria-hidden="true" />
            {LOADING_THEME_COPY}
          </div>
        </Show>

        <Show when={snap().read === "read-error"}>
          <div
            class="toolbar-popover__error toolbar-popover__error--read"
            data-testid="toolbar-theme-read-error"
            role="alert"
          >
            <div class="toolbar-popover__error-copy">
              <Glyph name="warning" class="toolbar-popover__error-icon" />
              <p>{LOAD_THEME_ERROR_COPY}.</p>
            </div>
            <button
              type="button"
              class="toolbar-popover__retry"
              data-testid="toolbar-theme-retry"
              onClick={() => void props.controller.retry()}
            >
              Retry
            </button>
          </div>
        </Show>

        <Show when={themesReady()}>
          <div
            class="toolbar-popover__themes"
            role="radiogroup"
            aria-labelledby="toolbar-theme-heading"
            data-testid={TOOLBAR_THEME_LIST_TEST_ID}
            tabIndex={0}
            aria-disabled={saving() ? "true" : undefined}
            aria-activedescendant={
              snap().highlight ? `toolbar-theme-option-${snap().highlight}` : undefined
            }
            onKeyDown={onThemeKeyDown}
          >
            <For each={MENU_THEME_OPTIONS}>
              {(option) => {
                const checked = () => snap().current === option.id;
                const highlighted = () => snap().highlight === option.id;
                const pending = () => snap().pending === option.id && snap().write !== "idle";
                return (
                  <button
                    type="button"
                    role="radio"
                    id={`toolbar-theme-option-${option.id}`}
                    class="toolbar-popover__theme"
                    classList={{
                      "toolbar-popover__theme--checked": checked(),
                      "toolbar-popover__theme--highlight": highlighted(),
                      "toolbar-popover__theme--pending": pending(),
                    }}
                    aria-checked={checked()}
                    data-testid={toolbarThemeOptionTestId(option.id)}
                    onClick={() => void props.controller.commit(option.id)}
                  >
                    <span class="toolbar-popover__radio" aria-hidden="true">
                      <Show when={checked()}>
                        <Glyph name="check" class="toolbar-popover__radio-check" />
                      </Show>
                    </span>
                    <ThemeSwatch id={option.id} systemDarkTheme={snap().systemDarkTheme} />
                    <span class="toolbar-popover__theme-copy">
                      <span class="toolbar-popover__theme-name">{themeLabel(option.id, snap().background)}</span>
                      <span class="toolbar-popover__theme-sub">
                        {menuThemeSubtitle(option.id, snap().background)}
                      </span>
                    </span>
                    <Show when={pending() && snap().write === "saving"}>
                      <span class="toolbar-popover__badge">Pending</span>
                    </Show>
                    <Show when={checked() && snap().write === "saving"}>
                      <span class="toolbar-popover__badge toolbar-popover__badge--current">
                        Current
                      </span>
                    </Show>
                  </button>
                );
              }}
            </For>
          </div>
        </Show>

        <Show when={saving() && savingPending() && savingCurrent()}>
          <div class="toolbar-popover__status" data-testid="toolbar-theme-saving" aria-live="polite">
            <span class="toolbar-popover__spinner" aria-hidden="true" />
            <span class="toolbar-popover__status-copy">
              <span class="toolbar-popover__status-head">{savingThemeHeadline(savingPending()!, snap().background)}</span>
              <span class="toolbar-popover__status-detail">{savingThemeDetail(savingCurrent()!, snap().background)}</span>
            </span>
          </div>
        </Show>

        <Show when={snap().write === "save-error"}>
          <div
            class="toolbar-popover__error toolbar-popover__error--save"
            data-testid="toolbar-theme-save-error"
            role="alert"
          >
            <Glyph name="warning" class="toolbar-popover__error-icon" />
            <p>{snap().saveError}</p>
            <button
              type="button"
              class="toolbar-popover__retry"
              data-testid="toolbar-theme-retry"
              onClick={() => void props.controller.retry()}
            >
              Retry
            </button>
          </div>
        </Show>

        <div class="toolbar-popover__divider" role="separator" />

        <button
          type="button"
          class="toolbar-popover__more"
          data-testid={MORE_APPEARANCE_TEST_ID}
          onClick={() => props.onOpenAppearance()}
        >
          {MORE_APPEARANCE_LABEL}
          <Glyph name="caretRight" class="toolbar-popover__more-caret" />
        </button>
      </div>
    </div>
  );
}
