import type { GitMarker, GitWindow, SvnMarker, SvnWindow } from "../generated/api";

/** Git porcelain v2 status letters, in words. `.` means no change on that side. */
const MARKER_WORDS: Record<string, string> = {
  M: "Modified", T: "Type changed", A: "Added", D: "Deleted", R: "Renamed",
  C: "Copied", U: "Unmerged", "?": "Untracked", "!": "Ignored",
};

export function markerLabel(side: "Staged" | "Unstaged", marker: string): string {
  return marker === "." ? `${side}: no change` : `${side}: ${MARKER_WORDS[marker] ?? marker}`;
}

export function gitMarkerAt(git: GitWindow | null | undefined, row: number): GitMarker | null {
  if (!git || git.state === "pending" || git.state === "unavailable") return null;
  return git.markers[row] ?? null;
}

export function describeGitMarker(marker: GitMarker): { text: string; label: string } {
  if (marker === "ignored") return { text: "I", label: "Ignored" };
  if ("folder" in marker) {
    const count = marker.folder.changed_descendants;
    return { text: `+${count}`, label: `${count} changed ${count === 1 ? "descendant" : "descendants"}` };
  }
  const { index, worktree, conflicted } = marker.change;
  if (index === "?" && worktree === "?") return { text: "N", label: "Untracked" };
  return {
    text: conflicted ? "!" : `${index === "." ? " " : index}${worktree === "." ? " " : worktree}`,
    label: `${markerLabel("Staged", index)}, ${markerLabel("Unstaged", worktree)}${conflicted ? ", conflict" : ""}`,
  };
}

const SVN_WORDS: Record<string, string> = {
  " ": "No change", M: "Modified", A: "Added", D: "Scheduled for deletion", R: "Replaced",
  C: "Conflicted", "!": "Missing", B: "Incomplete", "?": "Unversioned", "~": "Obstructed",
  G: "Merged", "*": "Other SVN status", X: "External", I: "Ignored", S: "Switched", K: "Local lock",
};

export function describeSvnMarker(marker: SvnMarker) {
  if ("folder" in marker) return describeGitMarker(marker);
  const { content, properties, tree_conflicted } = marker.change;
  const labels = [];
  if (content !== " ") labels.push(SVN_WORDS[content] ?? content);
  if (properties !== " ") labels.push("Properties: " + (SVN_WORDS[properties] ?? properties));
  if (tree_conflicted) labels.push("Tree conflict");
  const conflict = tree_conflicted || content === "C" || properties === "C";
  const letter = content === "?" ? "N" : content === "!" ? "\u2212" : content;
  return { text: conflict ? "!" : (letter + properties).trim(), label: labels.join(", ") };
}

export function gitHeader(git: GitWindow): string {
  const state = git.state === "stale" ? "stale (markers may be out of date)"
    : git.state === "unavailable" && git.reason ? `unavailable (${git.reason})`
    : git.state;
  const branch = git.branch ?? (git.detached_commit ? `detached ${git.detached_commit.slice(0, 7)}` : null);
  const divergence = git.ahead_behind ? `↑${git.ahead_behind.ahead} ↓${git.ahead_behind.behind}` : null;
  return [`Git ${state}`, branch, divergence].filter(Boolean).join(" · ");
}

export function svnHeader(svn: SvnWindow): string {
  const state = svn.state === "stale" ? "stale (markers may be out of date)"
    : svn.state === "unavailable" && svn.reason ? `unavailable (${svn.reason})`
    : svn.state;
  const revision = svn.revision != null ? `r${svn.revision}` : null;
  return [`SVN ${state}`, svn.branch ?? null, revision, svn.repository_url ?? null].filter(Boolean).join(" · ");
}

export interface VcsFooterStatus {
  provider: "Git" | "SVN";
  label: string;
  detail: string | null;
  tone: "current" | "refreshing" | "stale" | "unavailable";
  title: string;
  ariaLabel: string;
}

export function vcsFooterStatus(
  git: GitWindow | null | undefined,
  svn: SvnWindow | null | undefined,
): VcsFooterStatus | null {
  if (svn) {
    if (svn.state === "pending") return null;
    const summary = svnHeader(svn);
    if (svn.state === "unavailable") {
      return {
        provider: "SVN",
        label: "SVN",
        detail: "unavailable",
        tone: "unavailable",
        title: summary,
        ariaLabel: summary,
      };
    }
    const revision = svn.revision != null ? `r${svn.revision}` : null;
    const stateNote = svn.state === "refreshing" ? "refreshing" : svn.state === "stale" ? "stale" : null;
    return {
      provider: "SVN",
      label: svn.branch ? `SVN · ${svn.branch}` : "SVN",
      detail: [revision, stateNote].filter(Boolean).join(" · ") || null,
      tone: svn.state,
      title: summary,
      ariaLabel: summary,
    };
  }
  if (!git || git.state === "pending") return null;
  const summary = gitHeader(git);
  if (git.state === "unavailable") {
    return {
      provider: "Git",
      label: "Git",
      detail: "unavailable",
      tone: "unavailable",
      title: summary,
      ariaLabel: summary,
    };
  }
  const branch = git.branch ?? (git.detached_commit ? `detached ${git.detached_commit.slice(0, 7)}` : "Git");
  const divergence = git.ahead_behind
    ? [
      git.ahead_behind.ahead > 0 ? `↑${git.ahead_behind.ahead}` : null,
      git.ahead_behind.behind > 0 ? `↓${git.ahead_behind.behind}` : null,
    ].filter(Boolean).join(" ") || null
    : null;
  const stateNote = git.state === "refreshing" ? "refreshing" : git.state === "stale" ? "stale" : null;
  return {
    provider: "Git",
    label: branch,
    detail: [divergence, stateNote].filter(Boolean).join(" · ") || null,
    tone: git.state,
    title: summary,
    ariaLabel: summary,
  };
}
