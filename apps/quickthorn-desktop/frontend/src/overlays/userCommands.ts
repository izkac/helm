import type {
  CommandInfo,
  UserCommandDefinition,
  UserCommandSnapshot,
} from "../generated/api";

export const USER_COMMAND_PIN_PREFIX = "user:";
export const USER_COMMAND_RUN_ID = "user_command.run";
export const MAX_INLINE_PINNED_TOOLBAR = 4;

/** True when `id` owns its own status feedback and `handleExecutedCommand` must not wipe it. */
export function isUserCommandRunId(id: string): boolean {
  return id === USER_COMMAND_RUN_ID;
}

export interface PinnedToolbarAction {
  id: string;
  label: string;
  title: string;
  isUserCommand: boolean;
}

/** Built-in cross-platform Git/SVN and external-tool presets (Phase 2 companion to VCS quick actions). */
export const USER_COMMAND_PRESETS: readonly UserCommandDefinition[] = [
  {
    id: "git-status",
    title: "Git: Status (short)",
    program: "git",
    args: ["status", "-sb"],
    cwd: { kind: "active_dir" },
    run_mode: "capture",
    confirm: false,
  },
  {
    id: "git-pull",
    title: "Git: Pull",
    program: "git",
    args: ["pull"],
    cwd: { kind: "active_dir" },
    run_mode: "capture",
    confirm: false,
  },
  {
    id: "git-push",
    title: "Git: Push",
    program: "git",
    args: ["push"],
    cwd: { kind: "active_dir" },
    run_mode: "capture",
    confirm: true,
  },
  {
    id: "git-file-log",
    title: "Git: File History (last 20)",
    program: "git",
    args: ["log", "-n", "20", "--oneline", "--", "{cursor_path}"],
    cwd: { kind: "active_dir" },
    run_mode: "capture",
    confirm: false,
  },
  {
    id: "git-commit-terminal",
    title: "Git: Commit in Terminal",
    program: "git",
    args: ["commit"],
    cwd: { kind: "active_dir" },
    run_mode: "terminal",
    confirm: false,
  },
  {
    id: "svn-status",
    title: "SVN: Status",
    program: "svn",
    args: ["status"],
    cwd: { kind: "active_dir" },
    run_mode: "capture",
    confirm: false,
  },
  {
    id: "svn-update",
    title: "SVN: Update",
    program: "svn",
    args: ["update"],
    cwd: { kind: "active_dir" },
    run_mode: "capture",
    confirm: false,
  },
  {
    id: "open-in-vscode",
    title: "Open in VS Code",
    program: "code",
    args: ["{cursor_path}"],
    cwd: { kind: "active_dir" },
    run_mode: "detached",
    confirm: false,
  },
];

export function formatArgsLines(args: readonly string[]): string {
  return args.join("\n");
}

export function parseArgsLines(raw: string): string[] {
  return raw
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
}

/**
 * Resolve `[ui] pinned_commands` against saved user commands and the live
 * registry, splitting into at most `MAX_INLINE_PINNED_TOOLBAR` inline toolbar
 * buttons plus an overflow list so the single global toolbar stays calm (ADR-0101).
 */
export function splitPinnedToolbarActions(
  pinnedIds: readonly string[],
  userCommands: readonly UserCommandSnapshot[],
  commands: readonly CommandInfo[],
): { inline: PinnedToolbarAction[]; overflow: PinnedToolbarAction[] } {
  const byUserId = new Map(userCommands.map((c) => [c.id, c]));
  const byCmdId = new Map(commands.map((c) => [c.id, c]));
  const resolved: PinnedToolbarAction[] = [];

  for (const entry of pinnedIds) {
    if (entry.startsWith(USER_COMMAND_PIN_PREFIX)) {
      const userId = entry.slice(USER_COMMAND_PIN_PREFIX.length);
      const userCmd = byUserId.get(userId);
      if (userCmd) {
        resolved.push({
          id: entry,
          label: userCmd.title,
          title: `${userCmd.title} (${userCmd.program} · ${userCmd.run_mode})`,
          isUserCommand: true,
        });
      }
    } else {
      const builtin = byCmdId.get(entry);
      if (builtin) {
        resolved.push({
          id: entry,
          label: builtin.title,
          title: builtin.description ?? builtin.title,
          isUserCommand: false,
        });
      }
    }
  }

  return {
    inline: resolved.slice(0, MAX_INLINE_PINNED_TOOLBAR),
    overflow: resolved.slice(MAX_INLINE_PINNED_TOOLBAR),
  };
}

/** Project saved user commands as palette rows filtered by `query`. */
export function mergeUserCommandsForPalette(
  baseCommands: readonly CommandInfo[],
  userCommands: readonly UserCommandSnapshot[],
  query: string,
): CommandInfo[] {
  const needle = query.trim().toLowerCase();
  const projected: CommandInfo[] = [];

  for (const cmd of userCommands) {
    const haystack = `${cmd.title} ${cmd.id} ${cmd.program} ${cmd.run_mode} user command`.toLowerCase();
    if (needle !== "" && !haystack.includes(needle)) continue;
    projected.push({
      id: `${USER_COMMAND_PIN_PREFIX}${cmd.id}`,
      title: cmd.title,
      category: "File",
      description: `User command · ${cmd.program} (${cmd.run_mode})`,
      bindings: [],
      binding_details: [],
      args_schema: {},
    });
  }

  return [...projected, ...baseCommands];
}
