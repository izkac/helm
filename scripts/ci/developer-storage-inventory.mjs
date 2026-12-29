// Run on a disposable local volume with quickthorn-cli on PATH. The large flat
// directory deliberately exceeds the old single-check limit.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const base = mkdtempSync(join(tmpdir(), "quickthorn-storage-pages-"));
const config = join(base, "private");
const large = join(base, "large");
const small = join(base, "small");
const count = 500001;
const run = (...args) => JSON.parse(execFileSync("quickthorn-cli", [
  "managed", "--config-dir", config, "--json", "protect", ...args,
], { encoding: "utf8", env: { ...process.env, QUICKTHORN_WIRING_SANDBOX: join(base, "wiring") } }));
try {
  mkdirSync(large);
  mkdirSync(small);
  writeFileSync(join(small, "marker"), "preserve");
  for (let i=0; i<count; i++) writeFileSync(join(large, String(i)), "");
  run("configure", "--manual", "--watch", large, "--watch", small, "--keep-free", "1M", "--yes");
  let previous = 0;
  let slices = 0;
  for (; slices<100; slices++) {
    const report = run("check");
    assert.ok(report.lastCheck && report.drives[0].sampledAt);
    const { state, visited, blocked } = report.inventory;
    assert.deepEqual(blocked, []);
    assert.ok(visited > previous && visited-previous <= 32768);
    if (!slices) {
      const cursor = JSON.parse(readFileSync(join(config, "inventory.json"), "utf8"));
      assert.ok(cursor.roots[0][0].offset > 0);
      assert.equal(cursor.roots[1].length, 0, "Large folder starved its sibling");
    }
    previous=visited;
    if (state === "complete") break;
  }
  assert.equal(previous,count+1);
  assert.equal(run("check").inventory.visited,previous);
  assert.equal(readFileSync(join(small,"marker"),"utf8"),"preserve");
  assert.ok(existsSync(join(large,String(count-1))));
  console.log("Verified",previous,"entries across",slices+1,"independent checks");
} finally {
  rmSync(base, {recursive:true,force:true});
}
