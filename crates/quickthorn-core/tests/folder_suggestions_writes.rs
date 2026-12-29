//! Tasks 3.4–3.5: locked suggestion writes, Forget, Clear, and settings transitions.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::cmp::Ordering;
use std::fs::OpenOptions;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering as AtomicOrdering};
use std::sync::Arc;
use std::time::Duration;

use quickthorn_api::{
    ApiErrorKind, ExclusionPurgeOutcome, FavoritePathSegment, FolderSuggestionsStatus,
    ForgetSuggestionOutcome, SuggestionSettingsTransition,
};
use quickthorn_core::suggestions::{
    cmp_rank, exclusion_pattern, normalize_exclusion_separators, read_store, round_visits,
    write_store, AdmitOutcome, FixedUtcDay, PollAction, ReadStore, SuggestionPath,
    SuggestionSettingsProbe, SuggestionWriter, UtcDaySource, VisitRecord, WriteReport,
    WriteSchedule, WriterParts, CORRUPT_FILE_NAME, FILE_NAME, HALF_LIFE_DAYS, LOCK_FILE_NAME,
    LOCK_WAIT, MAX_EXCLUSION_PATTERNS, RECHECK_INTERVAL, RECORD_CAP, VISIT_ROUNDING,
    VISIT_SATURATION, WRITE_DEBOUNCE, WRITE_FORCE_AFTER,
};
use quickthorn_core::Clock;
use quickthorn_testkit::TestClock;

const TODAY: i64 = 20_000;

#[derive(Clone)]
struct Flag(Arc<AtomicBool>);

impl SuggestionSettingsProbe for Flag {
    fn suggestions_effective(
        &self,
    ) -> Result<bool, quickthorn_core::suggestions::SuggestionStoreError> {
        Ok(self.0.load(AtomicOrdering::SeqCst))
    }
}

fn flag(on: bool) -> Flag {
    Flag(Arc::new(AtomicBool::new(on)))
}

fn text_path(parts: &[&str]) -> SuggestionPath {
    SuggestionPath::Local {
        segments: parts
            .iter()
            .map(|value| FavoritePathSegment::Text {
                value: (*value).to_owned(),
            })
            .collect(),
    }
}

fn visit_steps(value: f64) -> i64 {
    (value / VISIT_ROUNDING).round() as i64
}

fn parts(clock: &Arc<TestClock>, day: i64) -> WriterParts {
    let stepped = Arc::clone(clock);
    WriterParts {
        clock: Arc::clone(clock) as Arc<dyn Clock>,
        day: Arc::new(FixedUtcDay(day)),
        park: Arc::new(move |slice| stepped.advance(slice)),
    }
}

fn open_at(dir: &Path, probe: Flag, clock: &Arc<TestClock>) -> SuggestionWriter<Flag> {
    SuggestionWriter::open(dir.join(FILE_NAME), probe, parts(clock, TODAY)).expect("open writer")
}

fn temp_dir() -> tempfile::TempDir {
    tempfile::tempdir().expect("temp dir")
}

fn ready(path: &Path) -> quickthorn_core::suggestions::StoreSnapshot {
    match read_store(path, TODAY) {
        ReadStore::Ready(snapshot) => snapshot,
        ReadStore::Missing => panic!("suggestions file {} is missing", path.display()),
        other => panic!(
            "suggestions file {} did not load: {other:?}",
            path.display()
        ),
    }
}

fn holds(snapshot: &quickthorn_core::suggestions::StoreSnapshot, path: &SuggestionPath) -> bool {
    snapshot.records.iter().any(|record| &record.path == path)
}

fn steps_of(snapshot: &quickthorn_core::suggestions::StoreSnapshot, path: &SuggestionPath) -> i64 {
    let record = snapshot
        .records
        .iter()
        .find(|record| &record.path == path)
        .expect("folder present");
    visit_steps(record.visits)
}

fn hold_lock(dir: &Path) -> std::fs::File {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(LOCK_FILE_NAME))
        .expect("lock file");
    file.try_lock().expect("lock is free to take");
    file
}

fn lowest_ranked(paths: &[SuggestionPath]) -> usize {
    let mut worst = 0;
    for index in 1..paths.len() {
        let left = VisitRecord {
            path: paths[index].clone(),
            visits: 1.0,
            last_visit: TODAY,
        };
        let right = VisitRecord {
            path: paths[worst].clone(),
            visits: 1.0,
            last_visit: TODAY,
        };
        if cmp_rank(&left, &right, TODAY) == Ordering::Greater {
            worst = index;
        }
    }
    worst
}

#[test]
fn writes_two_handles_keep_both_visits() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut first = open_at(dir.path(), flag(true), &clock);
    let mut second = open_at(dir.path(), flag(true), &clock);
    let alpha = text_path(&["alpha"]);
    let beta = text_path(&["beta"]);
    first.record_visit(alpha.clone()).expect("record alpha");
    second.record_visit(beta.clone()).expect("record beta");
    first.flush().expect("flush first");
    second.flush().expect("flush second");

    let loaded = ready(&dir.path().join(FILE_NAME));
    assert_eq!(loaded.records.len(), 2);
    assert_eq!(loaded.epoch, 0);
    assert_eq!(steps_of(&loaded, &alpha), visit_steps(1.0));
    assert_eq!(steps_of(&loaded, &beta), visit_steps(1.0));
}

#[test]
fn writes_clear_is_not_resurrected_by_a_later_flush() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut first = open_at(dir.path(), flag(true), &clock);
    let kept = text_path(&["kept"]);
    let extra = text_path(&["pending-extra"]);
    first.record_visit(kept.clone()).expect("record");
    first.flush().expect("seed");

    let mut second = open_at(dir.path(), flag(true), &clock);
    second.record_visit(extra.clone()).expect("pending visit");
    let removed = first.clear().expect("clear");
    assert!(removed.removed >= 1);
    let after_clear = std::fs::read(dir.path().join(FILE_NAME)).expect("cleared file");

    second.flush().expect("flush stale pending");
    let after_flush = std::fs::read(dir.path().join(FILE_NAME)).expect("file after flush");
    assert_eq!(after_flush, after_clear);
    let loaded = ready(&dir.path().join(FILE_NAME));
    assert!(loaded.records.is_empty());
    assert!(loaded.epoch > 0);
    assert!(!holds(&loaded, &kept));
    assert!(!holds(&loaded, &extra));
    assert!(second.records().is_empty());
}

