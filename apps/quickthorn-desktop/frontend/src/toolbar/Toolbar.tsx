/**
 * The app-owned toolbar (workspace-shell-redesign): back/forward/up, then
 * Files/Locations/Favorites/Quick view/Find files/Tools, then a flexible gap, then
 * Settings. Sits above the panes as the topmost app-owned chrome strip —
 * native OS decorations stay native (VISUAL-CONTRACT.md correction 7); this
 * draws only the client-area bar below them.
 *
 * DOM glue only, same split as `FunctionKeyBar.tsx`: every command id this
 * component knows about arrives as a prop typed out at the `main.tsx` call
 * site (`toolbarOverlayAccess.source.test.ts` asserts the wiring is visible
 * there, not buried in an opaque roster this component owns), and dispatch
 * is the caller's `onActivate` — main.tsx routes it through the same
 * `activateShellCommand` path the fn-bar and palette use. This component
 * owns no command truth, only which icon/label pairs with which prop.
 */
import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";

import type { CommandInfo } from "../generated/api";
import { pickerBindings } from "../overlays/pickerHint";
import type { PinnedToolbarAction } from "../overlays/userCommands";
import type { PhosphorIconName } from "../icons/phosphor";
import { ToolbarArtwork } from "../icons/ToolbarArtwork";
import { icons } from "../icons/iconSets";
import { SettingsPopover } from "./SettingsPopover";
import { ToolsPopover } from "./ToolsPopover";
import { clampSettingsPopoverBounds, type SettingsPopoverBounds } from "./settingsMenuGeometry";
import {
  SettingsMenuThemeController,
  type SettingsMenuThemeSnapshot,
} from "./settingsMenuTheme";
import {
  TOOLBAR_MENU_TEST_ID,
  type ToolbarMenuAction,
} from "./toolbarMenu";
import {
  clampToolsPopoverBounds,
  TOOLBAR_TOOLS_TEST_ID,
  toolbarToolsGroups,
  toolbarFilesGroups,
  GIT_CHANGES_TOOL_ID,
  SVN_CHANGES_TOOL_ID,
  withVcsChanges,
  type ToolbarToolsGroup,
} from "./toolsMenu";

/**
 * Test hook for the Find files control — the replacement handle for the
 * bottom bar's retired `fnbar-find-start`, since Find left the eight-action
 * shortcut roster for the toolbar. Every other control now carries one too;
 * the sweep landed with the final review's findings.
 */
export const TOOLBAR_FIND_TEST_ID = "toolbar-find-start";

/**
 * Test hook for Favorites (`hotlist.go`), owed by name rather than by the
 * sweep: the desktop-shell spec's "Toolbar action follows active context"
 * scenario needs a PRODUCT test that the toolbar's Favorites saves and opens
 * folders for the FOCUSED pane, and that test has to be able to click this
 * button on the real binary (`e2e/toolbar-active-context.spec.ts`). It took
 * New folder's slot on 2026-09-29 — New folder stays on F7 in the shortcut bar.
 */
export const TOOLBAR_HOTLIST_TEST_ID = "toolbar-hotlist-go";

export interface ToolbarProps {
  /** The live registry from `Query::Commands`; back/forward/up read their binding from it. */
  commands: readonly CommandInfo[];
  /** Ordered Settings/Help actions, already projected from the live registry. */
  menuItems: readonly ToolbarMenuAction[];
  /** Grouped Tools actions, already projected from the live registry (falls back to `commands`). */
  toolsItems?: readonly ToolbarToolsGroup[];
  /** Dispatch a command id through the shell's one gateway + routing. */
  onActivate: (id: string) => void;
  /** Open Settings directly in Appearance through the shared overlay route. */
  onOpenAppearance: () => void;
  onMenuOpenChange?: (open: boolean) => void;
  onThemeLateError?: (message: string) => void;
  onOpenQuickMenu?: (invoker: HTMLButtonElement, edge: "first" | "last") => void;
  quickMenuOpen?: boolean;
  favoritesPickerOpen?: boolean;
  backCommandId: string;
  forwardCommandId: string;
  upCommandId: string;
  locationsCommandId: string;
  hotlistCommandId: string;
  quickViewCommandId: string;
  findCommandId: string;
  onNewJunction?: () => void;
  onOpenGitChanges?: () => void;
  onOpenSvnChanges?: () => void;
  /** Optional pinned user/catalog actions rendered inline (max 4) plus overflow dropdown. */
  pinnedActions?: readonly PinnedToolbarAction[];
  pinnedOverflow?: readonly PinnedToolbarAction[];
  onActivatePinned?: (id: string) => void;
}

