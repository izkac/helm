import { readFileSync } from "node:fs";
import { basename, join } from "node:path";
import { describe, expect, it } from "vitest";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { auditSources, checkAudit, readSources, type Source } from "../scripts/core-command-boundary-audit.mjs";

const frontend = fileURLToPath(new URL("..", import.meta.url));
const sourceRoot = join(frontend, "src");
const audit = join(frontend, "scripts/core-command-boundary-audit.mjs");
const expected = join(sourceRoot, "core-command-boundary.inventory.json");
// The production tree is read once and every mutation case audits an in-memory variation
// of it in-process; the audit caches parsed files, so only the changed file is re-parsed.
// (Each case used to copy the whole tree and spawn the audit: ~3 minutes for this file.)
// The CLI entry point is still spawned below, and its `--write` and failing `--check`
// paths in coreCommandBoundary.favoriteActivation.test.ts.
const production: readonly Source[] = readSources(sourceRoot);
const committed = readFileSync(expected, "utf8");
// Cold passes parse the entire production tree, including on loaded CI workers.
const coldAuditTimeout = 30_000;

/** `--check` failures for the production tree with each `files` entry added or replaced. */
function check(files: Record<string, string>): string[] {
  const sources = production.filter(({ file }) => !(file in files));
  for (const [file, text] of Object.entries(files)) sources.push({ file, text });
  return checkAudit(auditSources(sources), committed, expected);
}
function productionText(file: string): string {
  const source = production.find((candidate) => candidate.file === file);
  expect(source, `${file} is a production source`).toBeDefined();
  return source?.text ?? "";
}
function expectRejected(files: Record<string, string>, diagnostic?: string): void {
  const failures = check(files);
  expect(failures.length, "a production mutation unexpectedly passed the AST audit").toBeGreaterThan(0);
  if (diagnostic !== undefined) expect(failures.join("\n")).toContain(diagnostic);
}