#[test]
fn writes_busy_lock_keeps_deltas_until_a_later_flush() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut writer = open_at(dir.path(), flag(true), &clock);
    let folder = text_path(&["later"]);
    writer.record_visit(folder.clone()).expect("record");
    let held = hold_lock(dir.path());
    let before = clock.now();
    let busy = writer.flush().expect_err("lock is held");
    assert_eq!(busy.api_kind(), ApiErrorKind::SuggestionsLockBusy);
    assert!(clock.now().saturating_duration_since(before) >= LOCK_WAIT);
    assert!(writer.pending_contains(&folder));
    assert!(!dir.path().join(FILE_NAME).exists());
    drop(held);

    writer.flush().expect("retry");
    let loaded = ready(&dir.path().join(FILE_NAME));
    assert_eq!(loaded.records.len(), 1);
    assert_eq!(steps_of(&loaded, &folder), visit_steps(1.0));
}

#[test]
fn writes_io_failure_keeps_deltas_until_a_later_flush() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let fail = Arc::new(AtomicBool::new(true));
    let fail_once = Arc::clone(&fail);
    let mut writer = SuggestionWriter::open_with_publish(
        dir.path().join(FILE_NAME),
        flag(true),
        parts(&clock, TODAY),
        move |path, snapshot, today| {
            if fail_once.swap(false, AtomicOrdering::SeqCst) {
                return Err(quickthorn_core::suggestions::StoreWriteError::Io {
                    path: path.display().to_string(),
                    message: "injected write failure".into(),
                });
            }
            write_store(path, snapshot, today)
        },
    )
    .expect("open");
    let folder = text_path(&["retry-me"]);
    writer.record_visit(folder.clone()).expect("record");
    let failed = writer.flush().expect_err("injected failure");
    assert_eq!(failed.api_kind(), ApiErrorKind::SuggestionsIo);
    assert!(writer.pending_contains(&folder));
    assert!(!dir.path().join(FILE_NAME).exists());

    writer.flush().expect("retry");
    let loaded = ready(&dir.path().join(FILE_NAME));
    assert_eq!(loaded.records.len(), 1);
    assert_eq!(steps_of(&loaded, &folder), visit_steps(1.0));
}

#[test]
fn writes_pending_bound_drops_the_lowest_ranked_folder() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut writer = open_at(dir.path(), flag(true), &clock);
    let paths: Vec<SuggestionPath> = (0..=RECORD_CAP)
        .map(|index| text_path(&[&format!("folder-{index:04}")]))
        .collect();
    let worst = lowest_ranked(&paths);
    let kept = if worst == 0 { 1 } else { 0 };
    assert_ne!(paths[worst], paths[kept]);
    for path in &paths {
        writer.record_visit(path.clone()).expect("record");
    }
    assert_eq!(writer.pending_count(), RECORD_CAP);
    assert!(!writer.pending_contains(&paths[worst]));
    assert!(writer.pending_contains(&paths[kept]));

    writer.flush().expect("flush");
    let loaded = ready(&dir.path().join(FILE_NAME));
    assert_eq!(loaded.records.len(), RECORD_CAP);
    assert!(!holds(&loaded, &paths[worst]));
    assert!(holds(&loaded, &paths[kept]));
    assert_eq!(steps_of(&loaded, &paths[kept]), visit_steps(1.0));
}

#[test]
fn writes_setting_off_at_flush_writes_nothing() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let probe = flag(true);
    let mut writer = open_at(dir.path(), probe.clone(), &clock);
    let first = text_path(&["already"]);
    writer.record_visit(first).expect("seed");
    writer.flush().expect("seed flush");
    let seeded = std::fs::read(dir.path().join(FILE_NAME)).expect("seed bytes");

    let extra = text_path(&["not-written"]);
    writer.record_visit(extra.clone()).expect("pending");
    probe.0.store(false, AtomicOrdering::SeqCst);
    let report = writer.flush().expect("flush while off");
    assert!(matches!(report, WriteReport::Disabled));
    assert_eq!(
        std::fs::read(dir.path().join(FILE_NAME)).expect("bytes"),
        seeded
    );
    assert_eq!(writer.pending_count(), 0);
    assert!(!writer.is_recording());
    let refused = writer.record_visit(extra).expect_err("recording stopped");
    assert_eq!(refused.api_kind(), ApiErrorKind::SuggestionsStoreInactive);
    assert_eq!(
        std::fs::read(dir.path().join(FILE_NAME)).expect("bytes unchanged"),
        seeded
    );
}

#[test]
fn writes_recheck_drops_cleared_data_without_a_query_read() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut first = open_at(dir.path(), flag(true), &clock);
    let folder = text_path(&["shown"]);
    first.record_visit(folder.clone()).expect("record");
    first.flush().expect("seed");

    let idle_clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut idle = open_at(dir.path(), flag(true), &idle_clock);
    assert!(idle.records().iter().any(|record| record.path == folder));
    first.clear().expect("clear");
    let cleared = std::fs::read(dir.path().join(FILE_NAME)).expect("cleared bytes");

    idle_clock.advance(RECHECK_INTERVAL - Duration::from_secs(1));
    let early = idle.poll();
    assert!(matches!(early.action, PollAction::Idle));
    assert!(idle.records().iter().any(|record| record.path == folder));

    idle_clock.advance(Duration::from_secs(1));
    let checked = idle.poll();
    assert!(matches!(
        checked.action,
        PollAction::Rechecked { dropped: true }
    ));
    assert!(idle.records().is_empty());
    assert_eq!(
        std::fs::read(dir.path().join(FILE_NAME)).expect("idle process did not write"),
        cleared
    );
}

#[test]
fn writes_poll_writes_when_the_debounce_elapses() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut writer = open_at(dir.path(), flag(true), &clock);
    let folder = text_path(&["debounced"]);
    writer.record_visit(folder.clone()).expect("record");
    let early = writer.poll();
    assert!(matches!(early.action, PollAction::Idle));
    assert!(!dir.path().join(FILE_NAME).exists());

    clock.advance(WRITE_DEBOUNCE);
    let due = writer.poll();
    assert!(matches!(
        due.action,
        PollAction::Wrote(WriteReport::Wrote { .. })
    ));
    let loaded = ready(&dir.path().join(FILE_NAME));
    assert_eq!(loaded.records.len(), 1);
    assert!(holds(&loaded, &folder));
}

