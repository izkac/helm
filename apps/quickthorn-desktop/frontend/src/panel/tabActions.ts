export type TabCommand = {
  id: "tab.activate" | "tab.close";
  args: { tab: number };
};

export function activateTabCommand(tab: number): TabCommand {
  return { id: "tab.activate", args: { tab } };
}

export function closeTabCommand(tab: number): TabCommand {
  return { id: "tab.close", args: { tab } };
}

export function newTabCommand(): { id: "tab.new" } {
  return { id: "tab.new" };
}
