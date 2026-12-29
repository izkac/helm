//! Native clipboard IPC. Slow owner reads stay outside workspace/gateway locks.
use crate::{bridge, ShellState};
use quickthorn_api::{JobId, JobState, Query, QueryResult};
use quickthorn_platform::clipboard::{CutTracker, Files, ReadDecision, Result, Write};
use serde::Serialize;
use std::{
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};
use tauri::{AppHandle, State};

#[cfg(target_os = "linux")]
#[path = "clipboard/linux.rs"]
mod native;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use quickthorn_platform::clipboard::native;

#[derive(Default)]
pub struct ClipboardState {
    tracker: Mutex<CutTracker>,
    reconciling: AtomicBool,
}
struct ReconcilePermit<'a>(&'a AtomicBool);
impl Drop for ReconcilePermit<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
impl ClipboardState {
    async fn reconcile(&self, work: impl Future<Output = Result<bool>>) -> Result<bool> {
        if self
            .reconciling
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return Ok(false);
        }
        let _permit = ReconcilePermit(&self.reconciling);
        work.await
    }
    fn with<T>(&self, f: impl FnOnce(&mut CutTracker) -> Result<T>) -> Result<T> {
        f(&mut *self
            .tracker
            .lock()
            .map_err(|_| "Clipboard state is unavailable")?)
    }
}
#[derive(Serialize)]
pub enum ReadResult {
    Offer { lease: u64, files: Files },
    Consumed { job: JobId },
}

// GTK uses asynchronous main-loop callbacks. Win32 delayed rendering and
// AppKit's synchronous reads run on a worker, constructing native objects there.
fn schedule_native(app: &AppHandle, work: impl FnOnce() + Send + 'static) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        app.run_on_main_thread(work)
            .map_err(|error| error.to_string())
    }
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        let _ = app;
        tauri::async_runtime::spawn_blocking(move || native::run(work));
        Ok(())
    }
}

async fn on_native<T: Send + 'static>(
    app: &AppHandle,
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let (tx, mut rx) = tauri::async_runtime::channel(1);
    schedule_native(app, move || {
        let _ = tx.try_send(work());
    })?;
    rx.recv().await.ok_or("Clipboard request was interrupted")?
}

/// Tell core the Cut offer its pending-cut rows describe is not (or is no
/// longer) on the OS clipboard.
///
/// This shell is the only component that can know either fact: core never
/// touches a native clipboard, and `file-interchange` says outstanding
/// sources stay identifiable only "until the offer is replaced or cleared".
///
/// Best-effort by design — a workspace that has already shut down, or a
/// registry refusal, must not turn a clipboard failure into a second one for
/// the user. The pending state simply stays until the next staging replaces
/// it, which is the same fail-safe direction the rest of this change takes.
fn report_offer_lost(shell: &ShellState, offer: Option<u64>) -> bool {
    let Some(offer) = offer else {
        return false;
    };
    bridge::clipboard_offer_lost(shell, offer)
}

