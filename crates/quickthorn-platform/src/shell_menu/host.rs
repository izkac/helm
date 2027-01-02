//! Warm isolated worker host for native shell context menus.
//!
//! Spawns `quickthorn-desktop --quickthorn-shell-menu-worker` (or a custom test executable)
//! lazily on first use and reuses it across menus so DLL load cost (~500 ms) is
//! paid once instead of on every right-click.
//!
//! Safety guarantees:
//! - Construction timeout (`DEFAULT_BUILD_TIMEOUT`) and user cancellation apply
//!   **only** while the worker is building the menu (before `WorkerEvent::Ready`).
//! - Once `Ready` arrives, the user may browse the menu indefinitely without
//!   being killed.
//! - Once `WorkerEvent::Invoking` arrives, the worker is never killed by Quickthorn,
//!   and an unexpected worker exit returns `WorkerCrashed { after_invoke: true }`
//!   without ever retrying the command.
//! - If the warm worker is busy (e.g. an extension left a modal dialog open),
//!   a fresh worker is spawned so the next right-click stays responsive.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::{
    allow_worker_foreground, ShellMenuAnchor, ShellMenuError, ShellMenuItemInfo, ShellMenuOptions,
    ShellMenuOutcome, ShellMenuRequest, WorkerErrorKind, WorkerEvent, WorkerRequest, WORKER_ARG,
};

/// Maximum time allowed for `QueryContextMenu` to build the popup before the
/// worker is treated as hung (e.g. offline UNC share or broken shell extension).
pub const DEFAULT_BUILD_TIMEOUT: Duration = Duration::from_secs(10);

/// Cooperative cancellation token for an in-flight menu build.
#[derive(Debug, Default, Clone)]
pub struct ShellMenuCancel {
    flag: Arc<AtomicBool>,
}

impl ShellMenuCancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
}

struct WorkerProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    events: mpsc::Receiver<Option<Result<WorkerEvent, String>>>,
    reaped: bool,
}

impl WorkerProcess {
    fn spawn(exe: &PathBuf, args: &[OsString]) -> Result<Self, ShellMenuError> {
        let mut cmd = Command::new(exe);
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().map_err(|err| {
            ShellMenuError::Unavailable(format!("failed to start shell menu worker: {err}"))
        })?;
        let stdin = child.stdin.take().ok_or_else(|| {
            ShellMenuError::Unavailable("shell menu worker stdin unavailable".to_owned())
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            ShellMenuError::Unavailable("shell menu worker stdout unavailable".to_owned())
        })?;
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("quickthorn-shell-menu-rx".to_owned())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) => {
                            let _ = tx.send(None);
                            break;
                        }
                        Ok(_) => {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let parsed = serde_json::from_str::<WorkerEvent>(trimmed)
                                .map_err(|err| format!("malformed worker event: {err}"));
                            if tx.send(Some(parsed)).is_err() {
                                break;
                            }
                        }
                        Err(err) => {
                            let _ = tx.send(Some(Err(format!("worker pipe read failed: {err}"))));
                            break;
                        }
                    }
                }
            })
            .map_err(|err| {
                ShellMenuError::Unavailable(format!("failed to start worker reader thread: {err}"))
            })?;
        Ok(Self {
            child,
            stdin: Some(stdin),
            events: rx,
            reaped: false,
        })
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn is_alive(&mut self) -> bool {
        if self.reaped {
            return false;
        }
        matches!(self.child.try_wait(), Ok(None))
    }

    fn send(&mut self, request: &WorkerRequest) -> Result<(), ShellMenuError> {
        let mut line = serde_json::to_string(request).map_err(|err| {
            ShellMenuError::Unavailable(format!("failed to encode worker request: {err}"))
        })?;
        line.push('\n');
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| ShellMenuError::WorkerCrashed {
                after_invoke: false,
                detail: "shell menu worker stdin already closed".to_owned(),
            })?;
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|err| ShellMenuError::WorkerCrashed {
                after_invoke: false,
                detail: format!("shell menu worker closed before accepting request: {err}"),
            })
    }

    fn wait_reaped(&mut self) {
        if !self.reaped {
            self.stdin.take();
            let _ = self.child.wait();
            self.reaped = true;
        }
    }

    fn kill_and_reap(mut self) {
        if !self.reaped {
            self.stdin.take();
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.reaped = true;
        }
    }

    fn shutdown_quietly(mut self) {
        if !self.reaped {
            let _ = self.send(&WorkerRequest::Shutdown);
            self.stdin.take();
            let _ = self.child.try_wait();
            self.reaped = true;
        }
    }
}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        if !self.reaped {
            self.stdin.take();
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.reaped = true;
        }
    }
}

