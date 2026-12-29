// Run against quickthorn-cli on PATH. Only the private fixture is enrolled.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, writeFileSync, readdirSync, rmSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const base = mkdtempSync(join(tmpdir(), "quickthorn-protection-"));
const config = join(base, "private");
const projects = join(base, "projects");
const run = (...args) => JSON.parse(execFileSync("quickthorn-cli", [
  "managed", "--config-dir", config, "--json", "protect", ...args,
], { encoding: "utf8" }));
try {
  mkdirSync(projects);
  const home=join(base,"developer");
  mkdirSync(home);
  process.env.QUICKTHORN_WIRING_SANDBOX=join(base,"wiring");
  const configure = ["configure", "--manual", "--watch", projects, "--keep-free", "15G"];
  const preview = run(...configure, "--dry-run");
  assert.equal(preview.drives[0].reserve, 15 * 2 ** 30);
  assert.equal(existsSync(config), false);
  run(...configure, "--yes");
  assert.equal(run("status").scheduled, false);
  for (const dir of ["target", "node_modules", "npm-cache", "sccache", "user-temp"]) {
    mkdirSync(join(projects, dir));
    writeFileSync(join(projects, dir, "source.txt"), "preserve");
  }
  const report = run("scan");
  assert.ok(report.total >= 5);
  assert.ok(report.items.every(item => !item.eligible));
  assert.equal(run("clean", "--dry-run").removed, 0);
  assert.equal(readdirSync(projects).length, 5);
  assert.equal(existsSync(join(config, "managed.toml")), false);
  const before=run("tools");
  const pkg=join(projects,"node_modules","jest");
  mkdirSync(pkg,{recursive:true});
  writeFileSync(join(pkg,"package.json"), JSON.stringify({name:"jest",version:"30.0.0"}));
  const detected=run("tools").tools.find(t=>t.id==="jest");
  assert.ok(detected.installed && detected.selected && !detected.routed && !detected.cleanup);
  assert.deepEqual(run("status").preferences,before.preferences);
  const edit=["configure","--home",home,"--route","cargo,jest,npm","--keep-free","1M","--watch",projects];
  const grant=run(...edit,"--dry-run");
  assert.equal(existsSync(join(home,"cache")),false);
  run(...edit,"--yes","--plan",grant.plan);
  assert.ok(existsSync(join(home,"cache","npm")));
  const request=["run","--volume",home,"--growth","1M","--tool","cargo","--repo"];
  const dest=run(...request,projects,"--dry-run").CARGO_TARGET_DIR;
  assert.notEqual(dest,run(...request,pkg,"--dry-run").CARGO_TARGET_DIR);
  assert.equal(existsSync(dest),false);
  const child=JSON.parse(execFileSync("quickthorn-cli",["managed","--config-dir",config,"--json","protect",...request,projects,"--",process.execPath,"-e","console.log(JSON.stringify(process.env.CARGO_TARGET_DIR))"],{encoding:"utf8"}));
  assert.equal(child,dest);
  assert.ok(existsSync(dest));
  assert.equal(run("status").drives[0].reserved,0);
  const exclude=["configure","--exclude","jest","--restore","npm"];
  const review=run(...exclude,"--dry-run");
  run(...exclude,"--yes","--plan",review.plan);
  assert.equal(run("status").tools.find(t=>t.id==="jest").selected,false);
  assert.ok(existsSync(join(home,"cache","npm")));
  assert.ok(existsSync(join(pkg,"package.json")));
  assert.equal(run("disable", "--yes").enabled, false);
  console.log("Verified in-place inventory and independent permissions");
} finally {
  rmSync(base, { recursive: true, force: true });
}
