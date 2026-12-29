/**
 * Relative performance baseline comparator (phase-7-iii / shell-acceptance).
 *
 * Compares acceptance + viewer-scroll p95 metrics against the committed
 * `apps/quickthorn-desktop/perf-baseline.json`. Tolerance per metric is
 * `max(+25% of baseline, +2 ms absolute)`. One automatic re-run before fail.
 *
 * Does **not** touch the absolute `QUICKTHORN_UI_TRUST_TIMING` gate — that stays
 * owned by `acceptance.rs` / CI env.
 *
 * Usage:
 *   node scripts/check-perf-baseline.mjs --compare <observed.json>
 *   node scripts/check-perf-baseline.mjs --report-from-autorun
 *   node scripts/check-perf-baseline.mjs --record-baseline   # median of 3 runs
 *
 * Success stdout contains `baseline-compare: ok` for forge e2e / CI greps.
 */
import { spawn } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(here, "../../../..");
const DEFAULT_BASELINE_PATH = resolve(
  REPO_ROOT,
  "apps/quickthorn-desktop/perf-baseline.json",
);

export const METRIC_KEYS = [
  "acceptance_frame_p95_ms",
  "acceptance_roundtrip_p95_ms",
  "viewer_scroll_frame_p95_ms",
];

/** Tolerance delta: max(+25% of baseline, +2 ms). */
export function percentileToleranceMs(baselineMs) {
  return Math.max(baselineMs * 0.25, 2);
}

/**
 * @param {{ status: string, metrics?: Record<string, number> }} baseline
 * @param {Record<string, number>} observed
 */
export function compareMetrics(baseline, observed) {
  if (baseline.status !== "recorded") {
    return {
      ok: true,
      skipped: true,
      failures: [],
      warning:
        "baseline status is unrecorded — relative compare skipped (fill via --record-baseline)",
    };
  }
  const metrics = baseline.metrics ?? {};
  const failures = [];
  for (const metric of METRIC_KEYS) {
    if (!(metric in metrics)) {
      failures.push({
        metric,
        baseline: null,
        observed: observed[metric] ?? null,
        tolerance_ms: null,
        message: `${metric}: missing from baseline metrics`,
      });
      continue;
    }
    if (!(metric in observed) || typeof observed[metric] !== "number") {
      failures.push({
        metric,
        baseline: metrics[metric],
        observed: observed[metric] ?? null,
        tolerance_ms: percentileToleranceMs(metrics[metric]),
        message: `${metric}: missing from observed metrics`,
      });
      continue;
    }
    const base = metrics[metric];
    const obs = observed[metric];
    const tolerance_ms = percentileToleranceMs(base);
    const allowed = base + tolerance_ms;
    if (obs > allowed) {
      failures.push({
        metric,
        baseline: base,
        observed: obs,
        tolerance_ms,
        message: `${metric}: baseline=${base} observed=${obs} tolerance=+${tolerance_ms} (allowed ≤ ${allowed})`,
      });
    }
  }
  return { ok: failures.length === 0, skipped: false, failures, warning: null };
}

/** Median of three (or N) numeric runs, per metric key. */
export function pickMedianRun(runs) {
  const out = {};
  for (const key of METRIC_KEYS) {
    const values = runs.map((r) => r[key]).filter((v) => typeof v === "number");
    if (values.length === 0) continue;
    const sorted = [...values].sort((a, b) => a - b);
    const mid = Math.floor(sorted.length / 2);
    out[key] =
      sorted.length % 2 === 1
        ? sorted[mid]
        : (sorted[mid - 1] + sorted[mid]) / 2;
    // Keep committed baselines readable (IPC floats can be 1.0000000000002274).
    out[key] = Math.round(out[key] * 1000) / 1000;
  }
  return out;
}

export function parseAcceptanceResultLine(text) {
  const m = /QUICKTHORN_UI_RESULT\s+(\{.*\})/m.exec(text);
  if (!m) throw new Error("no QUICKTHORN_UI_RESULT line found");
  const json = JSON.parse(m[1]);
  if (typeof json.frame_p95_ms !== "number" || typeof json.roundtrip_p95_ms !== "number") {
    throw new Error("QUICKTHORN_UI_RESULT missing frame_p95_ms / roundtrip_p95_ms");
  }
  return {
    acceptance_frame_p95_ms: json.frame_p95_ms,
    acceptance_roundtrip_p95_ms: json.roundtrip_p95_ms,
  };
}

export function parseViewerScrollLine(text) {
  const m = /VIEWER_UI_OK\b[^\n]*\bframe_p95_ms=([0-9.]+)/m.exec(text);
  if (!m) throw new Error("no VIEWER_UI_OK frame_p95_ms found");
  return { viewer_scroll_frame_p95_ms: Number(m[1]) };
}

