// folder-suggestions (command-registry spec): Keyboard Help finds the two
// unbound suggestion commands under suggested, frequent, recent, history and
// forget. Those words live in the catalog description (F89).
import { expect, it } from "vitest";
import type { CommandInfo } from "../generated/api";
import { initialHelpFilters, projectHelp } from "./help";

const REGISTRY: CommandInfo[] = [
  { id: "folders.forget_suggestion", title: "Forget Suggested Folder", category: "Hotlist", bindings: [], args_schema: {},
    description: "Forget a suggested folder kept from frequent recent history." },
  { id: "folders.clear_suggestions", title: "Clear Folder Suggestions", category: "Hotlist", bindings: [], args_schema: {},
    description: "Clear suggested folders from frequent recent history, the forget-all for suggestions." },
  { id: "file.copy", title: "Copy files", category: "File", bindings: ["F5"], args_schema: {} },
];

function ids(query: string): string[] {
  return projectHelp(REGISTRY, { ...initialHelpFilters(), query }).groups.flatMap(group => group.rows.map(row => row.id));
}

it("finds both suggestion commands under every required search word", () => {
  for (const word of ["suggested", "frequent", "recent", "history", "forget"]) {
    expect(ids(word), word).toEqual(expect.arrayContaining(["folders.forget_suggestion", "folders.clear_suggestions"]));
    expect(ids(word), word).not.toContain("file.copy");
  }
});