function Glyph(props: { name: PhosphorIconName; class?: string }) {
  return <ToolbarArtwork name={props.name} set={icons().toolbar_icon_set}
    class={props.class ? `toolbar__icon ${props.class}` : "toolbar__icon"} />;
}

/**
 * Icon-only back/forward/up (reference crop: no visible label, no visible key
 * cap). The binding still surfaces through `title`/`aria-label` — shell-
 * inventory.md §1.8 flags forward's `Alt+Right` default as a real binding the
 * toolbar must carry over, not silently drop; it just does not draw a cap
 * chip the way the eight-item fn-bar roster does.
 */
function NavButton(props: {
  icon: PhosphorIconName;
  label: string;
  keyCap: string;
  testId: string;
  onClick: () => void;
}) {
  const accessibleName = () => (props.keyCap ? `${props.label} (${props.keyCap})` : props.label);
  return (
    <button
      type="button"
      class="toolbar__nav-button"
      data-testid={props.testId}
      aria-label={accessibleName()}
      title={accessibleName()}
      onClick={props.onClick}
    >
      <Glyph name={props.icon} />
    </button>
  );
}

/**
 * icon + label + chevron; fires its one command directly (not a real submenu).
 *
 * The `aria-label`/`title` repeat the drawn word on purpose. Narrow windows
 * hide `.toolbar__label` (base.css, "toolbar width adaptation"), and
 * `display: none` takes the span out of the accessibility tree as well as the
 * paint — so without a name of its own this button would go from "Locations"
 * to an unnamed button at 55rem. Same name either way, so nothing changes for
 * a wide window.
 */
function GroupButton(props: {
  icon: PhosphorIconName;
  label: string;
  onClick: () => void;
  /** Stable test hook. Every toolbar control carries one. */
  testId: string;
}) {
  return (
    <button
      type="button"
      class="toolbar__group-button"
      data-testid={props.testId}
      aria-label={props.label}
      title={props.label}
      onClick={props.onClick}
    >
      <Glyph name={props.icon} />
      <span class="toolbar__label">{props.label}</span>
      <Glyph name="caretDown" class="toolbar__caret" />
    </button>
  );
}

function emptyThemeSnapshot(): SettingsMenuThemeSnapshot {
  return {
    read: "loading",
    write: "idle",
    current: null,
    highlight: null,
    pending: null,
    systemDarkTheme: "dark",
    background: "standard",
    readError: null,
    saveError: null,
    status: null,
  };
}

function initialPopoverBounds(): SettingsPopoverBounds {
  return clampSettingsPopoverBounds({
    trigger: { left: 0, top: 0, right: 0, bottom: 0 },
    viewport: { width: 1280, height: 800 },
  });
}

function initialToolsBounds(): SettingsPopoverBounds {
  return clampToolsPopoverBounds({
    trigger: { left: 0, top: 0, right: 0, bottom: 0 },
    viewport: { width: 1280, height: 800 },
  });
}