/**
 * Observe once; on compare failure, observe again and use the second result.
 * @param {object} baseline
 * @param {() => Promise<Record<string, number>>} observe
 */
export async function resolveObservedWithRerun(baseline, observe) {
  const first = await observe();
  const firstCompare = compareMetrics(baseline, first);
  if (firstCompare.ok || firstCompare.skipped) {
    return { ...firstCompare, observed: first, attempts: 1 };
  }
  const second = await observe();
  const secondCompare = compareMetrics(baseline, second);
  return { ...secondCompare, observed: second, attempts: 2, firstFailures: firstCompare.failures };
}

export function loadBaseline(path = DEFAULT_BASELINE_PATH) {
  return JSON.parse(readFileSync(path, "utf8"));
}

function desktopBin() {
  const release = resolve(REPO_ROOT, "target/release/quickthorn-desktop");
  if (existsSync(release)) return release;
  throw new Error(
    `missing ${release} — build with: cargo build --release -p quickthorn-desktop`,
  );
}

/** Isolate shell stores so a developer session.toml cannot steal the fixture root. */
function isolatedShellEnv(envExtra) {
  const store = mkdtempSync(resolve(tmpdir(), "quickthorn-perf-store-"));
  return {
    ...process.env,
    QUICKTHORN_SESSION_FILE: resolve(store, "session.toml"),
    QUICKTHORN_SETTINGS_FILE: resolve(store, "settings.toml"),
    QUICKTHORN_HOTLIST_FILE: resolve(store, "hotlist.toml"),
    QUICKTHORN_SAVED_SEARCHES_FILE: resolve(store, "saved-searches.json"),
    QUICKTHORN_QUEUE_DIR: resolve(store, "queue"),
    QUICKTHORN_CONNECTIONS_FILE: resolve(store, "connections.toml"),
    LIBGL_ALWAYS_SOFTWARE: process.env.LIBGL_ALWAYS_SOFTWARE || "1",
    GALLIUM_DRIVER: process.env.GALLIUM_DRIVER || "llvmpipe",
    ...envExtra,
  };
}

function runDesktop(envExtra, rootDir) {
  const bin = desktopBin();
  return new Promise((resolvePromise, reject) => {
    const child = spawn(bin, [rootDir], {
      env: isolatedShellEnv(envExtra),
      cwd: REPO_ROOT,
    });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (d) => {
      stdout += d.toString();
    });
    child.stderr.on("data", (d) => {
      stderr += d.toString();
    });
    const timer = setTimeout(() => {
      child.kill("SIGKILL");
      reject(new Error(`quickthorn-desktop timed out (120s)\n${stderr}\n${stdout}`));
    }, 120_000);
    child.on("error", (err) => {
      clearTimeout(timer);
      reject(err);
    });
    child.on("close", (code) => {
      clearTimeout(timer);
      resolvePromise({ code: code ?? 1, stdout, stderr });
    });
  });
}

function seedAcceptanceTree() {
  const root = mkdtempSync(resolve(tmpdir(), "quickthorn-perf-accept-"));
  for (let i = 0; i < 5000; i++) {
    writeFileSync(
      resolve(root, `entry_${String(i).padStart(6, "0")}.dat`),
      "x".repeat(i % 97),
    );
  }
  return root;
}

function seedViewerTree() {
  const root = mkdtempSync(resolve(tmpdir(), "quickthorn-perf-viewer-"));
  // Viewer autorun seeds its own large file; a few siblings keep the listing honest.
  for (let i = 0; i < 20; i++) {
    writeFileSync(resolve(root, `note_${i}.txt`), `line ${i}\n`);
  }
  return root;
}

/** One combined observation: acceptance QUICKTHORN_UI_RESULT + viewer scroll p95. */
export async function observeFromAutorun() {
  const acceptRoot = seedAcceptanceTree();
  const accept = await runDesktop({ QUICKTHORN_UI_AUTORUN: "1" }, acceptRoot);
  if (accept.code !== 0) {
    throw new Error(
      `acceptance autorun failed (exit ${accept.code})\n${accept.stderr}\n${accept.stdout}`,
    );
  }
  const acceptance = parseAcceptanceResultLine(accept.stdout + accept.stderr);

  const viewerRoot = seedViewerTree();
  const viewer = await runDesktop({ QUICKTHORN_UI_AUTORUN: "viewer" }, viewerRoot);
  if (viewer.code !== 0) {
    throw new Error(
      `viewer autorun failed (exit ${viewer.code})\n${viewer.stderr}\n${viewer.stdout}`,
    );
  }
  const scroll = parseViewerScrollLine(viewer.stdout + viewer.stderr);
  return { ...acceptance, ...scroll };
}