#[test]
fn writes_policy_debounce_force_after_and_recheck_are_independent() {
    let clock = TestClock::new(Duration::ZERO);
    let start = clock.now();
    let mut schedule = WriteSchedule::starting_at(start);
    assert!(!schedule.write_due(start));
    assert!(!schedule.recheck_due(start));
    assert_eq!(schedule.wake_at(start), start + RECHECK_INTERVAL);

    schedule.note_change(start);
    assert!(!schedule.write_due(start + Duration::from_secs(4)));
    assert!(schedule.write_due(start + WRITE_DEBOUNCE));
    assert_eq!(schedule.wake_at(start), start + WRITE_DEBOUNCE);

    let mut reset = WriteSchedule::starting_at(start);
    reset.note_change(start);
    reset.note_change(start + Duration::from_secs(4));
    assert!(
        !reset.write_due(start + Duration::from_secs(8)),
        "a later edit restarts the 5s wait"
    );
    assert!(reset.write_due(start + Duration::from_secs(9)));

    let mut forced = WriteSchedule::starting_at(start);
    let mut at = start;
    forced.note_change(at);
    while at.saturating_duration_since(start) < Duration::from_secs(28) {
        at += Duration::from_secs(4);
        forced.note_change(at);
    }
    assert_eq!(at.saturating_duration_since(start), Duration::from_secs(28));
    assert!(!forced.write_due(start + Duration::from_secs(29)));
    assert!(forced.write_due(start + WRITE_FORCE_AFTER));

    assert!(!schedule.recheck_due(start + Duration::from_secs(29)));
    assert!(schedule.recheck_due(start + RECHECK_INTERVAL));
    schedule.note_rechecked(start + RECHECK_INTERVAL);
    let second = start + RECHECK_INTERVAL;
    assert!(!schedule.recheck_due(second + Duration::from_secs(29)));
    assert!(schedule.recheck_due(second + RECHECK_INTERVAL));

    schedule.note_persisted();
    assert!(!schedule.write_due(start + Duration::from_secs(60)));
}

fn file_names(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .filter_map(|path| {
            Path::new(path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .collect()
}

fn refusing_directory(path: &Path) -> std::io::Result<()> {
    if std::fs::metadata(path)
        .map(|meta| meta.is_dir())
        .unwrap_or(false)
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "refusing to delete a directory",
        ));
    }
    std::fs::remove_file(path)
}

#[test]
fn maintain_forget_removes_one_folder_and_a_later_visit_starts_over() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut writer = open_at(dir.path(), flag(true), &clock);
    let gone = text_path(&["gone"]);
    let kept = text_path(&["kept"]);
    for _ in 0..3 {
        writer.record_visit(gone.clone()).expect("visit gone");
    }
    writer.record_visit(kept.clone()).expect("visit kept");
    writer.flush().expect("seed");
    let seeded = ready(&dir.path().join(FILE_NAME));
    assert_eq!(steps_of(&seeded, &gone), visit_steps(3.0));
    let epoch = seeded.epoch;

    let report = writer.forget(&gone, false, &[]).expect("forget");
    assert_eq!(report.outcome, ForgetSuggestionOutcome::Forgotten);
    assert!(report.pattern.is_none());
    let loaded = ready(&dir.path().join(FILE_NAME));
    assert!(!holds(&loaded, &gone));
    assert_eq!(steps_of(&loaded, &kept), visit_steps(1.0));
    assert!(loaded.epoch > epoch);

    writer.record_visit(gone.clone()).expect("visit again");
    writer.flush().expect("flush again");
    let again = ready(&dir.path().join(FILE_NAME));
    assert_eq!(steps_of(&again, &gone), visit_steps(1.0));
    assert_eq!(steps_of(&again, &kept), visit_steps(1.0));
}

#[test]
fn maintain_forget_of_an_unknown_folder_keeps_the_file() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut writer = open_at(dir.path(), flag(true), &clock);
    let kept = text_path(&["kept"]);
    writer.record_visit(kept.clone()).expect("visit");
    writer.flush().expect("seed");
    let before = std::fs::read(dir.path().join(FILE_NAME)).expect("bytes");
    let epoch = writer.epoch();

    let report = writer
        .forget(&text_path(&["missing"]), false, &[])
        .expect("forget");
    assert_eq!(report.outcome, ForgetSuggestionOutcome::NotPresent);
    assert!(report.pattern.is_none());
    assert_eq!(writer.epoch(), epoch);
    assert_eq!(
        std::fs::read(dir.path().join(FILE_NAME)).expect("bytes"),
        before
    );
    assert!(holds(&ready(&dir.path().join(FILE_NAME)), &kept));
}

#[test]
fn maintain_forget_exclude_returns_the_exact_folder() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut writer = open_at(dir.path(), flag(true), &clock);
    let taxes = text_path(&["Private", "taxes"]);
    let other = text_path(&["work"]);
    writer.record_visit(taxes.clone()).expect("taxes");
    writer.record_visit(other.clone()).expect("work");
    writer.flush().expect("seed");

    let report = writer
        .forget(&taxes, true, &[])
        .expect("forget and exclude");
    assert_eq!(
        report.outcome,
        ForgetSuggestionOutcome::ForgottenAndExcluded
    );
    let pattern = report.pattern.expect("pattern");
    assert_eq!(pattern, exclusion_pattern(&taxes).expect("pattern"));
    assert_eq!(pattern, "/Private/taxes");
    assert!(!pattern.contains('\\'));
    assert_eq!(
        normalize_exclusion_separators(r"~\Private\taxes"),
        "~/Private/taxes"
    );
    let loaded = ready(&dir.path().join(FILE_NAME));
    assert!(!holds(&loaded, &taxes));
    assert!(holds(&loaded, &other));
    assert!(loaded.epoch > 0);
}