/// Supervises one warm isolated shell-menu worker process.
pub struct ShellMenuHost {
    exe: Option<PathBuf>,
    args: Vec<OsString>,
    build_timeout: Duration,
    warm: Mutex<Option<WorkerProcess>>,
    warming: AtomicBool,
}

impl Default for ShellMenuHost {
    fn default() -> Self {
        Self::new()
    }
}

impl ShellMenuHost {
    /// Create a host that spawns the current executable with [`WORKER_ARG`].
    pub fn new() -> Self {
        Self {
            exe: None,
            args: vec![OsString::from(WORKER_ARG)],
            build_timeout: DEFAULT_BUILD_TIMEOUT,
            warm: Mutex::new(None),
            warming: AtomicBool::new(false),
        }
    }

    /// Create a host with an explicit worker executable, arguments, and build
    /// timeout (used by failure-injection tests).
    pub fn with_command(exe: PathBuf, args: Vec<OsString>, build_timeout: Duration) -> Self {
        Self {
            exe: Some(exe),
            args,
            build_timeout,
            warm: Mutex::new(None),
            warming: AtomicBool::new(false),
        }
    }

    /// Best-effort background pre-warm for Explorer-default mode: spawns a
    /// worker if none is alive yet and asks it to initialize COM and warm
    /// shell extension DLLs so the first user right-click feels instant.
    pub fn prewarm(&self) {
        {
            let mut guard = self.warm.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(worker) = guard.as_mut() {
                if worker.is_alive() {
                    return;
                }
                if let Some(mut dead) = guard.take() {
                    dead.wait_reaped();
                }
            }
        }
        if self
            .warming
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        struct ResetGuard<'a>(&'a AtomicBool);
        impl Drop for ResetGuard<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _reset = ResetGuard(&self.warming);