#[tauri::command]
pub async fn clipboard_write(
    app: AppHandle,
    state: State<'_, ClipboardState>,
    shell: State<'_, ShellState>,
    payload: Write,
    offer: Option<u64>,
) -> Result<()> {
    let lease = match state.with(CutTracker::begin) {
        Ok(lease) => lease,
        Err(error) => {
            report_offer_lost(&shell, offer);
            return Err(error);
        }
    };
    let cut = matches!(&payload, Write::Files(files) if files.cut);
    let result = on_native(&app, move || native::write(payload)).await;
    match result {
        Ok(publication) => state.with(|tracker| {
            tracker.observe(lease, publication.epoch, cut, Some(publication.token))?;
            tracker.finish(lease, None)?;
            tracker.bind_written_offer(offer);
            Ok(())
        }),
        Err(error) => {
            state.with(|s| s.finish(lease, None))?;
            report_offer_lost(&shell, offer);
            Err(error)
        }
    }
}
#[tauri::command]
pub async fn clipboard_read(
    app: AppHandle,
    state: State<'_, ClipboardState>,
    shell: State<'_, ShellState>,
) -> Result<ReadResult> {
    let (lease, scope) = state.with(|tracker| {
        let scope = tracker
            .reconciliation_snapshot()
            .and_then(|(_, scope)| scope);
        Ok((tracker.begin()?, scope))
    })?;
    let (tx, mut rx) = tauri::async_runtime::channel(1);
    if let Err(error) = schedule_native(&app, move || {
        native::read(Box::new(move |result| {
            let _ = tx.try_send(result);
        }))
    }) {
        state.with(|s| s.finish(lease, None))?;
        return Err(error.to_string());
    }
    let result = rx
        .recv()
        .await
        .ok_or_else(|| "Clipboard request was interrupted".to_string())
        .and_then(|r| r);
    match result {
        Err(error) => {
            state.with(|s| s.finish(lease, None))?;
            Err(error)
        }
        Ok(offer) => {
            if state.with(|tracker| Ok(tracker.offer_lost(offer.epoch, offer.owned.as_deref())))? {
                report_offer_lost(&shell, scope);
            }
            match state.with(|s| s.observe(lease, offer.epoch, offer.files.cut, offer.owned))? {
                ReadDecision::Available => Ok(ReadResult::Offer {
                    lease,
                    files: offer.files,
                }),
                ReadDecision::Consumed(job) => Ok(ReadResult::Consumed {
                    job: JobId::new(job),
                }),
            }
        }
    }
}
#[tauri::command]
pub async fn clipboard_finish(
    state: State<'_, ClipboardState>,
    lease: u64,
    job: Option<JobId>,
) -> Result<()> {
    state.with(|s| s.finish(lease, job.map(|id| id.get())))
}
fn clean_move(state: JobState, failures: u64, skipped: u64) -> bool {
    state == JobState::Completed && failures == 0 && skipped == 0
}
fn move_covers_clipboard_offer(transfer: Option<&quickthorn_api::TransferSummary>) -> bool {
    transfer.is_some_and(|transfer| {
        let filtered = transfer
            .filter
            .as_ref()
            .is_some_and(quickthorn_api::TransferFilter::is_active);
        transfer.progress.source_folders_kept == 0
            && transfer
                .progress
                .filter_counts
                .map_or(!filtered, |counts| !counts.has_omissions())
    })
}

#[tauri::command]
pub async fn clipboard_reconcile(
    app: AppHandle,
    state: State<'_, ClipboardState>,
    shell: State<'_, ShellState>,
) -> Result<bool> {
    state
        .reconcile(async {
            let Some((revision, scope)) =
                state.with(|tracker| Ok(tracker.reconciliation_snapshot()))?
            else {
                return Ok(false);
            };
            let (epoch, token) = on_native(&app, || Ok(native::identity())).await?;
            let lost = state.with(|tracker| {
                Ok(tracker.is_current(revision)
                    && tracker.offer_lost(epoch, token.as_deref())
                    && tracker.retire(revision))
            })?;
            if lost {
                return Ok(report_offer_lost(&shell, scope));
            }
            // Observing ownership is safe on every platform. Clearing still
            // requires an atomic native ownership check, unavailable on AppKit.
            if !native::CAN_CLEAR {
                return Ok(false);
            }
            let job = state.with(|tracker| {
                Ok(if tracker.is_current(revision) {
                    tracker.clear_candidate(epoch, token.as_deref())
                } else {
                    None
                })
            })?;
            if let Some(job) = job {
                let result = bridge::ask(
                    &shell,
                    Query::Job {
                        job: JobId::new(job),
                    },
                )
                .map_err(|error| error.reason)?;
                if let QueryResult::Job(Some(info)) = result {
                    if clean_move(info.state, info.failure_count, info.skipped)
                        && move_covers_clipboard_offer(info.transfer.as_ref())
                    {
                        if let Some(token) = token {
                            let cleared =
                                on_native(&app, move || native::clear(epoch, &token)).await?;
                            if cleared {
                                state.with(|tracker| Ok(tracker.retire(revision)))?;
                                return Ok(report_offer_lost(&shell, scope));
                            }
                        }
                    }
                }
            }
            Ok(false)
        })
        .await
}

