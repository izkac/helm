import { describe, expect, it, vi } from "vitest";
import type {
  CommandInfo,
  ContextScope,
  QueryResult,
  UserCommandRunOutcome,
  UserCommandSnapshot,
} from "../generated/api";
import { projectContextMenu } from "../context-menu/contextMenuModel";
import { folderMenuAction, projectFolderContextMenu } from "../context-menu/folderContextMenu";
import { ChordResolver } from "../keys/resolver";
import {
  MAX_INLINE_PINNED_TOOLBAR,
  USER_COMMAND_PIN_PREFIX,
  USER_COMMAND_PRESETS,
  formatArgsLines,
  isUserCommandRunId,
  mergeUserCommandsForPalette,
  parseArgsLines,
  splitPinnedToolbarActions,
} from "./userCommands";

vi.mock("../api", () => ({
  query: vi.fn(async () => ({
    ChordResolution: {
      Command: {
        id: "user_command.run",
        args: { id: "git-push" },
      },
    },
  })),
}));

function sampleUserCommand(id: string, title: string, pinned = false): UserCommandSnapshot {
  return {
    id,
    title,
    program: "git",
    args: ["status", "-sb"],
    cwd: { kind: "active_dir" },
    run_mode: "capture",
    confirm: false,
    pinned,
  };
}

describe("userCommands helpers", () => {
  it("exposes cross-platform Git and SVN presets", () => {
    const ids = USER_COMMAND_PRESETS.map((p) => p.id);
    expect(ids).toContain("git-status");
    expect(ids).toContain("git-pull");
    expect(ids).toContain("git-push");
    expect(ids).toContain("svn-status");
    expect(ids).toContain("svn-update");
  });

  it("caps inline toolbar pinned actions at MAX_INLINE_PINNED_TOOLBAR and overflows the rest", () => {
    const userCommands = Array.from({ length: 6 }, (_, i) =>
      sampleUserCommand(`cmd-${i + 1}`, `Cmd ${i + 1}`, true),
    );
    const pinnedIds = userCommands.map((c) => `${USER_COMMAND_PIN_PREFIX}${c.id}`);
    const commands: CommandInfo[] = [];

    const split = splitPinnedToolbarActions(pinnedIds, userCommands, commands);
    expect(split.inline).toHaveLength(MAX_INLINE_PINNED_TOOLBAR);
    expect(split.overflow).toHaveLength(2);
    expect(split.inline[0]).toMatchObject({ id: "user:cmd-1", label: "Cmd 1" });
    expect(split.overflow[1]).toMatchObject({ id: "user:cmd-6", label: "Cmd 6" });
  });

  it("merges matching saved user commands into the palette list", () => {
    const userCommands = [
      sampleUserCommand("git-status", "Git: Status (short)"),
      sampleUserCommand("svn-update", "SVN: Update"),
    ];
    const merged = mergeUserCommandsForPalette([], userCommands, "svn");
    expect(merged).toHaveLength(1);
    expect(merged[0]?.id).toBe("user:svn-update");
    expect(merged[0]?.title).toBe("SVN: Update");
  });

  it("round-trips multiline argument lists cleanly without shell parsing", () => {
    const args = ["--inspect", "{cursor_path}", "literal with spaces & quotes \"hi\""];
    expect(parseArgsLines(formatArgsLines(args))).toEqual(args);
  });

  it("projects saved user commands into item and folder context menus with captured folder scope", () => {
    const userCommands = [sampleUserCommand("git-status", "Git: Status (short)")];
    const itemEntries = projectContextMenu([], { userCommands });
    expect(itemEntries).toEqual([
      expect.objectContaining({
        kind: "command",
        id: "user:git-status",
        title: "Git: Status (short)",
      }),
    ]);

    const folderEntries = projectFolderContextMenu([], { userCommands });
    const entry = folderEntries.find((e) => e.kind === "command" && e.id === "user:git-status");
    expect(entry).toBeDefined();

    const scope: ContextScope = {
      token: 42,
      revision: 1,
      name: "repo",
      count: 1,
      parent_only: false,
      folder: { pane: "left", tab: 1, source_id: 1, path: "S:\\Projects\\quickthorn" },
    };
    const action = entry && entry.kind === "command" ? folderMenuAction(entry, scope) : null;
    expect(action).toEqual({
      kind: "userCommand",
      id: "git-status",
      scope,
    });
  });

  it("forwards UserCommandOutcome from keybindings to user_command.run through ChordResolver", async () => {
    const outcomes: UserCommandRunOutcome[] = [];
    const confirmOutcome: UserCommandRunOutcome = {
      kind: "confirmation_required",
      plan: {
        id: "git-push",
        title: "Git: Push",
        program: "git",
        args: ["push"],
        cwd: "S:\\Projects\\quickthorn",
        run_mode: "capture",
        dry_run: false,
        target_count: 1,
        uses_list_file: false,
      },
    };
    const resolver = new ChordResolver({
      execute: async () => ({ UserCommandOutcome: confirmOutcome }) as QueryResult,
      onUserCommandOutcome: (outcome) => outcomes.push(outcome),
    });

    const result = await resolver.feed({
      key: "p",
      ctrlKey: true,
      altKey: true,
      shiftKey: false,
      metaKey: false,
      repeat: false,
    });

    expect(result).toMatchObject({
      kind: "executed",
      id: "user_command.run",
      userCommandOutcome: confirmOutcome,
    });
    expect(outcomes).toEqual([confirmOutcome]);

    // Detached/terminal launches set a status notice in onUserCommandOutcome;
    // the post-execute hook must preserve it when id === "user_command.run".
    let statusMessage: string | null = null;
    const detachedOutcome: UserCommandRunOutcome = {
      kind: "launched_detached",
      plan: { ...confirmOutcome.plan, run_mode: "detached" },
    };
    const detachedResolver = new ChordResolver({
      execute: async () => ({ UserCommandOutcome: detachedOutcome }) as QueryResult,
      onUserCommandOutcome: (outcome) => {
        if (outcome.kind === "launched_detached" || outcome.kind === "launched_terminal") {
          statusMessage = `Launched ${outcome.plan.title}`;
        }
      },
    });
    const detachedResult = await detachedResolver.feed({
      key: "p",
      ctrlKey: true,
      altKey: true,
      shiftKey: false,
      metaKey: false,
      repeat: false,
    });
    if (detachedResult.kind === "executed" && !isUserCommandRunId(detachedResult.id)) {
      statusMessage = null;
    }
    expect(statusMessage).toBe("Launched Git: Push");
  });
});
