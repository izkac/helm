// Isolated Windows product benchmark. Run with a current quickthorn-cli on PATH.
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";
import { setTimeout as delay } from "node:timers/promises";

const count = Number(process.argv[2] ?? 500);
assert(Number.isInteger(count) && count > 0 && count <= 249997);
const base = mkdtempSync(join(tmpdir(), "quickthorn-storage-bench-"));
const projects = join(base, "projects");
const cfg = join(base, "config");
const run = async (...argv) => JSON.parse((await promisify(execFile)("quickthorn-cli", [
  "managed", "--config-dir", cfg, "--json", "protect", ...argv
])).stdout);
const start = performance.now();
const ms = t => Math.round(performance.now() - t);
try {
  const target = join(projects, "target");
  const unit = join(target, "debug", "incremental", "bench-id", "s-aaaa-bbbb-cccccccccccc");
  mkdirSync(unit, { recursive: true });
  writeFileSync(join(projects, "Cargo.toml"), "[workspace]");
  writeFileSync(join(target, "CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55");
  writeFileSync(join(target, ".rustc_info.json"), "{}");
  writeFileSync(join(unit, "..", "s-aaaa-bbbb.lock"), "");
  const old = new Date(Date.now() - 172800000);
  const bytes = Buffer.alloc(4096, 1);
  function output(name) {
    const file = join(unit, name);
    writeFileSync(file, bytes);
    utimesSync(file, old, old);
  }
  for (const name of ["dep-graph.bin", "query-cache.bin", "work-products.bin"]) output(name);
  for (let i = 0; i < count; ++i) output(i.toString(16).padStart(16, "0") + ".o");
  await run("configure", "--watch", projects, "--keep-free", "1M", "--manual", "--yes");
  const fixtureMs = ms(start);
  const scan = performance.now();
  const preview = await run("clean", "--dry-run");
  const scanMs = ms(scan);
  assert.equal(preview.estimated, bytes.length * (count + 3), JSON.stringify(preview));
  const begin = performance.now();
  let finished = false;
  const result = run("clean", "--plan", preview.plan, "--yes").finally(() => { finished = true; });
  let firstRemovalMs;
  let statusMs;
  while (!finished && existsSync(join(unit, "dep-graph.bin"))) await delay(20);
  firstRemovalMs = ms(begin);
  if (!finished) {
    const probe = performance.now();
    const status = await run("status");
    statusMs = ms(probe);
    assert(status.enabled);
  }
  const cancel = process.argv[3] === "--cancel";
  if (cancel) await run("cancel", "--yes");
  const report = await result;
  if (cancel) {
    assert(report.removed > 0 && report.removed < count + 3);
    assert(report.incomplete);
    const status = await run("status");
    assert(status.notes.some(line => line.includes("interrupted")));
    rmSync(unit, { recursive: true });
    mkdirSync(unit);
    writeFileSync(join(unit, "source.txt"), "preserve");
    await assert.rejects(run("clean", "--plan", preview.plan, "--yes"));
    assert(existsSync(join(unit, "source.txt")));
  } else {
    assert.equal(report.removed, count + 3, JSON.stringify(report));
    assert(!existsSync(unit));
  }
  assert(existsSync(join(projects, "Cargo.toml")));
  console.log({ files: count + 3, removed: report.removed, fixtureMs, scanMs, firstRemovalMs, statusMs, cleanMs: ms(begin),
    estimated: preview.estimated, observedGain: report.recovered });
} finally {
  rmSync(base, { recursive: true, force: true });
}