#[cfg(test)]
mod tests {
    #[test]
    fn held_native_reconciliation_admits_only_one_worker() {
        tauri::async_runtime::block_on(async {
            let state = std::sync::Arc::new(super::ClipboardState::default());
            let work = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let (release, mut held) = tauri::async_runtime::channel(1);
            let (started, mut observed) = tauri::async_runtime::channel(1);
            let first_state = state.clone();
            let first_work = work.clone();
            let first = tauri::async_runtime::spawn(async move {
                first_state
                    .reconcile(async {
                        first_work.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        started.send(()).await.unwrap();
                        held.recv().await.unwrap();
                        Ok(false)
                    })
                    .await
            });
            observed.recv().await.unwrap();
            for _ in 0..20 {
                state
                    .reconcile(async {
                        work.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Ok(false)
                    })
                    .await
                    .unwrap();
            }
            assert_eq!(work.load(std::sync::atomic::Ordering::SeqCst), 1);
            release.send(()).await.unwrap();
            first.await.unwrap().unwrap();
            assert!(state
                .reconcile(async { Err("probe failed".into()) })
                .await
                .is_err());
            state
                .reconcile(async {
                    work.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(false)
                })
                .await
                .unwrap();
            assert_eq!(work.load(std::sync::atomic::Ordering::SeqCst), 2);
            state
                .reconcile(async {
                    work.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(false)
                })
                .await
                .unwrap();
            assert_eq!(
                work.load(std::sync::atomic::Ordering::SeqCst),
                3,
                "retention-only platforms still observe ownership"
            );
        });
    }
    #[test]
    fn skipped_move_does_not_consume_clipboard() {
        assert!(super::clean_move(quickthorn_api::JobState::Completed, 0, 0));
        assert!(!super::clean_move(
            quickthorn_api::JobState::CompletedWithErrors,
            0,
            1
        ));
        assert!(!super::clean_move(
            quickthorn_api::JobState::Cancelled,
            0,
            0
        ));
    }

    #[test]
    fn review5_missing_transfer_summary_keeps_clipboard_offer() {
        assert!(!super::move_covers_clipboard_offer(None));
    }

    #[test]
    fn review5_active_filter_without_counts_keeps_clipboard_offer() {
        let mut transfer = quickthorn_api::TransferSummary {
            filter: Some(quickthorn_api::TransferFilter::default()),
            ..Default::default()
        };
        assert!(super::move_covers_clipboard_offer(Some(&transfer)));
        transfer.filter.as_mut().unwrap().include = vec!["*.txt".into()];
        assert!(!super::move_covers_clipboard_offer(Some(&transfer)));
    }