#[test]
fn maintain_forget_exclude_over_the_limit_changes_nothing() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut writer = open_at(dir.path(), flag(true), &clock);
    let folder = text_path(&["kept"]);
    writer.record_visit(folder.clone()).expect("visit");
    writer.flush().expect("seed");
    let before = std::fs::read(dir.path().join(FILE_NAME)).expect("bytes");
    let patterns: Vec<String> = (0..MAX_EXCLUSION_PATTERNS)
        .map(|index| format!("/kept/{index}"))
        .collect();
    assert_eq!(patterns.len(), MAX_EXCLUSION_PATTERNS);

    let error = writer.forget(&folder, true, &patterns).expect_err("limit");
    let max = u32::try_from(patterns.len()).expect("limit fits");
    assert_eq!(
        error.api_kind(),
        ApiErrorKind::SuggestionsExclusionLimit { max }
    );
    assert_eq!(
        std::fs::read(dir.path().join(FILE_NAME)).expect("bytes"),
        before
    );
    assert!(writer.records().iter().any(|record| record.path == folder));
    assert_eq!(writer.epoch(), ready(&dir.path().join(FILE_NAME)).epoch);
}

#[test]
fn maintain_clear_reports_the_removed_count_and_keeps_recording() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut writer = open_at(dir.path(), flag(true), &clock);
    let folders: Vec<SuggestionPath> = (0..137)
        .map(|index| text_path(&[&format!("row-{index:03}")]))
        .collect();
    let total = u64::try_from(folders.len()).expect("count");
    for folder in &folders {
        writer.record_visit(folder.clone()).expect("visit");
    }
    writer.flush().expect("seed");
    let epoch = writer.epoch();

    let outcome = writer.clear().expect("clear");
    assert_eq!(outcome.removed, total);
    let loaded = ready(&dir.path().join(FILE_NAME));
    assert!(loaded.records.is_empty());
    assert!(loaded.epoch > epoch);
    assert!(writer.is_recording());

    let fresh = text_path(&["after-clear"]);
    writer.record_visit(fresh.clone()).expect("new visit");
    writer.flush().expect("flush");
    assert!(holds(&ready(&dir.path().join(FILE_NAME)), &fresh));
}

#[test]
fn maintain_clear_while_the_lock_is_busy_keeps_the_file() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut writer = open_at(dir.path(), flag(true), &clock);
    let folder = text_path(&["kept"]);
    writer.record_visit(folder.clone()).expect("visit");
    writer.flush().expect("seed");
    let before = std::fs::read(dir.path().join(FILE_NAME)).expect("bytes");
    let live = writer.records().len();
    let held = hold_lock(dir.path());

    let error = writer.clear().expect_err("busy");
    assert_eq!(error.api_kind(), ApiErrorKind::SuggestionsLockBusy);
    assert_eq!(writer.records().len(), live);
    assert_eq!(
        std::fs::read(dir.path().join(FILE_NAME)).expect("bytes"),
        before
    );
    drop(held);

    let outcome = writer.clear().expect("clear");
    assert_eq!(outcome.removed, u64::try_from(live).expect("count"));
    assert!(ready(&dir.path().join(FILE_NAME)).records.is_empty());
}

#[test]
fn maintain_disable_deletes_the_store_temp_sibling_and_backup() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut writer = open_at(dir.path(), flag(true), &clock);
    let store = dir.path().join(FILE_NAME);
    let temp = dir.path().join(format!("{FILE_NAME}.7-1.tmp"));
    let backup = dir.path().join(CORRUPT_FILE_NAME);
    std::fs::write(&store, b"store-body").expect("store");
    std::fs::write(&temp, b"temp-body").expect("temp");
    std::fs::write(&backup, b"backup-body").expect("backup");

    let report = writer
        .apply_settings_transition(true, false, &[], &[], |_| false)
        .expect("disable");
    assert!(matches!(
        report.disabled,
        Some(SuggestionSettingsTransition::Deleted {})
    ));
    assert!(!report.fresh);
    assert!(report.purge.is_none());
    assert!(!store.exists());
    assert!(!temp.exists());
    assert!(!backup.exists());
    assert!(dir.path().join(LOCK_FILE_NAME).exists());
    assert!(writer.records().is_empty());
    assert!(!writer.is_recording());
    let refused = writer
        .record_visit(text_path(&["later"]))
        .expect_err("stopped");
    assert_eq!(refused.api_kind(), ApiErrorKind::SuggestionsStoreInactive);
    assert!(!store.exists());
}

#[test]
fn maintain_disable_names_a_temp_directory_it_does_not_remove() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut writer = open_at(dir.path(), flag(true), &clock);
    let store = dir.path().join(FILE_NAME);
    let temp = dir.path().join(format!("{FILE_NAME}.7-1.tmp"));
    let backup = dir.path().join(CORRUPT_FILE_NAME);
    let directory = dir.path().join(format!("{FILE_NAME}.9-2.tmp"));
    std::fs::write(&store, b"store-body").expect("store");
    std::fs::write(&temp, b"temp-body").expect("temp");
    std::fs::write(&backup, b"backup-body").expect("backup");
    std::fs::create_dir(&directory).expect("directory");
    std::fs::write(directory.join("kept.txt"), b"do-not-delete").expect("child");

    let report = writer
        .apply_settings_transition(true, false, &[], &[], |_| false)
        .expect("disable");
    let Some(SuggestionSettingsTransition::Remaining { paths }) = report.disabled else {
        panic!("a directory must be reported, not deleted");
    };
    assert_eq!(file_names(&paths), vec![format!("{FILE_NAME}.9-2.tmp")]);
    assert!(!store.exists());
    assert!(!temp.exists());
    assert!(!backup.exists());
    assert_eq!(
        std::fs::read(directory.join("kept.txt")).expect("child"),
        b"do-not-delete"
    );
}