        let Ok(mut worker) = self.spawn_worker() else {
            return;
        };
        if worker.send(&WorkerRequest::WarmUp).is_err() {
            worker.kill_and_reap();
            return;
        }
        let deadline = Instant::now() + self.build_timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                worker.kill_and_reap();
                return;
            }
            match worker.events.recv_timeout(deadline - now) {
                Ok(Some(Ok(WorkerEvent::Warmed))) => {
                    self.return_warm(worker);
                    return;
                }
                Ok(Some(Ok(_))) => continue,
                Ok(Some(Err(_))) | Ok(None) | Err(_) => {
                    worker.kill_and_reap();
                    return;
                }
            }
        }
    }

    fn spawn_worker(&self) -> Result<WorkerProcess, ShellMenuError> {
        let exe = match &self.exe {
            Some(path) => path.clone(),
            None => std::env::current_exe().map_err(|err| {
                ShellMenuError::Unavailable(format!("cannot locate current executable: {err}"))
            })?,
        };
        WorkerProcess::spawn(&exe, &self.args)
    }

    fn take_or_spawn(&self) -> Result<WorkerProcess, ShellMenuError> {
        let existing = {
            let mut guard = self.warm.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        if let Some(mut worker) = existing {
            if worker.is_alive() {
                return Ok(worker);
            }
            worker.wait_reaped();
        }
        self.spawn_worker()
    }

    fn return_warm(&self, mut worker: WorkerProcess) {
        if !worker.is_alive() {
            worker.wait_reaped();
            return;
        }
        {
            let mut guard = self.warm.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                *guard = Some(worker);
                return;
            }
        }
        worker.shutdown_quietly();
    }

    /// Show the native popup menu at `anchor` for `request`, supervising build
    /// timeout, cancellation, foreground handoff, and crash isolation.
    /// `on_shown` runs once the menu is built and about to appear; the call
    /// itself returns only after the menu closes.
    pub fn show_popup(
        &self,
        request: &ShellMenuRequest,
        anchor: ShellMenuAnchor,
        options: ShellMenuOptions,
        cancel: &ShellMenuCancel,
        on_shown: impl Fn(),
    ) -> Result<ShellMenuOutcome, ShellMenuError> {
        if cancel.is_cancelled() {
            return Err(ShellMenuError::Cancelled);
        }

        let mut worker = self.take_or_spawn()?;
        allow_worker_foreground(worker.pid());
        let wire = WorkerRequest::ShowPopup {
            target: request.target().clone(),
            anchor,
            options,
        };
        if let Err(err) = worker.send(&wire) {
            worker.kill_and_reap();
            // A stale warm worker might have exited on idle right before send;
            // retry spawning ONCE before anything was built or invoked.
            if matches!(
                err,
                ShellMenuError::WorkerCrashed {
                    after_invoke: false,
                    ..
                }
            ) {
                worker = self.spawn_worker()?;
                allow_worker_foreground(worker.pid());
                if let Err(err2) = worker.send(&wire) {
                    worker.kill_and_reap();
                    return Err(err2);
                }
            } else {
                return Err(err);
            }
        }

        let deadline = Instant::now() + self.build_timeout;
        let mut ready = false;
        let mut invoking = false;

        loop {
            let recv_result = if !ready {
                if cancel.is_cancelled() {
                    worker.kill_and_reap();
                    return Err(ShellMenuError::Cancelled);
                }
                let now = Instant::now();
                if now >= deadline {
                    worker.kill_and_reap();
                    return Err(ShellMenuError::TimedOut(
                        "Windows Explorer menu took too long to load and was cancelled".to_owned(),
                    ));
                }
                let step = (deadline - now).min(Duration::from_millis(40));
                match worker.events.recv_timeout(step) {
                    Ok(msg) => Some(msg),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => Some(None),
                }
            } else {
                match worker.events.recv() {
                    Ok(msg) => Some(msg),
                    Err(_) => Some(None),
                }
            };

            let Some(msg) = recv_result else {
                continue;
            };

            match msg {
                None => {
                    worker.wait_reaped();
                    return Err(crash_error(
                        invoking,
                        "the Windows Explorer menu helper stopped unexpectedly",
                    ));
                }
                Some(Err(detail)) => {
                    if !invoking {
                        worker.kill_and_reap();
                    } else {
                        // Do not kill a worker that may own an open shell dialog.
                        worker.reaped = true;
                    }
                    return Err(crash_error(invoking, detail));
                }
                Some(Ok(WorkerEvent::Ready)) => {
                    ready = true;
                    on_shown();
                }
                Some(Ok(WorkerEvent::Invoking)) => {
                    invoking = true;
                }
                Some(Ok(WorkerEvent::PopupDone { outcome })) => {
                    self.return_warm(worker);
                    return Ok(outcome);
                }
                Some(Ok(WorkerEvent::Error { kind, message })) => {
                    self.return_warm(worker);
                    if invoking {
                        return Err(crash_error(true, message));
                    }
                    return Err(match kind {
                        WorkerErrorKind::Refused => ShellMenuError::Refused(message),
                        WorkerErrorKind::Unavailable => ShellMenuError::Unavailable(message),
                    });
                }
                Some(Ok(WorkerEvent::Items { .. } | WorkerEvent::Warmed)) => {
                    worker.kill_and_reap();
                    return Err(crash_error(
                        invoking,
                        "unexpected reply to ShowPopup request",
                    ));
                }
            }
        }
    }

    /// Ask the isolated worker to list top-level menu items for `request`.
    pub fn list_items(
        &self,
        request: &ShellMenuRequest,
        extended_verbs: bool,
    ) -> Result<Vec<ShellMenuItemInfo>, ShellMenuError> {
        let mut worker = self.take_or_spawn()?;
        let wire = WorkerRequest::ListItems {
            target: request.target().clone(),
            extended_verbs,
        };
        if let Err(err) = worker.send(&wire) {
            worker.kill_and_reap();
            return Err(err);
        }
        let deadline = Instant::now() + self.build_timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                worker.kill_and_reap();
                return Err(ShellMenuError::TimedOut(
                    "Windows Explorer menu timed out while listing items".to_owned(),
                ));
            }
            match worker.events.recv_timeout(deadline - now) {
                Ok(Some(Ok(WorkerEvent::Items { items }))) => {
                    self.return_warm(worker);
                    return Ok(items);
                }
                Ok(Some(Ok(WorkerEvent::Error { kind, message }))) => {
                    self.return_warm(worker);
                    return Err(match kind {
                        WorkerErrorKind::Refused => ShellMenuError::Refused(message),
                        WorkerErrorKind::Unavailable => ShellMenuError::Unavailable(message),
                    });
                }
                Ok(Some(Ok(_))) => continue,
                Ok(Some(Err(detail))) => {
                    worker.kill_and_reap();
                    return Err(crash_error(false, detail));
                }
                Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    worker.wait_reaped();
                    return Err(crash_error(
                        false,
                        "shell menu worker exited while listing items",
                    ));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    worker.kill_and_reap();
                    return Err(ShellMenuError::TimedOut(
                        "Windows Explorer menu timed out while listing items".to_owned(),
                    ));
                }
            }
        }
    }

    /// Ask the isolated worker to invoke one canonical verb on `request`.
    pub fn invoke_verb(
        &self,
        request: &ShellMenuRequest,
        verb: &str,
        extended_verbs: bool,
    ) -> Result<ShellMenuOutcome, ShellMenuError> {
        if let Some(delegated) = super::QuickthornDelegatedVerb::from_canonical_verb(verb) {
            return Ok(ShellMenuOutcome::DelegateToQuickthorn { verb: delegated });
        }
        let mut worker = self.take_or_spawn()?;
        let wire = WorkerRequest::InvokeVerb {
            target: request.target().clone(),
            verb: verb.to_owned(),
            extended_verbs,
        };
        if let Err(err) = worker.send(&wire) {
            worker.kill_and_reap();
            return Err(err);
        }
        let deadline = Instant::now() + self.build_timeout;
        let mut invoking = false;
        loop {
            let msg = if !invoking {
                let now = Instant::now();
                if now >= deadline {
                    worker.kill_and_reap();
                    return Err(ShellMenuError::TimedOut(
                        "Windows Explorer menu timed out before invoking verb".to_owned(),
                    ));
                }
                match worker.events.recv_timeout(deadline - now) {
                    Ok(m) => m,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        worker.kill_and_reap();
                        return Err(ShellMenuError::TimedOut(
                            "Windows Explorer menu timed out before invoking verb".to_owned(),
                        ));
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => None,
                }
            } else {
                worker.events.recv().ok().flatten()
            };
            match msg {
                None => {
                    worker.wait_reaped();
                    return Err(crash_error(
                        invoking,
                        "shell menu worker exited during verb invocation",
                    ));
                }
                Some(Err(detail)) => {
                    if !invoking {
                        worker.kill_and_reap();
                    } else {
                        worker.reaped = true;
                    }
                    return Err(crash_error(invoking, detail));
                }
                Some(Ok(WorkerEvent::Invoking)) => invoking = true,
                Some(Ok(WorkerEvent::PopupDone { outcome })) => {
                    self.return_warm(worker);
                    return Ok(outcome);
                }
                Some(Ok(WorkerEvent::Error { kind, message })) => {
                    self.return_warm(worker);
                    if invoking {
                        return Err(crash_error(true, message));
                    }
                    return Err(match kind {
                        WorkerErrorKind::Refused => ShellMenuError::Refused(message),
                        WorkerErrorKind::Unavailable => ShellMenuError::Unavailable(message),
                    });
                }
                Some(Ok(_)) => continue,
            }
        }
    }
}

