import {
  confirmableDeleteCommand,
  confirmationRequiredReason,
  confirmationRequiredTarget,
  type ChosenSetMark,
  type ConfirmDeleteRequest,
} from "./keys/confirmDelete";
import type { WithArchivePassword } from "./keys/archivePasswords";
import { requiresInlineRename, requiresNamePrompt } from "./keys/namePrompt";
import type { ChosenScope } from "./generated/api";
import { captureFolderContext, requiresHotlistPicker, showProjectPlacesFile } from "./overlays/hotlist";
import {
  opensFindPanelWithoutExecute,
  opensGitRevisionPickerWithoutExecute,
  opensGitWorktreePickerWithoutExecute,
  opensProjectPickerWithoutExecute,
  opensQuickMenuWithoutExecute,
} from "./overlays/routing";

interface ShellConfirmDeleteGate {
  mark: (tab: number | null) => ChosenSetMark;
  request: (request: ConfirmDeleteRequest, mark: ChosenSetMark) => boolean;
}

export interface ShellCommandRouteDependencies {
  execute: (id: string, args?: Record<string, unknown>) => Promise<unknown>;
  withArchivePassword?: WithArchivePassword;
  activeTab: () => number | null;
  confirmDelete: ShellConfirmDeleteGate;
  onExecuted: (id: string) => unknown;
  onNeedsName: (id: string) => void;
  /**
   * `file.rename` — open the row's inline editor through the same single
   * command-id entry point. Separate from {@link onNeedsName} because the
   * editor is anchored to a captured row and submits `RenameArgs`, not the
   * generic `NameArgs` dialog.
   */
  onNeedsRename: (id: string) => void | Promise<void>;
  onNeedsHotlist: () => void;
  onFailed: (message: string) => void;
}

export type ShellCommandRouteOutcome =
  | { kind: "executed" }
  | { kind: "needsName" }
  | { kind: "needsRename" }
  | { kind: "needsHotlist" }
  | { kind: "needsConfirmation" }
  | { kind: "failed" };

/** Bind shell dependencies once; palette and discoverability chrome share this caller. */
export function createShellCommandActivator(
  dependencies: ShellCommandRouteDependencies,
): (id: string, capture?: ChosenScope) => Promise<ShellCommandRouteOutcome> {
  return (id, capture) => routeShellCommand(id, dependencies, capture);
}

/** Route a command id chosen by shell chrome through one tested entry point. */
export async function routeShellCommand(
  id: string,
  dependencies: ShellCommandRouteDependencies,
  capture?: ChosenScope,
): Promise<ShellCommandRouteOutcome> {
  if (requiresHotlistPicker(id)) {
    dependencies.onNeedsHotlist();
    return { kind: "needsHotlist" };
  }
  // Rename first: it is an edit on one captured row, never a dialog. The
  // context menu, the palette and the fn-bar all reach this same branch.
  if (requiresInlineRename(id)) {
    await dependencies.onNeedsRename(id);
    return { kind: "needsRename" };
  }
  if (requiresNamePrompt(id)) {
    dependencies.onNeedsName(id);
    return { kind: "needsName" };
  }
  // Shell chrome invokes find.start with no args — open the panel, never
  // start a match-all walk (overlays/routing.ts, opensFindPanelWithoutExecute).
  if (
    opensFindPanelWithoutExecute(id)
    || opensQuickMenuWithoutExecute(id)
    || opensProjectPickerWithoutExecute(id)
    || opensGitRevisionPickerWithoutExecute(id)
    || opensGitWorktreePickerWithoutExecute(id)
  ) {
    dependencies.onExecuted(id);
    return { kind: "executed" };
  }

  const mark = dependencies.confirmDelete.mark(dependencies.activeTab());
  try {
    if (id === "hotlist.project_show_file") {
      const context = await captureFolderContext();
      await showProjectPlacesFile(context.source);
    } else {
      const execute = () => capture != null
        ? dependencies.execute(id, { capture })
        : dependencies.execute(id);
      if (dependencies.withArchivePassword) await dependencies.withArchivePassword(execute);
      else await execute();
    }
    await dependencies.onExecuted(id);
    return { kind: "executed" };
  } catch (err) {
    const target = confirmableDeleteCommand(id) ? confirmationRequiredTarget(err) : null;
    if (target !== null) {
      const reason = confirmationRequiredReason(err) ?? undefined;
      dependencies.confirmDelete.request({
        commandId: id, target, reason, ...(capture == null ? {} : { capture }),
      }, mark);
      return { kind: "needsConfirmation" };
    }
    dependencies.onFailed(err instanceof Error ? err.message : String(err));
    return { kind: "failed" };
  }
}