#[test]
fn maintain_failed_delete_is_retried_the_next_time_suggestions_are_opened() {
    let dir = temp_dir();
    let store = dir.path().join(FILE_NAME);
    let attempts = Arc::new(AtomicUsize::new(0));
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let delete_file = {
        let attempts = Arc::clone(&attempts);
        move |path: &Path| {
            if attempts.fetch_add(1, AtomicOrdering::SeqCst) == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "injected delete failure",
                ));
            }
            refusing_directory(path)
        }
    };
    let mut writer = SuggestionWriter::open_with_hooks(
        store.clone(),
        flag(true),
        parts(&clock, TODAY),
        write_store,
        delete_file,
    )
    .expect("open");
    writer.record_visit(text_path(&["learned"])).expect("visit");
    writer.flush().expect("seed");
    let before = std::fs::read(&store).expect("bytes");

    let report = writer
        .apply_settings_transition(true, false, &[], &[], |_| false)
        .expect("disable");
    let Some(SuggestionSettingsTransition::Remaining { paths }) = report.disabled else {
        panic!("the failed delete must name the file");
    };
    assert!(file_names(&paths).iter().any(|name| name == FILE_NAME));
    assert_eq!(std::fs::read(&store).expect("bytes"), before);
    assert!(!writer.is_recording());
    assert!(writer.records().is_empty());
    let refused = writer
        .record_visit(text_path(&["later"]))
        .expect_err("stopped");
    assert_eq!(refused.api_kind(), ApiErrorKind::SuggestionsStoreInactive);
    assert_eq!(std::fs::read(&store).expect("bytes"), before);

    let retry = {
        let attempts = Arc::clone(&attempts);
        move |path: &Path| {
            let _ = attempts.fetch_add(1, AtomicOrdering::SeqCst);
            refusing_directory(path)
        }
    };
    let opened = SuggestionWriter::open_with_hooks(
        store.clone(),
        flag(false),
        parts(&clock, TODAY),
        write_store,
        retry,
    )
    .expect("open while off");
    assert!(
        matches!(
            opened.cleanup(),
            Some(SuggestionSettingsTransition::Deleted {})
        ),
        "the next open deletes the file the first attempt left behind"
    );
    assert!(!store.exists());
}

#[test]
fn maintain_reenable_starts_from_a_fresh_instance() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut writer = open_at(dir.path(), flag(true), &clock);
    writer.record_visit(text_path(&["old"])).expect("visit");
    writer.flush().expect("seed");
    let old_instance = writer.instance().expect("instance").to_owned();

    let off = writer
        .apply_settings_transition(true, false, &[], &[], |_| false)
        .expect("disable");
    assert!(matches!(
        off.disabled,
        Some(SuggestionSettingsTransition::Deleted {})
    ));
    let on = writer
        .apply_settings_transition(false, true, &[], &[], |_| false)
        .expect("enable");
    assert!(on.fresh);
    assert!(writer.records().is_empty());
    let new_instance = writer.instance().expect("fresh instance").to_owned();
    assert_ne!(new_instance, old_instance);
    let loaded = ready(&dir.path().join(FILE_NAME));
    assert_eq!(loaded.instance, new_instance);
    assert!(loaded.records.is_empty());
    assert_eq!(loaded.epoch, 0);
}

#[test]
fn maintain_open_while_off_deletes_leftover_files() {
    let dir = temp_dir();
    let store = dir.path().join(FILE_NAME);
    let temp = dir.path().join(format!("{FILE_NAME}.4-1.tmp"));
    let backup = dir.path().join(CORRUPT_FILE_NAME);
    std::fs::write(&store, b"leftover").expect("store");
    std::fs::write(&temp, b"leftover-temp").expect("temp");
    std::fs::write(&backup, b"leftover-backup").expect("backup");
    let clock = Arc::new(TestClock::new(Duration::ZERO));

    let writer = open_at(dir.path(), flag(false), &clock);
    assert!(matches!(
        writer.cleanup(),
        Some(SuggestionSettingsTransition::Deleted {})
    ));
    assert!(!store.exists());
    assert!(!temp.exists());
    assert!(!backup.exists());
    assert!(!writer.is_recording());
}

#[test]
fn maintain_purge_completes_unless_the_lock_is_busy() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut writer = open_at(dir.path(), flag(true), &clock);
    let alpha = text_path(&["alpha"]);
    let beta = text_path(&["beta"]);
    writer.record_visit(alpha.clone()).expect("alpha");
    writer.record_visit(beta.clone()).expect("beta");
    writer.flush().expect("seed");
    let before = std::fs::read(dir.path().join(FILE_NAME)).expect("bytes");
    let held = hold_lock(dir.path());

    let before_epoch = ready(&dir.path().join(FILE_NAME)).epoch;
    let match_alpha = alpha.clone();
    let pending = writer
        .apply_settings_transition(true, true, &[], &["/alpha".to_owned()], move |path| {
            path == &match_alpha
        })
        .expect("purge");
    assert_eq!(pending.purge, Some(ExclusionPurgeOutcome::Pending));
    assert!(pending.disabled.is_none());
    assert_eq!(
        std::fs::read(dir.path().join(FILE_NAME)).expect("bytes"),
        before
    );
    assert!(
        writer.records().iter().all(|record| record.path != alpha),
        "a busy purge hides matching records immediately"
    );
    assert!(writer.records().iter().any(|record| record.path == beta));
    assert!(!writer.pending_contains(&alpha));
    assert_eq!(
        writer.record_visit(alpha.clone()).expect("matched visit"),
        AdmitOutcome::Rejected
    );
    assert!(writer.records().iter().all(|record| record.path != alpha));
    assert!(!writer.pending_contains(&alpha));
    drop(held);

    writer
        .flush()
        .expect("next write applies the remembered purge");
    let loaded = ready(&dir.path().join(FILE_NAME));
    assert!(!holds(&loaded, &alpha));
    assert_eq!(steps_of(&loaded, &beta), visit_steps(1.0));
    assert!(loaded.epoch > before_epoch);
}

