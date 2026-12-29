import { batch, createSignal } from "solid-js";
import type { PaneChromeSnapshot, WindowResult } from "../generated/api";
import type { WindowRequest } from "./window";

interface StoredChromeProjection {
  tab: number;
  chrome: PaneChromeSnapshot;
}

interface StoredWindowProjection {
  tab: number;
  window: WindowResult;
  held: WindowRequest;
}

interface StoredDraft {
  tab: number;
  value: string;
  /** The user typed this and core has not committed it yet. */
  dirty: boolean;
}

/** Keeps a mounted panel's last projection visible only for its owning tab. */
export function createTabBoundPanelProjection(activeTab: () => number) {
  const [storedChrome, setStoredChrome] = createSignal<StoredChromeProjection | null>(null);
  const [storedWindow, setStoredWindow] = createSignal<StoredWindowProjection | null>(null);
  const [storedDraft, setStoredDraft] = createSignal<StoredDraft | null>(null);
  return {
    chrome: () => {
      const value = storedChrome();
      return value?.tab === activeTab() ? value.chrome : null;
    },
    window: () => {
      const value = storedWindow();
      return value?.tab === activeTab() ? value.window : null;
    },
    held: () => {
      const value = storedWindow();
      return value?.tab === activeTab() ? value.held : null;
    },
    draft: () => {
      const value = storedDraft();
      return value?.tab === activeTab() ? value.value : "";
    },
    editDraft(value: string): void {
      setStoredDraft({ tab: activeTab(), value, dirty: true });
    },
    publish(tab: number, chrome: PaneChromeSnapshot, window: WindowResult, held: WindowRequest, chromeFresh = true): void {
      if (tab !== activeTab()) return;
      batch(() => {
        const previousChrome = storedChrome();
        if (previousChrome?.tab !== tab || previousChrome.chrome !== chrome) {
          setStoredChrome({ tab, chrome });
        }
        setStoredWindow({ tab, window, held });
        if (chromeFresh) {
          // The committed filter replaces the draft — UNLESS the user has
          // typed something core has not caught up with. Filter commits are
          // debounced and serialized behind other commands, so a fresh
          // projection routinely lands mid-word carrying the OLD committed
          // filter; overwriting then eats the user's keystrokes. The draft
          // turns clean the moment a commit matches it.
          const committed = chrome.filter ?? "";
          setStoredDraft((previous) => {
            if (previous?.tab === tab && previous.dirty && previous.value !== committed) {
              return previous;
            }
            return { tab, value: committed, dirty: false };
          });
        }
      });
    },
    publishChrome(tab: number, chrome: PaneChromeSnapshot): boolean {
      const value = storedWindow();
      if (tab !== activeTab() || value?.tab !== tab) return false;
      setStoredChrome({ tab, chrome });
      return true;
    },
  };
}
