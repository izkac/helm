# Mutation testing (`cargo-mutants`)

Phase-1 mutation-testing baseline for `quickthorn-core` and `quickthorn-vfs`, per
[ARCHITECTURE §8.3](ARCHITECTURE.md#83-the-regression-contract) ("mutation
testing … is how we test the tests") and
[§8.4](ARCHITECTURE.md#84-coverage-policy) ("coverage is a floor, not a
target").

Coverage says a line ran. Mutation testing says a line *mattered*: it edits
the source in small, behaviour-changing ways (`>` → `>=`, `&&` → `||`, replace
a function body with a constant) and re-runs the suite. A mutant the suite
still passes on — a **survivor** — is a statement no assertion depends on.

Last run: 2026-07-25 (change `phase-1-vfs-listing`, task 8.4), `cargo-mutants`
27.1.0.

## Verdict

| | Mutants | Caught | **Survived** | Unviable | Timeout |
|---|---:|---:|---:|---:|---:|
| `quickthorn-core` | 380 | 285 | **30** | 50 | 15 |
| `quickthorn-vfs`  | 144 |  66 | **29** | 45 |  4 |
| **Total**   | **524** | **351** | **59** | **95** | **19** |

All 59 survivors are triaged below: **32 got a test**, **27 are documented
deferrals** (27 = 18 provably equivalent mutants + 7 in `#[cfg]` bodies this
platform does not compile + 2 unobservable tuning constants). No survivor was
resolved by deleting code.

After the triage, a confirming re-run over the same 524 mutants reported
**383 caught (up from 351) and 27 missed** — every one of the mutants a test
was written for is now caught.

> One row moved from TEST to EQUIVALENT after the re-run, when the
> wildcard-precedence bug in `glob_match` was fixed (see
> [Found while triaging](#found-while-triaging--and-fixed-in-this-change)) —
> hence 32/27 rather than the 33/26 the re-run itself reported. The test
> written for it is still there and still worth having: it now pins the fixed
> semantics.

27, not 26, because the re-run surfaced one mutant that had been *caught* the
first time and survived the second (`PUMP_QUEUE_DEPTH`'s `* 4` → `/ 4`): a
timing-dependent catch, not a real one. It got its own invariant test rather
than a deferral — see the `session.rs` table — verified by a targeted re-run
of just that site (`-F 'session.rs:112'` → 1 caught, 1 missed, the missed one
being the documented `+ 4` deferral). The steady-state survivor set is
therefore the **27 documented deferrals**, though that exact figure is derived
from the targeted re-run rather than measured by a third full sweep.

Running the sweep twice is worth the wall-clock for exactly this reason: a
mutant that flips between runs is telling you a test is timing-dependent.

Read the survivor table as the useful output of this exercise: two of the
entries (`set_filter`'s narrowing guard and `handle_notify_event`'s whole
mapping table) were real, load-bearing logic with no assertion behind it — and
a third, `glob_match`'s star bookkeeping, led to a genuine behaviour bug even
though the mutant itself turned out to be equivalent once that bug was fixed.

## Scope

Both crates, whole, no `--file` narrowing:

- `quickthorn-core`: `listing.rs`, `session.rs`, `dispatch.rs`, `clock.rs`, `lib.rs`
- `quickthorn-vfs`: `local.rs`, `provider.rs`, `list_pool.rs`, `vpath.rs`,
  `name.rs`, `mount.rs`, `error.rs`, `lib.rs`

Scoping to the Phase-1 modules only was budgeted for and turned out to be
unnecessary — see [Cost](#cost). Nothing is silently excluded.

The other workspace members are **not** in this baseline: `quickthorn-api` is
snapshot-guarded types, `quickthorn-ops`/`quickthorn-platform` are near-empty in Phase 1,
`quickthorn-cli` is a thin shell over `quickthorn-core`, and `quickthorn-testkit` is test
infrastructure (mutating the harness tests the harness's own tests, not the
product). They come in when they carry real logic.

## Reproduce

```sh
cargo install cargo-mutants --locked     # 27.1.0 for the numbers above
cargo mutants -p quickthorn-core -p quickthorn-vfs --jobs 6 --timeout 60
```

- `--jobs 6` — cores minus two on the reference host (8 threads). Each job is
  an independent copy of the source tree with its own build directory, so this
  is the main lever on wall-clock; it also multiplies peak disk use (~370 MB
  per job here).
- `--timeout 60` — per-mutant test timeout, in seconds. **Not optional.**
  Arithmetic mutants inside loop counters (`at += 1` → `at *= 1`) produce
  infinite loops rather than failures; without a timeout the sweep hangs on
  the first one. 19 mutants hit this — see [Timeouts](#timeouts-19).
- `-o <dir>` — write `mutants.out/` somewhere other than the repo root. The
  repo root is `.gitignore`d for it either way, but keeping run artefacts out
  of the working tree makes "did the sweep leave anything behind?" a trivial
  `git status` check.

Results land in `mutants.out/`: `caught.txt`, `missed.txt`, `unviable.txt`,
`timeout.txt` (one mutant per line), `outcomes.json` (everything, machine
readable), and `log/` (the full cargo output per mutant, which is where you go
to find out *why* something was unviable).

Reference host: 11th Gen Intel Core i7-1165G7, 4 cores / 8 threads, 12 GB RAM,
ext4 on SATA SSD, Linux 6.8, rustc 1.91.

## Cost

Measured before committing to the sweep, because the naive projection for a
3 900-line `listing.rs` is "leave it running overnight":

| | Value |
|---|---|
| Mutants listed (`--list \| wc -l`) | 380 (`quickthorn-core`) + 144 (`quickthorn-vfs`) |
| Unmutated baseline | 33 s build + 5 s test |
| Calibration probe | 19 mutants in 233 s wall → ~9.9 s/mutant at `--jobs 6` |
| Projected full sweep | ~63 min (`quickthorn-core`) + ~24 min (`quickthorn-vfs`) |
| **Actual full sweep** | **26 min for all 524** |

The projection was ~3× pessimistic because the probe (`--shard 0/20`, which
takes a *leading slice*, not a spread) landed on `clock.rs`/`dispatch.rs` and
the top of `listing.rs`, where several mutants are unviable and pay a full
failed compile. Steady-state is ~3 s/mutant.

If a future sweep does become impractical (a much larger `quickthorn-core`, or a
slower CI box), narrow it rather than skipping it, and say so here:

```sh
# Phase-1 logic only — the modules that carry sort/filter/session/watch work
cargo mutants -p quickthorn-core --file 'crates/quickthorn-core/src/{listing,session,dispatch}.rs' \
              --jobs 6 --timeout 60
cargo mutants -p quickthorn-vfs  --file 'crates/quickthorn-vfs/src/{local,vpath,mount,name}.rs' \
              --jobs 6 --timeout 60
```

## What "unviable" means (95 of them)

An unviable mutant did not compile, so it was never a test of anything. The
overwhelming majority here are `cargo-mutants` replacing a function body with
`Default::default()` for a return type that has no `Default` (`Instant`,
`CoreSortKey`, `Capabilities`, `&NameKey`, …). This is noise, not signal —
a high unviable count is a property of the type system, not of the suite.
`quickthorn-vfs`'s share is higher (45/144) because its surface is dominated by
handle types and trait defaults returning `Result<T>` for non-`Default` `T`.

## Timeouts (19)

Each of these mutates a loop counter or a loop condition into something that
never terminates — `at += 1` → `at *= 1`, `value /= 10` → `value %= 10`,
`while a && b` → `while a || b`. They are **detected**, not survivors: the
suite does not pass, it fails to finish, which is why `--timeout` is
mandatory. All 19 are in hot scanning loops:

`listing.rs`: `encode_natural_key` (×4), `decimal_digits` (×2),
`inline_key_cmp`, `gallop_position`, `glob_match` (×2), `natural_cmp_bytes`,
`first_difference` (×3), `digit_run` ·
`list_pool.rs`: `Running::pull` (×2), `produce` ·
`provider.rs`: `WatchGuard::drop`

No action taken: a non-terminating mutant carries no information about missing
assertions.

## Survivor triage

Every surviving mutant, with its outcome. `TEST` names the test added;
`EQUIVALENT` means the mutation provably cannot change observable behaviour
(so no test can exist); `PLATFORM` means the mutated code is inside a `#[cfg]`
block this baseline does not compile; `CONSTANT` means a tuning value with no
behavioural contract.

### `quickthorn-core/src/listing.rs` (22)

| Site | Mutation | Outcome |
|---|---|---|
| 53:23 | `1 << 0` → `1 >> 0` (`EntryFlags::DIR`) | **EQUIVALENT** — both are `1`. (`<<` on the `SYMLINK`/`HIDDEN` bits *is* caught.) |
| 113:9 | `RowRef::mtime` → `None` | **TEST** `mtime_round_trips_through_row_ref_and_query_window` — the only prior assertion on this accessor was `assert_eq!(row.mtime(), None)`, on an entry that had no mtime. |
| 510:34 | `\|\|` → `&&` in `query_window`'s early return | **EQUIVALENT** — with the guard weakened, `start >= len` yields an out-of-order range (`.get()` → `None` → `unwrap_or_default()`) and `len == 0` yields an empty range. Both produce the same empty `rows` and the same `total`. |
| 564:13 | `&&` → `\|\|` in `can_narrow` | **TEST** `set_filter_recomputes_from_the_full_view_when_the_pattern_does_not_extend` |
| 565:13 | `&&` → `\|\|` in `can_narrow` | **TEST** (same) |
| 568:51 | `&&` → `\|\|` in `can_narrow` | **TEST** (same) |
| 564:16 | delete `!` in `!is_glob` | **EQUIVALENT** — the guard then only fires when the new pattern is a glob whose literal prefix is the whole previous (wildcard-free) pattern. A whole-name glob match must then start with that prefix, hence contains it, hence is already in the filtered subset: narrowing stays sound. |
| 568:37 | delete `!` in `!prev.is_glob` | **EQUIVALENT** — unsatisfiable. It requires a wildcard-free new pattern that `starts_with` a *glob* pattern's text; that text contains `*` or `?`, so the new pattern would contain one too, contradicting `!is_glob` two conjuncts earlier. |
| 813:31 | `if *occupied` match guard → `true` in `remove_at` | **TEST** `remove_at_refuses_a_slot_that_is_already_free_or_out_of_range` — unreachable through any public path (every caller filters on `occupied` first), but it is what stops one slot being pushed onto `free_list` twice, so it is pinned directly. |
| 1050:9 | `InlineKey::is_full` → `false` | **EQUIVALENT** — a loop early-exit only. `put` already discards bytes past capacity and sets `overflowed`, so the resulting `NameKey` is byte-identical; the encoder just walks further. |
| 1100:14 | `at < name.len()` → `<=` in `encode_natural_key` | **EQUIVALENT** — `name.get(at)` is `None` at `at == len`, and the `let-else` breaks. |
| 1100:27 | `&&` → `\|\|` in the same loop condition | **EQUIVALENT** — same `let-else` break bounds the loop; the extra iterations only re-drop bytes. |
| 1151:25 | `count + 1` → `count * 1` in `put_run_len` | **EQUIVALENT** — a uniform, strictly monotone shift of the long-form digit-count byte, which is only ever *compared*, never decoded. `count ≥ 3` for any run reaching the long form, so the byte stays clear of both `0x00` and `LONG_RUN_MARK`. |
| 1151:25 | `count + 1` → `count - 1` | **EQUIVALENT** — same argument. |
| 1219:26 | `(acc << 8) \| byte` → `^` in `key_tail_be` | **EQUIVALENT** — `acc << 8` has eight zero low bits, so `\|` and `^` agree bit for bit. |
| 1322:28 | `is_truncated()` match guard → `true` in `key_name_cmp` | **EQUIVALENT** — forces the `natural_cmp` fallback on every tie instead of only on truncated keys. The encoding is injective and order-faithful (`distinct_names_never_alias_to_the_same_key`), so the fallback returns the same ordering; only the cost changes. |
| 1406:18 | `if block > 0` → `>=` in `splice_sorted` | **EQUIVALENT** — `copy_within` over an empty range is a no-op. |
| 1447:24 | `lower + step < end` → `<=` in `gallop_position` | **EQUIVALENT** — `view.get(end)` is `None`, so `is_some_and` short-circuits and the loop exits at the same point. |
| 1448:14 | `step *= 2` → `step += 1` in `gallop_position` | **EQUIVALENT** — degrades the exponential probe to a linear one. The bracket invariant (`view[lower + step - 1]` precedes `id`) still holds, so `partition_point` returns the same index; only the comparison count changes. |
| 1620:29 | `star = Some((pi + 1, ni))` → `(pi * 1, ni)` in `glob_match` | **EQUIVALENT** — *as of the wildcard-precedence fix below; see the note.* Resuming at the star's own index simply re-enters the `*` arm for one extra iteration, and the trailing `pattern[pi..].all(== '*')` check is unaffected because `pattern[star_idx] == '*'`. Verified by exhaustive differential comparison over all pattern/name pairs up to length 4 from `{a, b, *, ?, .}`: **0 of 609 961 pairs disagree**. |
| 1739:14 | `at + CHUNK <= shared` → `at * CHUNK` in `first_difference` | **EQUIVALENT** — the word-at-a-time loop is an optimization guarded by `a.get(at..at + CHUNK)`; whatever it skips, the scalar tail loop (which *is* the definition of "first differing byte") handles. |
| 1739:22 | `<=` → `>` in the same condition | **EQUIVALENT** — same argument; this one skips the word loop entirely. |

The last two, plus 1448 and 1322, are pinned indirectly and strongly by
`natural_cmp_matches_char_wise_reference`,
`sorting_by_encoded_keys_equals_sorting_by_the_reference_comparator` and
`batched_landing_equals_one_full_rebuild`: those property tests would fail if
any of them changed an *answer*. They survive because they change only cost,
and cost is asserted in `docs/benchmarks.md`, not here.

### `quickthorn-core/src/session.rs` (8)

| Site | Mutation | Outcome |
|---|---|---|
| 265:9 | `Debug for ListingSession` → no-op | **TEST** `is_empty_tracks_len_and_debug_renders_session_state` |
| 451:9 | `is_empty` → `false` | **TEST** (same) |
| 451:20 | `self.len() == 0` → `!=` | **TEST** (same) |
| 478:9 | `Drop for ListingSession` → `()` | **TEST** `dropping_a_session_raises_the_cancel_flag_its_workers_poll` — the existing drop test only asserted that dropping does not *hang*, which an empty `drop` satisfies trivially. |
| 725:20 | delete `!` in `if !pending.is_empty()` on the `Terminated` branch | **TEST** `a_terminating_watch_stream_applies_its_still_pending_batch` — every other watch test advances the clock past `DEBOUNCE` first, so nothing was ever still pending at termination. Without this, the last change before a watcher goes away is silently dropped. |
| 779:37 | `e.kind == Rescan` → `!=` in `apply_watch_batch` | **TEST** `a_patch_batch_updates_in_place_without_re_enumerating_the_directory` — turns *every* batch into a full re-enumeration. The resulting rows are identical, so only a `list`-call count can see it. |
| 112:44 | `BATCH_SIZE * 4` → `BATCH_SIZE + 4` (`PUMP_QUEUE_DEPTH`) | **CONSTANT** — 1028 is still ≥ one `BATCH_SIZE`, so the pump never blocks mid-batch and listings, batch counts and events are all identical. The exact multiplier bounds in-flight memory and nothing else; pinning it would freeze a tuning knob. |
| 112:44 | `BATCH_SIZE * 4` → `BATCH_SIZE / 4` | **TEST** `pump_queue_stays_at_least_one_full_batch_deep` — **not** in the original survivor set: it was caught on the first sweep and survived the second, from nothing but thread interleaving. 256 is *below* one `BATCH_SIZE`, so the pump blocks partway through filling every batch and the landed-batch count stops being a function of the entry count alone — a real behaviour change that the batch-count tests only notice when the timing goes their way. The constraint its doc comment already states ("several batches deep") is now asserted directly, which kills it deterministically while leaving the multiplier free. |
| 784:37 | `events.len() <= RESORT_THRESHOLD` → `>` | **CONSTANT** — flips which of the two patch strategies runs. They are *specified* to produce identical tables (targeted splice vs. one full rebuild), and the property tests hold them equivalent, so no assertion on state can separate them. To make it observable, `apply_watch_batch` would need a counter probe of the kind `listing.rs` already uses for filter evaluations (`note_filter_match` / `filter_match_calls`), asserted by a scaling test. Deferred rather than built: the threshold is a Phase-1 tuning value with no external contract. |

### `quickthorn-vfs/src/local.rs` (18)

| Site | Mutation | Outcome |
|---|---|---|
| 292:9 | delete `EventKind::Remove(_)` arm | **TEST** `each_confident_notify_kind_maps_to_its_documented_watch_event_kind` |
| 299:9 | delete `Modify(Data \| Metadata)` arm | **TEST** (same) |
| 308:9 | delete `Modify(Name(From))` arm | **TEST** (same) |
| 315:9 | delete `Modify(Name(To))` arm | **TEST** (same) |
| 325:9 | delete the ambiguous-kind arm | **TEST** `ambiguous_kinds_and_backend_errors_escalate_to_rescan` |
| 380:5 | `child_vpath` → `None` | **TEST** `child_vpath_accepts_only_immediate_children_of_the_watched_dir` |
| 381:29 | `event_path.parent()? != resolved_dir` → `==` | **TEST** (same) |
| 477:5 | `mtime_secs` → `Some(0)` | **TEST** `mtime_is_the_files_real_modification_time_not_a_constant` |
| 477:5 | `mtime_secs` → `Some(1)` | **TEST** (same) |
| 477:5 | `mtime_secs` → `Some(-1)` | **TEST** (same) |
| 498:5 | `is_hidden` (unix) → `true` | **TEST** `ordinary_file_is_not_reported_hidden` — the prior test only asserted that a dotfile *is* hidden; a predicate needs both answers. |
| 128:5 | `resolve_fs_path` → `Ok(Default::default())` | **PLATFORM** — `#[cfg(windows)]` body. |
| 504:5 | `is_hidden` (windows) → `false` | **PLATFORM** — `#[cfg(windows)]` body. |
| 504:5 | `is_hidden` (windows) → `true` | **PLATFORM** |
| 506:28 | `&` → `^` in the `FILE_ATTRIBUTE_HIDDEN` test | **PLATFORM** |
| 506:28 | `&` → `\|` | **PLATFORM** |
| 506:52 | `!= 0` → `== 0` | **PLATFORM** |
| 511:5 | `is_hidden` (other) → `true` | **PLATFORM** — `#[cfg(not(any(unix, windows)))]` body. |

The five `handle_notify_event` arms and both `child_vpath` mutants are the
single most interesting finding in `quickthorn-vfs`. The real-filesystem
`watch_tests` could not catch them **by construction**: backend event
coalescing is timing-dependent, so those tests must accept `Rescan` as a
valid outcome for any scenario — and `Rescan` is exactly what a deleted arm
degrades to. The mapping table is now pinned separately, as a pure function,
in `mod notify_mapping_tests`.

The seven `PLATFORM` deferrals are the honest limit of a single-OS baseline:
this run compiles the `#[cfg(unix)]` world, so a mutation inside a
`#[cfg(windows)]` body changes text that never reaches `rustc` and the suite
is trivially unaffected. **Only a mutation run on a Windows host can triage
them.** CI already runs the full test suite on `windows-latest`
(`.github/workflows/ci.yml`), so the *tests* run there; what has never run
there is `cargo mutants`. Closing this gap means one Windows sweep —
`cargo mutants -p quickthorn-vfs --file 'crates/quickthorn-vfs/src/local.rs' --timeout 60`
— which is tracked as a Phase-2 item rather than done here, because a
mutation baseline is only worth establishing on a platform where it will be
re-run.

### `quickthorn-vfs/src/provider.rs` (7)

| Site | Mutation | Outcome |
|---|---|---|
| 437:9 | `VfsProvider::delete` default → `Ok(())` | **TEST** `unsupported_method_yields_unsupported_error` — the default silently claiming a *destructive* operation succeeded is the worst survivor in this table by consequence. The test is now exhaustive over all eight optional trait methods. |
| 443:9 | `VfsProvider::rename` default → `Ok(())` | **TEST** (same) |
| 106:9 | `Debug for ListingStream` → no-op | **TEST** `debug_impls_name_their_type` |
| 213:9 | `Debug for TryRecvResult` → no-op | **TEST** (same) |
| 233:9 | `Debug for WatchSender` → no-op | **TEST** (same) |
| 260:9 | `Debug for WatchGuard` → no-op | **TEST** (same) |
| 299:9 | `Debug for WatchStream` → no-op | **TEST** (same) |

### `quickthorn-vfs/src/vpath.rs` (2)

| Site | Mutation | Outcome |
|---|---|---|
| 24:9 | `Display for VPathError` → no-op | **TEST** `display_impls_render_the_same_text_the_accessors_return` — the message is the entire payload of a parse failure (§8.5: an error must say what failed and why). |
| 147:9 | `Display for VPath` → no-op | **TEST** (same) — `quickthorn_core::dispatch` builds its `PathMismatch` error out of `VPath::to_string()`. |

### `quickthorn-vfs/src/name.rs` (1)

| Site | Mutation | Outcome |
|---|---|---|
| 88:9 | `Hash for VfsName` → `()` | **TEST** `distinct_names_hash_differently_and_work_as_map_keys` — the prior test asserted only that *equal* names hash equally, which a no-op hasher satisfies. |

### `quickthorn-vfs/src/list_pool.rs` (1)

| Site | Mutation | Outcome |
|---|---|---|
| 355:24 | `chunk.len() >= chunk_size` → `<` in `produce` | **EQUIVALENT** — changes chunk granularity to one item per chunk. Chunks are dealt round-robin and the consumer drains its workers in the same round-robin order, so the stream's contents *and* order are invariant under chunk size; only throughput changes. |

## Is this a CI gate?

**No — deliberately, in Phase 1.** Nothing in `.github/workflows/ci.yml` runs
`cargo mutants`, and that is a decision, not an oversight or a lapsed
intention. Recorded here so a future reader does not "restore" a gate that
never existed:

- **Cost.** 26 min on a warm 8-thread laptop, single OS. On shared CI runners,
  across the three-OS matrix, that is a large multiple of the current
  sub-10-minute per-PR budget (§8.6), for a signal that changes slowly.
- **Stability first.** A gate is worth adding once the survivor set is *stable*
  — i.e. a new survivor reliably means a new hole. Right now every Phase-1
  task still adds logic, so the set moves for uninteresting reasons.
- **Equivalent mutants have no clean suppression.** 18 of the 59 survivors
  here are provably equivalent. A gate on "zero survivors" would need a
  maintained skip list; `cargo-mutants`' `--exclude-re` / `mutants.toml` can
  express one, but a stale skip list is worse than no gate — it hides real
  survivors behind an entry someone added years ago.

ARCHITECTURE §8.3 and §8.6 place mutation testing on the **nightly** job, and
that remains the plan. The intended shape when it lands:

- nightly (not per-PR), Linux plus a periodic Windows sweep for the `#[cfg]`
  gap above;
- a `mutants.toml` skip list holding exactly the `EQUIVALENT` rows in this
  document, each with the one-line argument from the table beside it;
- the gate is "no *new* survivor outside the skip list", diffed against this
  baseline — not "zero survivors".

Until then this document *is* the gate: re-run the sweep when
`quickthorn-core`/`quickthorn-vfs` change materially, diff the survivor list against the
tables above, and triage anything new.

## Re-running this, if you have never used `cargo-mutants`

1. `cargo install cargo-mutants --locked`.
2. Make sure `cargo test --workspace` passes first. `cargo-mutants` runs an
   unmutated baseline and refuses to continue if it fails — a red suite makes
   every mutant look "caught".
3. `cargo mutants -p quickthorn-core -p quickthorn-vfs --jobs 6 --timeout 60 -o /tmp/mutants`.
   Expect ~26 min and ~2.5 GB of scratch space (one build directory per job).
   Progress is drawn to a terminal; if you redirect output to a file you will
   see only the summary lines, so poll `mutants.out/*.txt` instead.
4. Read `missed.txt`. Each line is `file:line:col: what was changed`. For a
   survivor you do not understand, `mutants.out/diff/` has the exact patch
   applied.
5. Triage each survivor into exactly one of: **write a test** (the usual and
   the point of the exercise), **delete the code** (the mutation showed it was
   dead), or **document a deferral here** with a specific reason. "Hard to
   test" is not a reason. "Cannot change observable behaviour, because X" and
   "not compiled on this platform" are.
6. Confirm your new tests by re-running: the survivor must move out of
   `missed.txt`. That step is not optional — a test written from a survivor's
   description quite often fails to kill it.
7. Update the tables above, including the counts and the date.

Exit codes are meaningful and non-zero does **not** mean the tool failed:
`0` clean, `1` unviable/other, `2` survivors found, `3` survivors and
timeouts. The runs recorded here exited `3`.

## History

- **2026-07-25** — first baseline (`phase-1-vfs-listing`, task 8.4). 524
  mutants, 59 survivors; 32 resolved with a test, 27 documented deferrals, 0
  by deleting code. 20 new tests across `listing.rs`, `session.rs`,
  `local.rs`, `provider.rs`/`lib.rs`, `name.rs` and `vpath.rs`, plus one
  existing test made exhaustive (`unsupported_method_yields_unsupported_error`).
  Confirming re-run: 383 caught / 27 survivors, all documented, plus one
  flakily-caught mutant promoted to a real test. One survivor
  (`glob_match` 1620:29) moved from TEST to EQUIVALENT after the sweep, when
  the wildcard-precedence bug found during triage was fixed — the re-run's own
  33/26 split predates that fix.

### Found while triaging — and fixed in this change

`glob_match` treated a `*` in the *pattern* as a literal whenever the name had
a `*` at the same position, because the literal-match branch was tested before
the star branch. Consequence: the filter `*` did not match a file literally
named `*a`. This was a pre-existing behaviour bug, not a mutation survivor.
The triaging implementer recorded it rather than patching it — correctly, since
changing filter semantics is not a testing-baseline task's call — and the
coordinator then fixed it: `glob_match`'s arms are reordered so a pattern `*` is
always a wildcard (there is no escaping syntax, so it can never be a literal),
with the affected cases pinned in
`glob_match_handles_literal_wildcards_inside_the_name`.

**The fix changed one row of the table above**, and this is worth reading as a
lesson rather than an erratum. Mutant `1620:29` was triaged as *not* equivalent
on the strength of a 2 152/609 961 differential — a real measurement, taken
against the pre-fix code. The fix made the mutant equivalent, and the recorded
row silently became false: a later sweep would have surfaced `1620:29` in
`missed.txt` while this table claimed it was caught, sending whoever ran it
hunting a regression that does not exist. That is exactly the stale-skip-list
failure this document warns about under *Is this a CI gate?*. **A behaviour fix invalidates every
equivalence argument that reasoned about the old behaviour** — when one lands,
re-run the differential rather than trusting the table.
