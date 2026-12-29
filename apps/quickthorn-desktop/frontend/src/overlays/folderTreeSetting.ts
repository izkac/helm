import type { FolderTreeLayout } from "../generated/api";

export const FOLDER_TREE_LABEL = "Folder tree";
export const FOLDER_TREE_HELP = "Shows the folders of the current drive or connection beside the panes. Folders are read only when you open them.";
export const FOLDER_TREE_CHOICES: ReadonlyArray<{ value: FolderTreeLayout; label: string }> = [
  { value: "off", label: "Off" },
  { value: "shared", label: "One tree for both panes" },
  { value: "per_pane", label: "A tree beside each pane" },
];