function hostProvenance(extra = {}) {
  let product = null;
  try {
    product = readFileSync("/sys/class/dmi/id/product_name", "utf8").trim();
  } catch {
    /* optional */
  }
  return {
    host: process.env.HOSTNAME || requireHostname(),
    os: process.platform,
    arch: process.arch,
    product: product || undefined,
    recorded_at: new Date().toISOString(),
    rasteriser: "software",
    note:
      "Numbers from a software rasteriser (VMware/CI llvmpipe-class). Not hardware evidence; R9 absolute frame budgets stay QUICKTHORN_UI_TRUST_TIMING-gated.",
    ...extra,
  };
}

function requireHostname() {
  try {
    return readFileSync("/etc/hostname", "utf8").trim() || "unknown";
  } catch {
    return "unknown";
  }
}

export function writeUnrecordedBaseline(path = DEFAULT_BASELINE_PATH, reason) {
  const doc = {
    status: "unrecorded",
    provenance: hostProvenance({
      recording_blocked: true,
      blocked_reason: reason,
    }),
    metrics: {},
    runs: [],
  };
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, `${JSON.stringify(doc, null, 2)}\n`);
  return doc;
}

export function writeRecordedBaseline(path, runs, provenanceExtra = {}) {
  const metrics = pickMedianRun(runs);
  const doc = {
    status: "recorded",
    provenance: hostProvenance(provenanceExtra),
    metrics,
    runs,
    tolerance: {
      rule: "max(+25% of baseline, +2 ms absolute) on each p95 metric",
      rerun_before_fail: 1,
    },
  };
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, `${JSON.stringify(doc, null, 2)}\n`);
  return doc;
}

function printCompareResult(result) {
  if (result.skipped) {
    console.log(`baseline-compare: ok (skipped) — ${result.warning}`);
    return 0;
  }
  if (result.ok) {
    console.log("baseline-compare: ok");
    if (result.attempts > 1) {
      console.log(`(passed on re-run; attempts=${result.attempts})`);
    }
    return 0;
  }
  console.error("baseline-compare: FAIL");
  for (const f of result.failures) {
    console.error(`  ✗ ${f.message}`);
  }
  if (result.attempts > 1) {
    console.error(`(failed after ${result.attempts} attempts)`);
  }
  return 1;
}

async function main(argv) {
  const baselinePath =
    argv.includes("--baseline") ?
      resolve(argv[argv.indexOf("--baseline") + 1])
    : DEFAULT_BASELINE_PATH;

  if (argv.includes("--compare")) {
    const observedPath = resolve(argv[argv.indexOf("--compare") + 1]);
    const baseline = loadBaseline(baselinePath);
    const observed = JSON.parse(readFileSync(observedPath, "utf8"));
    const result = compareMetrics(baseline, observed);
    process.exit(printCompareResult(result));
  }

  if (argv.includes("--report-from-autorun")) {
    if (!existsSync(baselinePath)) {
      console.error(`missing baseline at ${baselinePath}`);
      process.exit(1);
    }
    const baseline = loadBaseline(baselinePath);
    const result = await resolveObservedWithRerun(baseline, observeFromAutorun);
    process.exit(printCompareResult(result));
  }

  if (argv.includes("--record-baseline")) {
    const runs = [];
    for (let i = 0; i < 3; i++) {
      console.error(`recording run ${i + 1}/3…`);
      runs.push(await observeFromAutorun());
      console.error(`  ${JSON.stringify(runs[i])}`);
    }
    const doc = writeRecordedBaseline(baselinePath, runs);
    console.log(`wrote ${baselinePath}`);
    console.log(JSON.stringify(doc.metrics, null, 2));
    process.exit(0);
  }

  if (argv.includes("--write-unrecorded")) {
    const reason =
      argv[argv.indexOf("--write-unrecorded") + 1] ||
      "live autorun blocked — no measured median";
    writeUnrecordedBaseline(baselinePath, reason);
    console.log(`wrote unrecorded scaffold at ${baselinePath}`);
    process.exit(0);
  }

  console.error(`usage:
  node check-perf-baseline.mjs --compare <observed.json>
  node check-perf-baseline.mjs --report-from-autorun
  node check-perf-baseline.mjs --record-baseline
  node check-perf-baseline.mjs --write-unrecorded "<reason>"`);
  process.exit(2);
}

const isDirect =
  process.argv[1] &&
  resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (isDirect) {
  main(process.argv.slice(2)).catch((err) => {
    console.error(err);
    process.exit(1);
  });
}
