import { copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { expect, it } from "vitest";

it("rejects an unlisted aliased favorite activation against a valid isolated inventory", () => {
  const temporary = mkdtempSync(join(tmpdir(), "quickthorn-favorite-boundary-"));
  try {
    const root = join(temporary, "src");
    mkdirSync(root);
    copyFileSync(fileURLToPath(new URL("./coreCommandGateway.ts", import.meta.url)), join(root, "coreCommandGateway.ts"));
    const expected = join(temporary, "inventory.json");
    const audit = fileURLToPath(new URL("../scripts/core-command-boundary-audit.mjs", import.meta.url));
    const run = (mode: string) => spawnSync(process.execPath, [audit, mode, "--root", root, "--expected", expected], { encoding: "utf8" });
    const baseline = run("--write");
    expect(baseline.status, `${baseline.stdout}${baseline.stderr}`).toBe(0);
    writeFileSync(join(root, "consumer.ts"), 'import { executeFavoriteActivation as openFavorite } from "./coreCommandGateway";\nexport const open = () => openFavorite({ id: "saved-folder" });\n');
    const changed = run("--check");
    expect(changed.status, `${changed.stdout}${changed.stderr}`).toBe(1);
    expect(changed.stderr).toContain("production command inventory differs");
  } finally {
    rmSync(temporary, { recursive: true, force: true });
  }
}, 60_000);