#[test]
fn maintain_favorites_and_session_bytes_survive_forget_clear_and_disable() {
    let dir = temp_dir();
    let favorites = dir.path().join("hotlist.toml");
    let session = dir.path().join("session.toml");
    let favorite_bytes = b"favorites-stay-put";
    let session_bytes = b"session-history-stays";
    std::fs::write(&favorites, favorite_bytes).expect("favorites");
    std::fs::write(&session, session_bytes).expect("session");
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut writer = open_at(dir.path(), flag(true), &clock);
    let gone = text_path(&["gone"]);
    let other = text_path(&["other"]);
    writer.record_visit(gone.clone()).expect("gone");
    writer.record_visit(other).expect("other");
    writer.flush().expect("seed");

    let untouched = |step: &str| {
        assert_eq!(
            std::fs::read(&favorites).expect(step),
            favorite_bytes,
            "{step}"
        );
        assert_eq!(
            std::fs::read(&session).expect(step),
            session_bytes,
            "{step}"
        );
    };
    writer.forget(&gone, false, &[]).expect("forget");
    untouched("forget");
    assert!(!holds(&ready(&dir.path().join(FILE_NAME)), &gone));
    writer.clear().expect("clear");
    untouched("clear");
    assert!(ready(&dir.path().join(FILE_NAME)).records.is_empty());
    writer
        .apply_settings_transition(true, false, &[], &[], |_| false)
        .expect("disable");
    untouched("disable");
    assert!(!dir.path().join(FILE_NAME).exists());
    assert!(favorites.is_file());
    assert!(session.is_file());
}

/// Writer B saw no file, then recorded a visit inside the debounce window.
/// A's epoch-0 file appears before B's re-check. The re-check must keep B's
/// visit and the next write must land both folders.
#[test]
fn fix_recheck_merges_epoch_zero_visit_inside_the_debounce() {
    let dir = temp_dir();
    let store = dir.path().join(FILE_NAME);
    let clock_a = Arc::new(TestClock::new(Duration::ZERO));
    let clock_b = Arc::new(TestClock::new(Duration::ZERO));
    let mut writer_b = open_at(dir.path(), flag(true), &clock_b);
    let mut writer_a = open_at(dir.path(), flag(true), &clock_a);
    let alpha = text_path(&["alpha"]);
    let beta = text_path(&["beta"]);
    writer_a.record_visit(alpha.clone()).expect("record alpha");
    writer_a.flush().expect("create epoch 0");
    let seeded = ready(&store);
    assert_eq!(seeded.epoch, 0);
    assert!(holds(&seeded, &alpha));
    assert!(!holds(&seeded, &beta));

    let before_recheck = RECHECK_INTERVAL - Duration::from_secs(4);
    clock_b.advance(before_recheck);
    writer_b.record_visit(beta.clone()).expect("record beta");
    let early = writer_b.poll();
    assert!(matches!(early.action, PollAction::Idle));
    assert!(writer_b.pending_contains(&beta));

    clock_b.advance(Duration::from_secs(4));
    let checked = writer_b.poll();
    assert!(
        matches!(checked.action, PollAction::Rechecked { dropped: false }),
        "an epoch-0 file is mergeable, so the re-check must not drop the visit"
    );
    assert!(writer_b.pending_contains(&beta));
    assert!(
        writer_b.records().iter().any(|record| record.path == alpha),
        "live suggestions include the folder already on disk"
    );
    assert!(
        writer_b.records().iter().any(|record| record.path == beta),
        "live suggestions keep the unwritten visit"
    );
    let during = ready(&store);
    assert!(holds(&during, &alpha));
    assert!(!holds(&during, &beta));
    assert_eq!(during.epoch, 0);

    writer_b.flush().expect("write the kept visit");
    let loaded = ready(&store);
    assert_eq!(loaded.epoch, 0);
    assert_eq!(loaded.records.len(), 2);
    assert_eq!(steps_of(&loaded, &alpha), visit_steps(1.0));
    assert_eq!(steps_of(&loaded, &beta), visit_steps(1.0));
    assert_eq!(loaded.instance, seeded.instance);
}

struct MovableDay(AtomicI64);

impl UtcDaySource for MovableDay {
    fn utc_day(&self) -> i64 {
        self.0.load(AtomicOrdering::SeqCst)
    }
}

/// Visits on day D and D+1 are still pending at flush. The stored value is the
/// decayed sum, not both visits replayed on the last day.
#[test]
fn fix_pending_partial_matches_the_decayed_sum_across_two_days() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let day = Arc::new(MovableDay(AtomicI64::new(TODAY)));
    let stepped = Arc::clone(&clock);
    let mut writer = SuggestionWriter::open(
        dir.path().join(FILE_NAME),
        flag(true),
        WriterParts {
            clock: Arc::clone(&clock) as Arc<dyn Clock>,
            day: Arc::clone(&day) as Arc<dyn UtcDaySource>,
            park: Arc::new(move |slice| stepped.advance(slice)),
        },
    )
    .expect("open");
    let folder = text_path(&["across-midnight"]);
    writer.record_visit(folder.clone()).expect("visit on day D");
    day.0.store(TODAY + 1, AtomicOrdering::SeqCst);
    writer
        .record_visit(folder.clone())
        .expect("visit on day D+1");

    let half_life = f64::from(HALF_LIFE_DAYS);
    let summed = 1.0 * (-1.0 / half_life).exp2() + 1.0;
    let capped = summed.min(f64::from(VISIT_SATURATION));
    let expected = round_visits(capped).expect("derived visit value");
    let live = writer
        .records()
        .iter()
        .find(|record| record.path == folder)
        .expect("live record");
    let live_steps = visit_steps(live.visits);
    assert_eq!(live.last_visit, TODAY + 1);
    assert_eq!(live_steps, visit_steps(expected));

    writer.flush().expect("flush both days");
    let loaded = ready(&dir.path().join(FILE_NAME));
    let stored = loaded
        .records
        .iter()
        .find(|record| record.path == folder)
        .expect("stored record");
    assert_eq!(stored.last_visit, TODAY + 1);
    assert_eq!(visit_steps(stored.visits), visit_steps(expected));
    assert_eq!(live_steps, visit_steps(stored.visits));
}

