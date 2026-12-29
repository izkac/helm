// F7 task 8.2. Captured CLI catalog, also compared with live Query::Commands by
// help_relocation_tests.rs, so Help cannot silently maintain different wording.
import { expect, it } from "vitest";
import type { CommandInfo } from "../generated/api";
import catalog from "./fixtures/relocationHelpCatalog.json";
import { initialHelpFilters, projectHelp } from "./help";

it("finds the real relocation command by every discovery word without a shortcut", () => {
  // The real Rust wire includes null optional fields; its fixture is checked
  // against typed CommandInfo values by the terminal test.
  const commands = catalog as unknown as CommandInfo[];
  const actual = commands.find(command => command.id === "hotlist.relocate")!;
  expect(actual.bindings).toEqual([]);
  expect(actual.unavailable_reason).toBeTruthy();
  for (const query of ["favorite", "favorites", "moved", "renamed", "relocate"]) {
    const result = projectHelp(commands, { ...initialHelpFilters(), query, unassignedOnly: true });
    const rows = result.groups.flatMap(group => group.rows);
    expect(rows.map(row => row.id), query).toEqual([actual.id]);
    expect(rows[0]?.unbound, query).toBe(true);
    expect(rows[0]?.description, query).toBe(actual.description);
    expect(rows[0]?.groupId, query).toBe("locations");
  }
});
