# 0062. Relative desktop perf gate from a committed VM baseline

- **Status**: Accepted
- **Date**: 2026-08-07
- **Area**: helm-desktop / CI
- **Related**: openspec/changes/archive/2026-08-07-phase-7-iii-deferred-chrome/,
  ADR-0008, ADR-0019, V2 D10

## Context

Absolute frame budgets remain untrustworthy on the software-rasteriser VM
(`HELM_UI_TRUST_TIMING`). Phase 7-iii still needed a CI-visible regression
signal for new chrome autoruns without pretending wall-clock frame times are
evidence.

## Decision

Commit a `perf-baseline.json` (median of three autorun reports on the
reference VM) and a comparator that fails CI when a metric regresses beyond
`max(+25%, +2 ms absolute)`, with one automatic re-run before failing.
Absolute R9 / frame-budget semantics stay timing-gated and unchanged.

## Alternatives considered

- **Enforce absolute frame budgets in CI now** — rejected: flaky on this host;
  ignored gates teach nothing (R9 lesson).
- **No CI gate until a hardware baseline exists** — rejected: silent
  regressions on roundtrip/query metrics that *are* stable here.

## Consequences

### Positive
- Relative regressions fail closed without trusting frame timers.
### Negative
- Baseline is machine-class specific; other hosts compare relatively, not
  absolutely.
- Until 2027-01-01 the baseline came from the reference VM, which drew faster
  than the GitHub runners that do the comparing, so a good build could fail. It
  is now recorded on a GitHub runner.
### Neutral
- Viewer-scroll autorun segment feeds the same report path.

## References

- Archive: openspec/changes/archive/2026-08-07-phase-7-iii-deferred-chrome/
- `apps/helm-desktop/perf-baseline.json`, `frontend/scripts/check-perf-baseline.mjs`