/// A folder already on disk with a high score must survive the pending cap
/// ahead of a brand-new one-off, even when its path would lose a tie at v = 1.
#[test]
fn fix_pending_cap_keeps_a_strong_folders_update() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let strong = text_path(&["zzzz-strong-folder"]);
    let store = dir.path().join(FILE_NAME);
    let mut snapshot = quickthorn_core::suggestions::StoreSnapshot {
        instance: "fs-seed".into(),
        epoch: 0,
        records: vec![VisitRecord {
            path: strong.clone(),
            visits: 8.0,
            last_visit: TODAY,
        }],
    };
    write_store(&store, &mut snapshot, TODAY).expect("seed");
    let mut writer = open_at(dir.path(), flag(true), &clock);
    writer.record_visit(strong.clone()).expect("update strong");

    let one_offs: Vec<SuggestionPath> = (0..RECORD_CAP)
        .map(|index| text_path(&[&format!("folder-{index:04}")]))
        .collect();
    let strong_as_one_off = VisitRecord {
        path: strong.clone(),
        visits: 1.0,
        last_visit: TODAY,
    };
    for path in &one_offs {
        let one_off = VisitRecord {
            path: path.clone(),
            visits: 1.0,
            last_visit: TODAY,
        };
        assert_eq!(
            cmp_rank(&strong_as_one_off, &one_off, TODAY),
            Ordering::Greater,
            "the fixture is useless unless the strong path loses a v = 1 tie"
        );
    }
    let dropped = lowest_ranked(&one_offs);
    for path in &one_offs {
        writer.record_visit(path.clone()).expect("one-off");
    }

    assert_eq!(writer.pending_count(), RECORD_CAP);
    assert!(
        writer.pending_contains(&strong),
        "the strong folder's pending update was dropped"
    );
    assert!(!writer.pending_contains(&one_offs[dropped]));

    writer.flush().expect("flush");
    let loaded = ready(&store);
    let expected = round_visits(8.0 + 1.0).expect("same-day update");
    assert_eq!(steps_of(&loaded, &strong), visit_steps(expected));
    assert!(!holds(&loaded, &one_offs[dropped]));
    assert_eq!(loaded.records.len(), RECORD_CAP);
}

fn version_two_bytes() -> Vec<u8> {
    b"version = 2\ninstance = \"future\"\nepoch = 9\nextra = true\n".to_vec()
}

/// A `version > 1` file stays byte-for-byte on open-while-off, on-to-off, and off-to-on.
#[test]
fn fix_newer_version_file_is_left_untouched() {
    let original = version_two_bytes();

    let opened_off = temp_dir();
    let store = opened_off.path().join(FILE_NAME);
    let temp = opened_off.path().join(format!("{FILE_NAME}.123-4.tmp"));
    let backup = opened_off.path().join(CORRUPT_FILE_NAME);
    std::fs::write(&store, &original).expect("newer store");
    std::fs::write(&temp, b"temp-sibling").expect("temp");
    std::fs::write(&backup, b"old-backup").expect("backup");
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let writer = open_at(opened_off.path(), flag(false), &clock);
    assert_eq!(std::fs::read(&store).expect("newer file remains"), original);
    assert!(!temp.exists(), "a real temp sibling is still deleted");
    assert!(!backup.exists(), "the backup is still deleted");
    let Some(SuggestionSettingsTransition::Remaining { paths }) = writer.cleanup() else {
        panic!("open while off must name the newer file");
    };
    assert_eq!(file_names(paths), vec![FILE_NAME.to_owned()]);
    assert_eq!(
        writer.wire_status(),
        FolderSuggestionsStatus::InactiveNewerVersion {}
    );
    assert!(writer.records().is_empty());
    assert!(!writer.is_recording());

    let turned_off = temp_dir();
    let store = turned_off.path().join(FILE_NAME);
    std::fs::write(&store, &original).expect("newer store");
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut writer = open_at(turned_off.path(), flag(true), &clock);
    let report = writer
        .apply_settings_transition(true, false, &[], &[], |_| false)
        .expect("disable");
    let Some(SuggestionSettingsTransition::Remaining { paths }) = report.disabled else {
        panic!("turning off must name the newer file");
    };
    assert_eq!(file_names(&paths), vec![FILE_NAME.to_owned()]);
    assert_eq!(std::fs::read(&store).expect("not deleted"), original);
    assert!(writer.records().is_empty());
    assert!(!writer.is_recording());
    assert_eq!(
        writer.wire_status(),
        FolderSuggestionsStatus::InactiveNewerVersion {}
    );
    let refused = writer
        .record_visit(text_path(&["later"]))
        .expect_err("nothing is recorded");
    assert_eq!(refused.api_kind(), ApiErrorKind::SuggestionsStoreInactive);
    assert_eq!(std::fs::read(&store).expect("still untouched"), original);

    let turned_on = temp_dir();
    let store = turned_on.path().join(FILE_NAME);
    std::fs::write(&store, &original).expect("newer store");
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut writer = open_at(turned_on.path(), flag(false), &clock);
    let report = writer
        .apply_settings_transition(false, true, &[], &[], |_| false)
        .expect("enable");
    assert!(
        !report.fresh,
        "a newer file is not replaced by an empty store"
    );
    assert_eq!(std::fs::read(&store).expect("not replaced"), original);
    assert_eq!(
        writer.wire_status(),
        FolderSuggestionsStatus::InactiveNewerVersion {}
    );
    assert!(!writer.is_recording());
    assert!(writer.records().is_empty());
}

/// Disable deletes the file. Clear and Forget must not publish it again.
#[test]
fn fix_clear_after_disable_does_not_recreate_the_file() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut writer = open_at(dir.path(), flag(true), &clock);
    let folder = text_path(&["learned"]);
    writer.record_visit(folder.clone()).expect("visit");
    writer.flush().expect("seed");
    let store = dir.path().join(FILE_NAME);
    assert!(store.is_file());

    writer
        .apply_settings_transition(true, false, &[], &[], |_| false)
        .expect("disable");
    assert!(!store.exists());

    let cleared = writer.clear().expect_err("clear while suggestions are off");
    assert_eq!(cleared.api_kind(), ApiErrorKind::SuggestionsStoreInactive);
    assert!(
        !store.exists(),
        "Clear must not publish a suggestions file after disable"
    );
    let forgotten = writer
        .forget(&folder, false, &[])
        .expect_err("forget while suggestions are off");
    assert_eq!(forgotten.api_kind(), ApiErrorKind::SuggestionsStoreInactive);
    assert!(!store.exists());
}