impl Drop for ShellMenuHost {
    fn drop(&mut self) {
        let existing = {
            let mut guard = self.warm.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        if let Some(worker) = existing {
            worker.shutdown_quietly();
        }
    }
}

fn crash_error(after_invoke: bool, detail: impl Into<String>) -> ShellMenuError {
    let base = detail.into();
    let msg = if after_invoke {
        format!(
            "The Windows Explorer menu helper stopped after starting the command ({base}). \
             Its outcome is unknown; Quickthorn did not retry it."
        )
    } else {
        format!("The Windows Explorer menu helper stopped before opening ({base}).")
    };
    ShellMenuError::WorkerCrashed {
        after_invoke,
        detail: msg,
    }
}

#[cfg(test)]
#[cfg(windows)]
mod tests {
    use super::*;

    fn test_request() -> ShellMenuRequest {
        let path = if cfg!(windows) {
            PathBuf::from(r"C:\test\sample.txt")
        } else {
            PathBuf::from("/tmp/sample.txt")
        };
        ShellMenuRequest::items(vec![path]).expect("valid request")
    }

    fn anchor() -> ShellMenuAnchor {
        ShellMenuAnchor {
            x: 100,
            y: 100,
            exclude_rect: None,
        }
    }

    #[cfg(windows)]
    fn ps_host(script: &str, timeout: Duration) -> ShellMenuHost {
        ShellMenuHost::with_command(
            PathBuf::from("powershell.exe"),
            vec![
                OsString::from("-NoProfile"),
                OsString::from("-NonInteractive"),
                OsString::from("-Command"),
                OsString::from(script),
            ],
            timeout,
        )
    }

