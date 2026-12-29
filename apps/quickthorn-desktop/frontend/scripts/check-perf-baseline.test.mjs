/**
 * Unit tests for the relative perf-baseline comparator (task 7.2).
 *
 * Run: node --test scripts/check-perf-baseline.test.mjs
 *
 * Guarantees proved by temporarily flipping expected outcomes (see implementer
 * report): tolerance floor, % regression, metric naming, unrecorded skip,
 * and the one automatic re-run before fail.
 */
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  compareMetrics,
  parseAcceptanceResultLine,
  parseViewerScrollLine,
  percentileToleranceMs,
  pickMedianRun,
  resolveObservedWithRerun,
} from "./check-perf-baseline.mjs";

describe("percentileToleranceMs", () => {
  it("uses +2 ms when 25% of baseline is smaller", () => {
    // baseline 4 → 25% = 1 < 2 → floor wins
    assert.equal(percentileToleranceMs(4), 2);
  });

  it("uses +25% when that exceeds the 2 ms floor", () => {
    // baseline 20 → 25% = 5 > 2
    assert.equal(percentileToleranceMs(20), 5);
  });
});

describe("compareMetrics", () => {
  const baseline = {
    status: "recorded",
    metrics: {
      acceptance_frame_p95_ms: 17,
      acceptance_roundtrip_p95_ms: 2,
      viewer_scroll_frame_p95_ms: 20,
    },
  };

  it("passes when every p95 is within tolerance", () => {
    const observed = {
      acceptance_frame_p95_ms: 18, // +1 < +max(4.25, 2)
      acceptance_roundtrip_p95_ms: 3.5, // +1.5 < +2 floor
      viewer_scroll_frame_p95_ms: 24, // +4 < +5 (25%)
    };
    const result = compareMetrics(baseline, observed);
    assert.equal(result.ok, true);
    assert.equal(result.failures.length, 0);
  });

  it("fails naming metric, baseline, observed, and tolerance", () => {
    const observed = {
      acceptance_frame_p95_ms: 17,
      acceptance_roundtrip_p95_ms: 2,
      // 20 + 5 = 25 allowed; 30 exceeds
      viewer_scroll_frame_p95_ms: 30,
    };
    const result = compareMetrics(baseline, observed);
    assert.equal(result.ok, false);
    assert.equal(result.failures.length, 1);
    const f = result.failures[0];
    assert.equal(f.metric, "viewer_scroll_frame_p95_ms");
    assert.equal(f.baseline, 20);
    assert.equal(f.observed, 30);
    assert.equal(f.tolerance_ms, 5);
    assert.match(
      f.message,
      /viewer_scroll_frame_p95_ms.*baseline=20.*observed=30.*tolerance=\+5/,
    );
  });

  it("skips with warning when baseline status is unrecorded", () => {
    const result = compareMetrics(
      { status: "unrecorded", metrics: {} },
      { acceptance_frame_p95_ms: 99 },
    );
    assert.equal(result.ok, true);
    assert.equal(result.skipped, true);
    assert.match(result.warning, /unrecorded/i);
  });
});

describe("pickMedianRun", () => {
  it("returns the median of three numeric runs per metric", () => {
    const runs = [
      {
        acceptance_frame_p95_ms: 10,
        acceptance_roundtrip_p95_ms: 1,
        viewer_scroll_frame_p95_ms: 30,
      },
      {
        acceptance_frame_p95_ms: 20,
        acceptance_roundtrip_p95_ms: 3,
        viewer_scroll_frame_p95_ms: 10,
      },
      {
        acceptance_frame_p95_ms: 12,
        acceptance_roundtrip_p95_ms: 2,
        viewer_scroll_frame_p95_ms: 20,
      },
    ];
    assert.deepEqual(pickMedianRun(runs), {
      acceptance_frame_p95_ms: 12,
      acceptance_roundtrip_p95_ms: 2,
      viewer_scroll_frame_p95_ms: 20,
    });
  });
});

describe("parse lines", () => {
  it("parses QUICKTHORN_UI_RESULT JSON for acceptance p95s", () => {
    const line =
      'QUICKTHORN_UI_RESULT {"passed":true,"frame_p95_ms":17.2,"roundtrip_p95_ms":1.8,"frame_p50_ms":9}';
    assert.deepEqual(parseAcceptanceResultLine(line), {
      acceptance_frame_p95_ms: 17.2,
      acceptance_roundtrip_p95_ms: 1.8,
    });
  });

  it("parses VIEWER_UI_OK scroll frame p95", () => {
    const line =
      "VIEWER_UI_OK opened=text mode_after=hex closed=true scroll_pages=4 scroll_frames=40 frame_p50_ms=9.10 frame_p95_ms=18.50";
    assert.deepEqual(parseViewerScrollLine(line), {
      viewer_scroll_frame_p95_ms: 18.5,
    });
  });
});

describe("resolveObservedWithRerun", () => {
  it("returns first observation when it passes", async () => {
    let calls = 0;
    const observe = async () => {
      calls += 1;
      return {
        acceptance_frame_p95_ms: 17,
        acceptance_roundtrip_p95_ms: 2,
        viewer_scroll_frame_p95_ms: 20,
      };
    };
    const result = await resolveObservedWithRerun(baselineFixture(), observe);
    assert.equal(result.ok, true);
    assert.equal(calls, 1);
    assert.equal(result.attempts, 1);
  });

  it("re-runs once before failing a regression", async () => {
    let calls = 0;
    const observe = async () => {
      calls += 1;
      return {
        acceptance_frame_p95_ms: 17,
        acceptance_roundtrip_p95_ms: 2,
        viewer_scroll_frame_p95_ms: 40, // always over
      };
    };
    const result = await resolveObservedWithRerun(baselineFixture(), observe);
    assert.equal(result.ok, false);
    assert.equal(calls, 2);
    assert.equal(result.attempts, 2);
  });

  it("passes on the second attempt after a flaky first", async () => {
    let calls = 0;
    const observe = async () => {
      calls += 1;
      if (calls === 1) {
        return {
          acceptance_frame_p95_ms: 17,
          acceptance_roundtrip_p95_ms: 2,
          viewer_scroll_frame_p95_ms: 40,
        };
      }
      return {
        acceptance_frame_p95_ms: 17,
        acceptance_roundtrip_p95_ms: 2,
        viewer_scroll_frame_p95_ms: 20,
      };
    };
    const result = await resolveObservedWithRerun(baselineFixture(), observe);
    assert.equal(result.ok, true);
    assert.equal(calls, 2);
  });
});

function baselineFixture() {
  return {
    status: "recorded",
    metrics: {
      acceptance_frame_p95_ms: 17,
      acceptance_roundtrip_p95_ms: 2,
      viewer_scroll_frame_p95_ms: 20,
    },
  };
}