/// Disable deletes `{name}.{pid}-{seq}.tmp` only. An unrelated `*.tmp` stays.
#[test]
fn fix_disable_keeps_unrelated_tmp_and_deletes_atomic_sibling() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let mut writer = open_at(dir.path(), flag(true), &clock);
    let store = dir.path().join(FILE_NAME);
    let notes = dir.path().join(format!("{FILE_NAME}.notes.tmp"));
    let real = dir.path().join(format!("{FILE_NAME}.123-4.tmp"));
    std::fs::write(&store, b"store-body").expect("store");
    std::fs::write(&notes, b"keep-notes").expect("notes");
    std::fs::write(&real, b"atomic-temp").expect("temp");

    writer
        .apply_settings_transition(true, false, &[], &[], |_| false)
        .expect("disable");
    assert_eq!(
        std::fs::read(&notes).expect("unrelated tmp survives"),
        b"keep-notes"
    );
    assert!(!real.exists(), "an atomic temp sibling is deleted");
    assert!(!store.exists());
}

/// Seeds `alpha`, `beta` and `gamma`, then makes a purge of `alpha` go pending
/// behind a busy lock. Returns the writer, the seeded epoch and the paths.
fn pending_alpha_purge(
    dir: &Path,
    clock: &Arc<TestClock>,
) -> (
    SuggestionWriter<Flag>,
    u64,
    SuggestionPath,
    SuggestionPath,
    SuggestionPath,
) {
    let mut writer = open_at(dir, flag(true), clock);
    let alpha = text_path(&["alpha"]);
    let beta = text_path(&["beta"]);
    let gamma = text_path(&["gamma"]);
    for path in [&alpha, &beta, &gamma] {
        writer.record_visit(path.clone()).expect("seed visit");
    }
    writer.flush().expect("seed");
    let epoch = ready(&dir.join(FILE_NAME)).epoch;
    let held = hold_lock(dir);
    let match_alpha = alpha.clone();
    let report = writer
        .apply_settings_transition(true, true, &[], &["/alpha".to_owned()], move |path| {
            path == &match_alpha
        })
        .expect("purge");
    assert_eq!(report.purge, Some(ExclusionPurgeOutcome::Pending));
    drop(held);
    (writer, epoch, alpha, beta, gamma)
}

#[test]
fn fix_pending_purge_stays_hidden_through_poll_and_the_next_poll_write_removes_it() {
    // Group-3 review round 2: after a busy purge, poll ran only the re-check,
    // which re-adopted the file and showed the excluded folder again.
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let (mut writer, epoch, alpha, beta, _) = pending_alpha_purge(dir.path(), &clock);

    clock.advance(RECHECK_INTERVAL.max(WRITE_FORCE_AFTER));
    writer.poll();
    assert!(
        writer.records().iter().all(|record| record.path != alpha),
        "a pending purge stays out of live suggestions after poll"
    );
    clock.advance(RECHECK_INTERVAL.max(WRITE_FORCE_AFTER));
    writer.poll();
    let loaded = ready(&dir.path().join(FILE_NAME));
    assert!(!holds(&loaded, &alpha), "poll retries the pending purge");
    assert!(holds(&loaded, &beta));
    assert!(loaded.epoch > epoch);
    assert!(writer.records().iter().all(|record| record.path != alpha));
}

#[test]
fn fix_forget_applies_an_earlier_pending_purge() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let (mut writer, _, alpha, beta, gamma) = pending_alpha_purge(dir.path(), &clock);

    writer.forget(&gamma, false, &[]).expect("forget");
    let loaded = ready(&dir.path().join(FILE_NAME));
    assert!(!holds(&loaded, &gamma));
    assert!(
        !holds(&loaded, &alpha),
        "a write under the lock also applies the pending purge"
    );
    assert!(holds(&loaded, &beta));
    assert!(writer.records().iter().all(|record| record.path != alpha));
}

#[test]
fn fix_a_later_purge_applies_earlier_pending_purges() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let (mut writer, epoch, alpha, beta, _) = pending_alpha_purge(dir.path(), &clock);

    let nothing = text_path(&["nowhere"]);
    let report = writer
        .apply_settings_transition(
            true,
            true,
            &["/alpha".to_owned()],
            &["/alpha".to_owned(), "/nowhere".to_owned()],
            move |path| path == &nothing,
        )
        .expect("second purge");
    assert_eq!(report.purge, Some(ExclusionPurgeOutcome::Completed));
    let loaded = ready(&dir.path().join(FILE_NAME));
    assert!(
        !holds(&loaded, &alpha),
        "Completed means every pending purge reached the file"
    );
    assert!(holds(&loaded, &beta));
    assert!(loaded.epoch > epoch);
}

/// 12.2 scale finding (folder-suggestions spec, "every one of 500 records
/// scores above 1 and a new folder is visited once"): a newcomer rejected at
/// the cap must not reach the file. The write used to merge every pending
/// visit into the file's records, so a saturated store grew past the cap and
/// the next load treated it as corrupt (TooManyRecords) and backed it up.
#[test]
fn writes_saturated_file_does_not_persist_rejected_newcomers() {
    let dir = temp_dir();
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let store = dir.path().join(FILE_NAME);
    let seeded: Vec<VisitRecord> = (0..RECORD_CAP)
        .map(|index| VisitRecord {
            path: text_path(&[&format!("kept-{index:04}")]),
            visits: 2.0,
            last_visit: TODAY,
        })
        .collect();
    let mut snapshot = quickthorn_core::suggestions::StoreSnapshot {
        instance: "fs-saturated".into(),
        epoch: 0,
        records: seeded.clone(),
    };
    write_store(&store, &mut snapshot, TODAY).expect("seed");
    let mut writer = open_at(dir.path(), flag(true), &clock);
    let newcomers: Vec<SuggestionPath> = (0..3)
        .map(|index| text_path(&[&format!("one-off-{index}")]))
        .collect();
    for path in &newcomers {
        assert_eq!(
            writer.record_visit(path.clone()).expect("record"),
            AdmitOutcome::Rejected
        );
    }
    writer.flush().expect("flush");

    let loaded = ready(&store);
    assert_eq!(loaded.records.len(), RECORD_CAP, "the cap holds on disk");
    assert!(
        loaded
            .records
            .iter()
            .all(|record| !newcomers.contains(&record.path)),
        "a rejected newcomer was persisted"
    );
    let reopened = open_at(dir.path(), flag(true), &clock);
    assert_eq!(
        reopened.records().len(),
        RECORD_CAP,
        "the next load is not corrupt"
    );
}