    #[cfg(windows)]
    #[test]
    fn host_survives_worker_crash_before_ready() {
        let host = ps_host(
            "$null = [Console]::In.ReadLine(); exit 139",
            Duration::from_secs(5),
        );
        let err = host
            .show_popup(
                &test_request(),
                anchor(),
                ShellMenuOptions::default(),
                &ShellMenuCancel::new(),
                || {},
            )
            .expect_err("crash must surface as WorkerCrashed");
        assert!(
            matches!(
                err,
                ShellMenuError::WorkerCrashed {
                    after_invoke: false,
                    ..
                }
            ),
            "expected after_invoke=false, got {err:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn host_marks_crash_after_invoke_as_unknown_outcome_without_retry() {
        let host = ps_host(
            r#"$null = [Console]::In.ReadLine(); [Console]::Out.WriteLine('{"event":"ready"}'); [Console]::Out.WriteLine('{"event":"invoking"}'); [Console]::Out.Flush(); exit 139"#,
            Duration::from_secs(5),
        );
        let shown = std::cell::Cell::new(0);
        let err = host
            .show_popup(
                &test_request(),
                anchor(),
                ShellMenuOptions::default(),
                &ShellMenuCancel::new(),
                || shown.set(shown.get() + 1),
            )
            .expect_err("crash after invoke must surface");
        assert_eq!(shown.get(), 1, "a built menu must be announced once");
        assert!(
            matches!(
                err,
                ShellMenuError::WorkerCrashed {
                    after_invoke: true,
                    ..
                }
            ),
            "expected after_invoke=true, got {err:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn host_cancels_and_kills_a_hung_worker_during_build() {
        let host = ps_host(
            "$null = [Console]::In.ReadLine(); Start-Sleep -Seconds 30",
            Duration::from_secs(10),
        );
        let cancel = ShellMenuCancel::new();
        let trigger = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(120));
            trigger.cancel();
        });
        let err = host
            .show_popup(
                &test_request(),
                anchor(),
                ShellMenuOptions::default(),
                &cancel,
                || {},
            )
            .expect_err("cancel must abort build");
        assert_eq!(err, ShellMenuError::Cancelled);
    }

    #[cfg(windows)]
    #[test]
    fn host_times_out_a_hung_worker_during_build() {
        let host = ps_host(
            "$null = [Console]::In.ReadLine(); Start-Sleep -Seconds 30",
            Duration::from_millis(250),
        );
        let err = host
            .show_popup(
                &test_request(),
                anchor(),
                ShellMenuOptions::default(),
                &ShellMenuCancel::new(),
                || panic!("a menu that never appeared must not be announced"),
            )
            .expect_err("build timeout must kill hung worker");
        assert!(matches!(err, ShellMenuError::TimedOut(_)), "{err:?}");
    }

    #[cfg(windows)]
    #[test]
    fn host_reuses_warm_worker_across_multiple_menus() {
        let script = r#"
while ($null -ne ($line = [Console]::In.ReadLine())) {
    if ($line -match '"shutdown"') { break }
    [Console]::Out.WriteLine('{"event":"ready"}')
    [Console]::Out.WriteLine(('{"event":"popup_done","outcome":{"kind":"invoked","verb":"pid-' + $PID + '"}}'))
    [Console]::Out.Flush()
}
"#;
        let host = ps_host(script, Duration::from_secs(5));
        let first = host
            .show_popup(
                &test_request(),
                anchor(),
                ShellMenuOptions::default(),
                &ShellMenuCancel::new(),
                || {},
            )
            .expect("first popup");
        let second = host
            .show_popup(
                &test_request(),
                anchor(),
                ShellMenuOptions::default(),
                &ShellMenuCancel::new(),
                || {},
            )
            .expect("second popup");
        assert_eq!(
            first, second,
            "second popup must reuse the same warm worker PID"
        );
    }

    #[cfg(windows)]
    #[test]
    fn host_prewarm_populates_and_reuses_warm_worker() {
        let script = r#"
$warmed = $false
while ($null -ne ($line = [Console]::In.ReadLine())) {
    if ($line -match '"shutdown"') { break }
    if ($line -match '"warm_up"') {
        $warmed = $true
        [Console]::Out.WriteLine('{"event":"warmed"}')
        [Console]::Out.Flush()
        continue
    }
    [Console]::Out.WriteLine('{"event":"ready"}')
    [Console]::Out.WriteLine(('{"event":"popup_done","outcome":{"kind":"invoked","verb":"warmed-' + $warmed + '"}}'))
    [Console]::Out.Flush()
}
"#;
        let host = ps_host(script, Duration::from_secs(5));
        host.prewarm();
        let outcome = host
            .show_popup(
                &test_request(),
                anchor(),
                ShellMenuOptions::default(),
                &ShellMenuCancel::new(),
                || {},
            )
            .expect("popup after prewarm");
        assert_eq!(
            outcome,
            ShellMenuOutcome::Invoked {
                verb: Some("warmed-True".to_owned()),
            }
        );
    }
}