export function Toolbar(props: ToolbarProps) {
  const [menuOpen, setMenuOpen] = createSignal(false);
  const [actionMenu, setActionMenu] = createSignal<"files" | "tools" | null>(null);
  const [themeSnap, setThemeSnap] = createSignal(emptyThemeSnapshot());
  const [bounds, setBounds] = createSignal(initialPopoverBounds());
  const [actionBounds, setActionBounds] = createSignal(initialToolsBounds());
  const resolvedToolsItems = () =>
    withVcsChanges(
      props.toolsItems ?? toolbarToolsGroups(props.commands), !!props.onOpenGitChanges, !!props.onOpenSvnChanges,
    );
  const keyCapFor = (id: string) => {
    const command = props.commands.find(c => c.id === id);
    return (id === "hotlist.go" ? pickerBindings(command)[0] : command?.bindings[0]) ?? "";
  };
  const favoritesName = () => keyCapFor(props.hotlistCommandId) ? `Favorites (${keyCapFor(props.hotlistCommandId)})` : "Favorites";
  let menuRef: HTMLDivElement | undefined;
  let triggerRef: HTMLButtonElement | undefined;
  let popoverEl: HTMLDivElement | undefined;
  let filesTriggerRef: HTMLButtonElement | undefined;
  let toolsTriggerRef: HTMLButtonElement | undefined;
  let actionPopoverEl: HTMLDivElement | undefined;

  const themeController = new SettingsMenuThemeController({
    onChange: setThemeSnap,
    onLateError: (message) => props.onThemeLateError?.(message),
  });

  function updateBounds() {
    const rect = triggerRef?.getBoundingClientRect();
    setBounds(
      clampSettingsPopoverBounds({
        trigger: {
          left: rect?.left ?? 0,
          top: rect?.top ?? 0,
          right: rect?.right ?? 0,
          bottom: rect?.bottom ?? 0,
        },
        viewport: { width: window.innerWidth, height: window.innerHeight },
      }),
    );
  }

  function focusFirstPopoverControl() {
    const first = popoverEl?.querySelector<HTMLElement>("button, [role='radiogroup']");
    first?.focus();
  }

  /**
   * Close the menu and put focus back where it came from.
   *
   * Without the second half, dismissing an open menu drops focus to `<body>`
   * and a keyboard user loses their place in the toolbar entirely — the menu
   * items they were on are unmounted. Raised by the group-02a review, deferred
   * to group 3, and landed with the final review's findings.
   */
  function closeMenu(restoreFocus: boolean) {
    if (!menuOpen()) return;
    setMenuOpen(false);
    themeController.close();
    props.onMenuOpenChange?.(actionMenu() != null);
    // Drop the document listener here too, not only in `toggleMenu`. Escape
    // and choosing an item both close through this function, and without this
    // line the capture-phase handler outlived every one of them — harmless at
    // runtime, but it made the comment above and the test named "registers the
    // listener only while the menu is open" both untrue.
    document.removeEventListener("pointerdown", onDocumentPointerDown, true);
    window.removeEventListener("resize", updateBounds);
    if (restoreFocus) triggerRef?.focus();
  }

  /**
   * A click anywhere outside dismisses it, which is what every other menu on
   * this platform does — previously only Escape closed it, so a click on a
   * pane left an open menu floating over the listing.
   *
   * Bound on `document` in the CAPTURE phase and registered lazily, only while
   * the menu is open: a bubble-phase listener would race the trigger's own
   * click and reopen what it just closed. Focus is NOT restored here — the
   * pointer has already moved the user somewhere deliberately.
   */
  function onDocumentPointerDown(event: MouseEvent) {
    const target = event.target;
    if (target instanceof Node && menuRef?.contains(target)) return;
    closeMenu(false);
  }

  function toggleMenu() {
    if (menuOpen()) {
      closeMenu(false);
      return;
    }
    openMenu();
  }

  function onMenuFocusOut(event: FocusEvent) {
    const next = event.relatedTarget;
    if (next instanceof Node && menuRef?.contains(next)) return;
    closeMenu(false);
  }

  const actionTrigger = () => actionMenu() === "files" ? filesTriggerRef : toolsTriggerRef;

  function updateActionBounds() {
    const rect = actionTrigger()?.getBoundingClientRect();
    setActionBounds(
      clampToolsPopoverBounds({
        trigger: {
          left: rect?.left ?? 0,
          top: rect?.top ?? 0,
          right: rect?.right ?? 0,
          bottom: rect?.bottom ?? 0,
        },
        viewport: { width: window.innerWidth, height: window.innerHeight },
      }),
    );
  }

  function focusFirstActionControl() {
    const first = actionPopoverEl?.querySelector<HTMLElement>("button");
    first?.focus();
  }

  function closeActionMenu(restoreFocus: boolean) {
    if (actionMenu() == null) return;
    const trigger = actionTrigger();
    setActionMenu(null);
    props.onMenuOpenChange?.(menuOpen());
    document.removeEventListener("pointerdown", onActionDocumentPointerDown, true);
    window.removeEventListener("resize", updateActionBounds);
    if (restoreFocus) trigger?.focus();
  }

  function onActionDocumentPointerDown(event: MouseEvent) {
    const target = event.target;
    if (target instanceof Node && actionTrigger()?.parentElement?.contains(target)) return;
    closeActionMenu(false);
  }

  function openActionMenu(menu: "files" | "tools") {
    if (actionMenu() === menu) return;
    closeMenu(false);
    setActionMenu(menu);
    props.onMenuOpenChange?.(true);
    document.addEventListener("pointerdown", onActionDocumentPointerDown, true);
    window.addEventListener("resize", updateActionBounds);
    queueMicrotask(focusFirstActionControl);
  }

  function toggleActionMenu(menu: "files" | "tools") {
    if (actionMenu() === menu) {
      closeActionMenu(false);
      return;
    }
    openActionMenu(menu);
  }

  function onActionMenuFocusOut(event: FocusEvent) {
    const next = event.relatedTarget;
    if (event.currentTarget !== actionTrigger()?.parentElement) return;
    if (next instanceof Node && actionTrigger()?.parentElement?.contains(next)) return;
    closeActionMenu(false);
  }

  function openMenu() {
    if (menuOpen()) return;
    closeActionMenu(false);
    updateBounds();
    setMenuOpen(true);
    props.onMenuOpenChange?.(true);
    document.addEventListener("pointerdown", onDocumentPointerDown, true);
    window.addEventListener("resize", updateBounds);
    void themeController.open();
    queueMicrotask(focusFirstPopoverControl);
  }

  createEffect(() => {
    if (menuOpen()) updateBounds();
    if (actionMenu() != null) updateActionBounds();
  });

  onCleanup(() => document.removeEventListener("pointerdown", onDocumentPointerDown, true));
  onCleanup(() => document.removeEventListener("pointerdown", onActionDocumentPointerDown, true));
  onCleanup(() => window.removeEventListener("resize", updateBounds));
  onCleanup(() => window.removeEventListener("resize", updateActionBounds));

  function activate(id: string) {
    closeMenu(true);
    closeActionMenu(true);
    props.onActivate(id);
  }

  function openAppearance() {
    closeMenu(true);
    props.onOpenAppearance();
  }

  return (
    <div
      class="toolbar"
      role="toolbar"
      aria-label="Toolbar"
      data-testid="toolbar"
      onKeyDown={(event) => {
        if (event.key === "Escape" && menuOpen()) {
          event.stopPropagation();
          closeMenu(true);
        } else if (event.key === "Escape" && actionMenu() != null) {
          event.stopPropagation();
          closeActionMenu(true);
        }
      }}
    >
      <NavButton
        icon="arrowLeft"
        label="Back"
        testId="toolbar-nav-back"
        keyCap={keyCapFor(props.backCommandId)}
        onClick={() => activate(props.backCommandId)}
      />
      <NavButton
        icon="arrowRight"
        label="Forward"
        testId="toolbar-nav-forward"
        keyCap={keyCapFor(props.forwardCommandId)}
        onClick={() => activate(props.forwardCommandId)}
      />
      <NavButton
        icon="arrowUp"
        label="Up"
        testId="toolbar-nav-up"
        keyCap={keyCapFor(props.upCommandId)}
        onClick={() => activate(props.upCommandId)}
      />

      <span class="toolbar__divider" aria-hidden="true" />

      <div class="toolbar__menu" onFocusOut={onActionMenuFocusOut}>
        <button type="button" class="toolbar__group-button" ref={filesTriggerRef}
          data-testid="toolbar-files-menu" aria-label="Files" title="Files"
          aria-haspopup="dialog" aria-expanded={actionMenu() === "files"} aria-controls="toolbar-files-popover"
          onClick={() => toggleActionMenu("files")}
          on:keydown={event => {
            if (event.key === "Enter" || event.key === " " || event.key === "ArrowDown") {
              event.preventDefault();
              event.stopPropagation();
              if (!event.repeat) openActionMenu("files");
            }
          }}>
          <Glyph name="file" />
          <span class="toolbar__label">Files</span>
          <Glyph name="caretDown" class="toolbar__caret" />
        </button>
        <Show when={actionMenu() === "files"}>
          <ToolsPopover files groups={toolbarFilesGroups(props.commands, !!props.onNewJunction)}
            bounds={actionBounds()} popoverRef={el => { actionPopoverEl = el; }}
            onActivate={id => {
              if (id === "new-junction") {
                closeActionMenu(true);
                props.onNewJunction?.();
              } else activate(id);
            }} />
        </Show>
      </div>
      <GroupButton
        icon="dir"
        label="Locations"
        testId="toolbar-panel-drive-menu"
        onClick={() => activate(props.locationsCommandId)}
      />
      <div class="toolbar__favorites" role="group" aria-label="Favorites" data-favorite-drop="control">
        <button type="button" class="toolbar__group-button toolbar__favorites-body"
          data-testid={TOOLBAR_HOTLIST_TEST_ID} data-favorite-drop="control"
          aria-label={favoritesName()} title={favoritesName()}
          aria-haspopup="dialog" aria-expanded={props.favoritesPickerOpen ?? false}
          onClick={() => activate(props.hotlistCommandId)}
          on:keydown={event => {
            if (!event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey && (event.key === "Enter" || event.key === " ")) event.stopPropagation();
          }}>
          <Glyph name="star" /><span class="toolbar__label">Favorites</span>
        </button>
        <button type="button" class="toolbar__group-button toolbar__favorites-chevron"
          data-testid="toolbar-hotlist-quick-menu" aria-label="Favorites menu" title="Favorites menu"
          aria-haspopup="menu" aria-expanded={props.quickMenuOpen ?? false} aria-controls="favorites-quick-menu"
          onClick={event => props.onOpenQuickMenu?.(event.currentTarget, "first")}
          on:keydown={event => {
            if (["Enter", " ", "ArrowDown", "ArrowUp"].includes(event.key)) {
              event.preventDefault(); event.stopPropagation();
              props.onOpenQuickMenu?.(event.currentTarget, event.key === "ArrowUp" ? "last" : "first");
            }
          }}>
          <Glyph name="caretDown" class="toolbar__favorites-caret" />
        </button>
      </div>
      <GroupButton
        icon="eye"
        label="Quick view"
        testId="toolbar-view-quick-toggle"
        onClick={() => activate(props.quickViewCommandId)}
      />
      <GroupButton
        icon="magnifyingGlass"
        label="Find files"
        testId={TOOLBAR_FIND_TEST_ID}
        onClick={() => activate(props.findCommandId)}
      />
      <div class="toolbar__menu" onFocusOut={onActionMenuFocusOut}>
        <button
          type="button"
          class="toolbar__group-button"
          data-testid={TOOLBAR_TOOLS_TEST_ID}
          aria-haspopup="dialog"
          aria-expanded={actionMenu() === "tools"}
          aria-controls="toolbar-tools-popover"
          aria-label="Tools"
          title="Tools"
          ref={toolsTriggerRef}
          onClick={() => toggleActionMenu("tools")}
          onKeyDown={(event) => {
            if (event.key === "ArrowDown" && actionMenu() == null) {
              event.preventDefault();
              openActionMenu("tools");
            }
          }}
        >
          <Glyph name="wrench" />
          <span class="toolbar__label">Tools</span>
          <Glyph name="caretDown" class="toolbar__caret" />
        </button>
        <Show when={actionMenu() === "tools"}>
          <ToolsPopover
            groups={resolvedToolsItems()}
            bounds={actionBounds()}
            onActivate={(id) => {
              if (id === GIT_CHANGES_TOOL_ID || id === SVN_CHANGES_TOOL_ID) {
                closeActionMenu(true);
                const open = id === GIT_CHANGES_TOOL_ID ? props.onOpenGitChanges : props.onOpenSvnChanges;
                open?.();
              } else {
                activate(id);
              }
            }}
            popoverRef={(el) => {
              actionPopoverEl = el;
            }}
          />
        </Show>
      </div>

      <Show when={(props.pinnedActions?.length ?? 0) > 0}>
        <span class="toolbar__divider" aria-hidden="true" />
        <div class="toolbar__pinned" data-testid="toolbar-pinned-actions" role="group" aria-label="Pinned actions">
          <For each={props.pinnedActions ?? []}>
            {(item) => (
              <button
                type="button"
                class="toolbar__pinned-button"
                aria-label={item.label}
                title={item.title}
                data-testid={`toolbar-pin-${item.id}`}
                onClick={() => props.onActivatePinned?.(item.id)}
              >
                <span class="toolbar__pinned-label">{item.label}</span>
              </button>
            )}
          </For>
          <Show when={(props.pinnedOverflow?.length ?? 0) > 0}>
            <select
              class="toolbar__pinned-button toolbar__pinned-overflow"
              aria-label="More pinned actions"
              data-testid="toolbar-pinned-overflow"
              value=""
              onChange={(e) => {
                const chosen = e.currentTarget.value;
                e.currentTarget.value = "";
                if (chosen) props.onActivatePinned?.(chosen);
              }}
            >
              <option value="">More…</option>
              <For each={props.pinnedOverflow ?? []}>
                {(item) => <option value={item.id}>{item.label}</option>}
              </For>
            </select>
          </Show>
        </div>
      </Show>

      <span class="toolbar__spacer" aria-hidden="true" />

      <div class="toolbar__menu" ref={menuRef} onFocusOut={onMenuFocusOut}>
        {/* Named independently of the drawn word, like `GroupButton` — this one
            matters most, because with `ui.fn_bar_hidden` set it is the only
            route to Settings, Help and Themes. */}
        <button
          type="button"
          class="toolbar__group-button"
          data-testid={TOOLBAR_MENU_TEST_ID}
          aria-haspopup="dialog"
          aria-expanded={menuOpen()}
          aria-controls="toolbar-settings-popover"
          aria-label="Settings"
          title="Settings"
          ref={triggerRef}
          onClick={() => toggleMenu()}
          onKeyDown={(event) => {
            if (event.key === "ArrowDown" && !menuOpen()) {
              event.preventDefault();
              openMenu();
            }
          }}
        >
          <Glyph name="gear" />
          <span class="toolbar__label">Settings</span>
          <Glyph name="caretDown" class="toolbar__caret" />
        </button>
        <Show when={menuOpen()}>
          <SettingsPopover
            actions={props.menuItems}
            snapshot={themeSnap()}
            bounds={bounds()}
            controller={themeController}
            onActivate={activate}
            onOpenAppearance={openAppearance}
            popoverRef={(el) => {
              popoverEl = el;
            }}
          />
        </Show>
      </div>
    </div>
  );
}