describe("mandatory TypeScript-AST CoreCommandGateway boundary", () => {
  it("matches the committed exact production inventory", () => {
    const result = spawnSync(process.execPath, [audit, "--check", "--root", sourceRoot, "--expected", expected], {
      cwd: frontend,
      encoding: "utf8",
      timeout: coldAuditTimeout,
    });
    expect(result.status, `${result.error ?? ""}${result.stdout}${result.stderr}`).toBe(0);
  }, coldAuditTimeout);

  it("inventories the shared gateway object and every production addressed call", () => {
    const inventory = JSON.parse(committed) as {
      gatewayImports: Array<{ file: string; imported: string; local: string }>;
      gatewayCalls: Array<{ file: string; imported: string; local: string }>;
      gatewayReferences: Array<{ file: string; imported: string; local: string }>;
    };
    expect(inventory.gatewayImports).toContainEqual(expect.objectContaining({ file: "main.tsx", imported: "coreCommands", local: "coreCommands" }));
    expect(inventory.gatewayReferences).toContainEqual(expect.objectContaining({ file: "main.tsx", imported: "coreCommands", local: "coreCommands" }));
    expect(inventory.gatewayCalls.filter(({ imported }) => imported === "addressed")).toEqual([
      expect.objectContaining({ file: "panel/filePanelSortOrchestrator.ts", local: "options.commandGateway.addressed" }),
      expect.objectContaining({ file: "panel/filePanelSortOrchestrator.ts", local: "options.commandGateway.addressed" }),
      expect.objectContaining({ file: "panel/paneChromeController.ts", local: "gateway.addressed" }),
      expect.objectContaining({ file: "panel/paneChromeController.ts", local: "gateway.addressed" }),
      expect.objectContaining({ file: "panel/paneChromeController.ts", local: "gateway.addressed" }),
    ]);
  });

  it("rejects one additional production addressed call as an exact inventory change", () => {
    const file = "panel/paneChromeController.ts";
    const before = productionText(file);
    const needle = "const outcome = await gateway.addressed({";
    expect(before).toContain(needle);
    expectRejected(
      { [file]: before.replace(needle, "void gateway.addressed({} as never);\n  const outcome = await gateway.addressed({") },
      basename(expected),
    );
  }, coldAuditTimeout);

  it("rejects a single-quoted direct raw dispatch", () => {
    expectRejected(
      { "bypass.ts": "import { invoke } from '@tauri-apps/api/core';\nvoid invoke('dispatch_command', { command: 'Refresh' });\n" },
      "dispatch_command is allowed only in coreCommandBridge.ts",
    );
  });

  it("inventories an aliased invoke import and rejects the unapproved call", () => {
    expectRejected(
      { "bypass.ts": 'import { invoke as shellCall } from "@tauri-apps/api/core";\nvoid shellCall("workspace");\n' },
      "production command inventory differs",
    );
  });

  it.each([
    ['const name = "dispatch_command"; void invoke(name, {});'],
    ['void invoke("dispatch_" + "command", {});'],
  ])("fails closed on a dynamic or concatenated invoke first argument", (call) => {
    expectRejected(
      { "bypass.ts": `import { invoke } from "@tauri-apps/api/core";\n${call}\n` },
      "invoke command must be a string literal",
    );
  });

  it("inventories gateway import aliases and their calls", () => {
    expectRejected(
      { "bypass.ts": 'import { dispatch as send } from "./coreCommandGateway";\nvoid send("Refresh");\n' },
      "production command inventory differs",
    );
  });

  it("rejects a second raw sender import", () => {
    expectRejected(
      { "bypass.ts": 'import { sendCoreCommand } from "./coreCommandBridge";\nvoid sendCoreCommand("Refresh");\n' },
      "raw bridge import is forbidden outside coreCommandGateway.ts",
    );
  });

  it("rejects a second production gateway instance", () => {
    expectRejected(
      { "bypass.ts": 'import { CoreCommandGateway } from "./coreCommandGateway";\nconst other = new CoreCommandGateway(async () => null);\nvoid other;\n' },
      "expected exactly one production new CoreCommandGateway",
    );
  });

  it("rejects a second production gateway instance imported under an alias", () => {
    expectRejected(
      { "bypass.ts": 'import { CoreCommandGateway as Gateway } from "./coreCommandGateway";\nconst other = new Gateway(async () => null);\nvoid other;\n' },
      "expected exactly one production new CoreCommandGateway",
    );
  });

  it.each([
    "@tauri-apps/api/core",
    "./coreCommandBridge",
    "./coreCommandGateway",
  ])("rejects dynamic import of command boundary module %s", (specifier) => {
    expectRejected(
      { "bypass.ts": `export async function bypass() { return import("${specifier}"); }\n` },
      "dynamic import or require of a command transport boundary is forbidden",
    );
  });

  it("rejects a raw invoke obtained through a dynamic Tauri core import", () => {
    expectRejected(
      { "bypass.ts": 'export async function bypass(command: unknown) {\n  const { invoke } = await import("@tauri-apps/api/core");\n  return invoke("dispatch_command", { command });\n}\n' },
      "dynamic import or require of a command transport boundary is forbidden",
    );
  });

  it.each([
    "@tauri-apps/api/core",
    "./coreCommandBridge",
    "./coreCommandGateway",
  ])("rejects require of command boundary module %s", (specifier) => {
    expectRejected(
      { "bypass.ts": `declare function require(name: string): unknown;\nvoid require("${specifier}");\n` },
      "dynamic import or require of a command transport boundary is forbidden",
    );
  });

  it("does not reject an unrelated dynamic import", () => {
    expect(check({ "utility.ts": 'export async function utility() { return import("./coreError"); }\n' })).toEqual([]);
  });

  it("rejects a dispatch_command string literal outside the bridge", () => {
    expectRejected(
      { "bypass.ts": 'export const rawCommand = "dispatch_command";\n' },
      "dispatch_command is allowed only in coreCommandBridge.ts",
    );
  });

  it("rejects deleting or replacing an inventoried gateway dispatch with a no-op", () => {
    const file = "overlays/setting-controls.ts";
    const before = productionText(file);
    const needle = "await dispatch({ UpdateSettings: patch });";
    expect(before).toContain(needle);
    expectRejected({ [file]: before.replace(needle, "void ({ UpdateSettings: patch });") }, basename(expected));
  });
});