    #[test]
    fn review4_filtered_move_keeps_clipboard_offer_if_any_source_was_left() {
        let excluded = ["skip.log"];
        let counts = quickthorn_api::FilterCounts {
            files_excluded: excluded.len() as u64,
            folders_pruned: 0,
            folders_not_created: 0,
        };
        let mut transfer = quickthorn_api::TransferSummary {
            filter: Some(quickthorn_api::TransferFilter {
                exclude_files: excluded.map(String::from).into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        transfer.progress.filter_counts = Some(counts);
        assert!(!super::move_covers_clipboard_offer(Some(&transfer)));

        transfer
            .progress
            .filter_counts
            .as_mut()
            .unwrap()
            .files_excluded = 0;
        assert!(super::move_covers_clipboard_offer(Some(&transfer)));
        transfer.progress.source_folders_kept = ["source-folder"].len() as u64;
        assert!(!super::move_covers_clipboard_offer(Some(&transfer)));
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "Explicit native GTK test: requires DISPLAY and runs alone"]
    fn native_clipboard_round_trip_preserves_paths_and_new_owner() {
        use quickthorn_platform::clipboard::Files;
        let _env = quickthorn_testkit::env::env_lock();
        let root = tempfile::tempdir().unwrap();
        let _stores = crate::test_support::pin_stores_in(root.path());
        let source = root.path().join("source");
        let destination = root.path().join("destination");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&destination).unwrap();
        let names = ["clipboard a&雪#%.txt", "new\nline"];
        let paths: Vec<String> = names
            .iter()
            .map(|name| {
                let path = source.join(name);
                std::fs::write(&path, name.as_bytes()).unwrap();
                path.to_str().unwrap().to_owned()
            })
            .collect();
        let shell = crate::ShellState::open(&destination).unwrap();
        gtk::init().expect("GTK display");
        let publication = super::native::write(super::Write::Files(
            Files::new(paths.clone(), true).unwrap(),
        ))
        .unwrap();
        let written_identity = (publication.epoch, Some(publication.token));
        assert_eq!(super::native::identity(), written_identity);
        let settle = std::time::Instant::now() + std::time::Duration::from_millis(100);
        while std::time::Instant::now() < settle {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        while glib::MainContext::default().pending() {
            glib::MainContext::default().iteration(false);
        }
        let (epoch, token) = super::native::identity();
        assert_eq!(
            (epoch, token.clone()),
            written_identity,
            "our deferred owner-change signal must not invalidate our successful write"
        );
        let result = std::rc::Rc::new(std::cell::RefCell::new(None));
        let observed = result.clone();
        super::native::read(Box::new(move |files| *observed.borrow_mut() = Some(files)));
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while result.borrow().is_none() {
            assert!(std::time::Instant::now() < until, "native callback");
            glib::MainContext::default().iteration(false);
        }
        let offer = result.borrow_mut().take().unwrap().unwrap();
        assert_eq!(offer.files.paths, paths);
        assert!(offer.files.cut);
        let quickthorn_api::QueryResult::Workspace(workspace) =
            crate::bridge::ask(&shell, quickthorn_api::Query::Workspace).unwrap()
        else {
            panic!("workspace")
        };
        let command = quickthorn_api::Command::ImportFiles {
            options: Default::default(),
            destination: quickthorn_api::FileDestination {
                pane: quickthorn_api::PaneSide::Left,
                tab: workspace.left.active_tab,
                path: quickthorn_vfs::VPath::from_os_path(&destination)
                    .unwrap()
                    .to_string()
                    .into(),
                source_id: None,
                row: None,
            },
            sources: offer.files.paths,
            intent: quickthorn_api::FileTransferIntent::Move,
            conflict: quickthorn_api::ConflictPolicy::Ask,
            error: quickthorn_api::ErrorPolicy::Continue,
        };
        let Some(quickthorn_api::QueryResult::JobQueued(job)) =
            crate::bridge::dispatch(&shell, command).unwrap()
        else {
            panic!("queued job")
        };
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let quickthorn_api::QueryResult::Job(Some(info)) =
                crate::bridge::ask(&shell, quickthorn_api::Query::Job { job }).unwrap()
            else {
                panic!("job")
            };
            if info.state.is_terminal() {
                assert!(super::clean_move(
                    info.state,
                    info.failure_count,
                    info.skipped
                ));
                break;
            }
            assert!(std::time::Instant::now() < until);
            std::thread::yield_now();
        }
        for name in names {
            assert_eq!(
                std::fs::read(destination.join(name)).unwrap(),
                name.as_bytes()
            );
            assert!(!source.join(name).exists());
        }
        super::native::write(super::Write::Text("replacement text".into())).unwrap();
        assert!(!super::native::clear(epoch, token.as_deref().unwrap()).unwrap());
        let before_foreign = super::native::identity();
        gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD).set_text("another writer");
        while glib::MainContext::default().pending() {
            glib::MainContext::default().iteration(false);
        }
        let foreign = super::native::identity();
        assert!(
            foreign.1.is_none(),
            "a writer outside our data closure retires the token"
        );
        assert_ne!(
            foreign.0, before_foreign.0,
            "foreign ownership still advances the epoch"
        );
    }
}
