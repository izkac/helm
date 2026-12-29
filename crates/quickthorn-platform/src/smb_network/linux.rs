use super::*;
use gio::prelude::*;
use std::sync::{mpsc, OnceLock};

#[cfg(test)]
pub(super) static TEST_GIO_LOCK: Mutex<()> = Mutex::new(());

/// GIO runs on its own serviced context headlessly, or the desktop GTK context.
/// The optional factory is called on that context, never on a command worker.
pub struct GioSmbNetwork {
    context: Option<glib::MainContext>,
    mount_operation: fn() -> gio::MountOperation,
    browse_supported: bool,
}
#[cfg(test)]
static NATIVE_CAPABILITY_READS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

impl Default for GioSmbNetwork {
    fn default() -> Self {
        // GVfs returns a borrowed schemes array whose lazy refresh is not
        // safe to race across concurrent Workspace constructors. Copy the
        // process capability once, before publishing it to other callers.
        static BROWSE_SUPPORTED: OnceLock<bool> = OnceLock::new();
        let browse_supported = *BROWSE_SUPPORTED.get_or_init(|| {
            #[cfg(test)]
            NATIVE_CAPABILITY_READS.fetch_add(1, Ordering::Relaxed);
            gio::Vfs::default()
                .supported_uri_schemes()
                .iter()
                .any(|s| s == "smb")
        });
        Self {
            context: None,
            mount_operation: gio::MountOperation::new,
            browse_supported,
        }
    }
}
impl GioSmbNetwork {
    pub fn with_context(
        context: glib::MainContext,
        mount_operation: fn() -> gio::MountOperation,
    ) -> Self {
        Self {
            context: Some(context),
            mount_operation,
            ..Self::default()
        }
    }
}
impl SmbNetwork for GioSmbNetwork {
    fn capabilities(&self) -> SmbCapabilities {
        SmbCapabilities {
            browse: self.browse_supported,
            disconnect: true,
            reason: (!self.browse_supported)
                .then(|| "Install GVfs SMB support and start a desktop session".into()),
        }
    }
    fn disconnect_capability(&self, target: &SmbMountTarget) -> SmbCapability {
        if crate::drives::SmbIdentity::from_gvfs_root(&target.root)
            .is_some_and(|id| id.matches_endpoint(&target.identity.host, &target.identity.share))
        {
            SmbCapability::supported()
        } else {
            SmbCapability::unsupported(
                "Unmount kernel or privileged mounts using the OS; Quickthorn can disconnect GVfs shares",
            )
        }
    }
    fn browse(&self, host: &str, request: &SmbRequest) -> Result<SmbBrowseResult, SmbNetworkError> {
        let plan = plan_smb_mount_for(SmbMountOs::Linux, host, "validation")
            .map_err(|_| SmbNetworkError::InvalidData)?;
        if !self.browse_supported {
            return Err(unsupported());
        }
        let uri = plan.url.trim_end_matches("validation").to_owned();
        let host = host.to_owned();
        let req = request.clone();
        let factory = self.mount_operation;
        run(self.context.as_ref(), request, move |cancel, tx| {
            enumerate(
                gio::File::for_uri(&uri),
                host,
                req,
                cancel,
                tx,
                factory,
                false,
            );
        })
    }
    fn disconnect(
        &self,
        target: &SmbMountTarget,
        request: &SmbRequest,
    ) -> Result<(), SmbNetworkError> {
        if !self.disconnect_capability(target).supported {
            return Err(unsupported());
        }
        let target = target.clone();
        let factory = self.mount_operation;
        run(self.context.as_ref(), request, move |cancel, tx| {
            let matching: Vec<_> = gio::VolumeMonitor::get()
                .mounts()
                .into_iter()
                .filter(|mount| {
                    mount.root().path().as_deref() == Some(target.root.as_path())
                        && identity_from_uri(&target.identity.host, mount.root().uri().as_str())
                            .is_ok_and(|id| {
                                id.matches_endpoint(&target.identity.host, &target.identity.share)
                            })
                })
                .collect();
            if matching.len() != 1 {
                let _ = tx.send(Err(SmbNetworkError::MountChanged));
                return;
            }
            let mount = &matching[0];
            if !mount.can_unmount() {
                let _ = tx.send(Err(unsupported()));
                return;
            }
            let operation = factory();
            let held = operation.clone();
            mount.unmount_with_operation(
                gio::MountUnmountFlags::NONE,
                Some(&operation),
                Some(&cancel),
                move |result| {
                    drop(held);
                    let _ = tx.send(result.map_err(map_error));
                },
            );
        })
    }
}

fn unsupported() -> SmbNetworkError {
    SmbNetworkError::Unsupported {
        reason: "GVfs SMB support is unavailable for this operation; use your OS file manager"
            .into(),
    }
}
pub(super) fn map_error(error: glib::Error) -> SmbNetworkError {
    match error.kind::<gio::IOErrorEnum>() {
        Some(gio::IOErrorEnum::Cancelled) => SmbNetworkError::Cancelled,
        Some(gio::IOErrorEnum::PermissionDenied) => SmbNetworkError::PermissionDenied,
        Some(gio::IOErrorEnum::Busy) | Some(gio::IOErrorEnum::Pending) => SmbNetworkError::Busy,
        Some(gio::IOErrorEnum::TimedOut) => SmbNetworkError::TimedOut,
        Some(gio::IOErrorEnum::NotSupported) => unsupported(),
        Some(gio::IOErrorEnum::NotMounted) => SmbNetworkError::AuthenticationRequired,
        _ => SmbNetworkError::Failed,
    }
}

/// GVfs SMB reports an aborted password dialog as FailedHandled. Interpret it
/// as cancellation only on the authentication path that actually asked.
pub(super) fn map_mount_error(error: glib::Error, asked_password: bool) -> SmbNetworkError {
    if asked_password {
        match error.kind::<gio::IOErrorEnum>() {
            Some(gio::IOErrorEnum::Cancelled | gio::IOErrorEnum::FailedHandled) => {
                SmbNetworkError::Cancelled
            }
            _ => SmbNetworkError::AuthenticationRequired,
        }
    } else {
        map_error(error)
    }
}

struct Permit(Arc<AtomicBool>);
impl Drop for Permit {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
pub(super) struct Reply<T> {
    tx: mpsc::Sender<Result<T, SmbNetworkError>>,
    _permit: Permit,
}
impl<T> Reply<T> {
    pub(super) fn send(
        self,
        result: Result<T, SmbNetworkError>,
    ) -> Result<(), mpsc::SendError<Result<T, SmbNetworkError>>> {
        self.tx.send(result)
    }
}

/// One long-lived headless context drains cancelled callbacks too. One permit
/// bounds in-flight GIO work across service instances, including after timeout.
fn private_context() -> Result<glib::MainContext, SmbNetworkError> {
    static CONTEXT: OnceLock<Result<glib::MainContext, SmbNetworkError>> = OnceLock::new();
    CONTEXT
        .get_or_init(|| {
            let context = glib::MainContext::new();
            let worker = context.clone();
            let (ready_tx, ready_rx) = mpsc::sync_channel(1);
            std::thread::Builder::new()
                .name("quickthorn-smb-gio".into())
                .spawn(move || {
                    let _ = worker.with_thread_default(|| {
                        let _ = ready_tx.send(());
                        glib::MainLoop::new(Some(&worker), false).run();
                    });
                })
                .map_err(|_| SmbNetworkError::Failed)?;
            ready_rx
                .recv_timeout(Duration::from_secs(1))
                .map_err(|_| SmbNetworkError::Failed)?;
            Ok(context)
        })
        .clone()
}

pub(super) fn run<T: Send + 'static>(
    context: Option<&glib::MainContext>,
    request: &SmbRequest,
    start_work: impl FnOnce(gio::Cancellable, Reply<T>) + Send + 'static,
) -> Result<T, SmbNetworkError> {
    static GATE: OnceLock<Arc<AtomicBool>> = OnceLock::new();
    let start = Instant::now();
    request.check(start)?;
    let gate = GATE
        .get_or_init(|| Arc::new(AtomicBool::new(false)))
        .clone();
    if gate
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(SmbNetworkError::Busy);
    }
    let permit = Permit(gate);
    let context = match context {
        Some(ctx) => ctx.clone(),
        None => private_context()?,
    };
    let (tx, rx) = mpsc::channel();
    let reply = Reply {
        tx,
        _permit: permit,
    };
    let cancellable = gio::Cancellable::new();
    let cancel = cancellable.clone();
    let req = request.clone();
    let ctx = context.clone();
    context.invoke(move || {
        if let Err(error) = req.check(start) {
            let _ = reply.send(Err(error));
            return;
        }
        let _ = ctx.with_thread_default(|| start_work(cancel, reply));
    });
    loop {
        if let Err(error) = request.check(start) {
            cancellable.cancel();
            return Err(error);
        }
        match rx.try_recv() {
            Ok(result) => {
                request.check(start)?;
                return result;
            }
            Err(mpsc::TryRecvError::Disconnected) => return Err(SmbNetworkError::Failed),
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if context.is_owner() {
            context.iteration(false);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn enumerate(
    file: gio::File,
    host: String,
    request: SmbRequest,
    cancel: gio::Cancellable,
    tx: Reply<SmbBrowseResult>,
    factory: fn() -> gio::MountOperation,
    retried: bool,
) {
    if cancel.is_cancelled() {
        let _ = tx.send(Err(SmbNetworkError::Cancelled));
        return;
    }
    let retry_file = file.clone();
    let cancel_cb = cancel.clone();
    file.enumerate_children_async(
        "standard::name,standard::type,standard::target-uri",
        gio::FileQueryInfoFlags::NONE,
        glib::Priority::DEFAULT,
        Some(&cancel),
        move |result| match result {
            Ok(enumerator) => next_batch(enumerator, host, request, cancel_cb, tx, Vec::new(), 0),
            Err(error)
                if !retried
                    && error.kind::<gio::IOErrorEnum>() == Some(gio::IOErrorEnum::NotMounted) =>
            {
                let operation = factory();
                let held = operation.clone();
                let ask = Arc::new(AtomicBool::new(false));
                let asked = ask.clone();
                operation.connect_ask_password(move |_, _, _, _, _| {
                    asked.store(true, Ordering::Release);
                });
                let cancel_mount = cancel_cb.clone();
                let mounted_file = retry_file.clone();
                retry_file.mount_enclosing_volume(
                    gio::MountMountFlags::NONE,
                    Some(&operation),
                    Some(&cancel_cb),
                    move |mounted| {
                        drop(held);
                        match mounted {
                            Ok(()) => enumerate(
                                mounted_file,
                                host,
                                request,
                                cancel_mount,
                                tx,
                                factory,
                                true,
                            ),
                            Err(error)
                                if error.kind::<gio::IOErrorEnum>()
                                    == Some(gio::IOErrorEnum::AlreadyMounted) =>
                            {
                                enumerate(
                                    mounted_file,
                                    host,
                                    request,
                                    cancel_mount,
                                    tx,
                                    factory,
                                    true,
                                )
                            }
                            Err(error) => {
                                let mapped = map_mount_error(error, ask.load(Ordering::Acquire));
                                let _ = tx.send(Err(mapped));
                            }
                        }
                    },
                );
            }
            Err(error) => {
                let _ = tx.send(Err(map_error(error)));
            }
        },
    );
}

fn next_batch(
    enumerator: gio::FileEnumerator,
    host: String,
    request: SmbRequest,
    cancel: gio::Cancellable,
    tx: Reply<SmbBrowseResult>,
    mut shares: Vec<SmbIdentity>,
    scanned: usize,
) {
    if cancel.is_cancelled() {
        finish_enumeration(enumerator, &cancel, tx, Err(SmbNetworkError::Cancelled));
        return;
    }
    let next = enumerator.clone();
    let cancel_cb = cancel.clone();
    enumerator.next_files_async(32, glib::Priority::DEFAULT, Some(&cancel), move |result| {
        let infos = match result {
            Ok(infos) => infos,
            Err(error) => {
                finish_enumeration(next, &cancel_cb, tx, Err(map_error(error)));
                return;
            }
        };
        let count = infos.len();
        for info in infos {
            let Some(uri) = info.attribute_string("standard::target-uri") else {
                finish_enumeration(next, &cancel_cb, tx, Err(SmbNetworkError::InvalidData));
                return;
            };
            match identity_from_uri(&host, uri.as_str()) {
                Ok(identity) => {
                    if !shares
                        .iter()
                        .any(|other| other.matches_endpoint(&identity.host, &identity.share))
                    {
                        shares.push(identity);
                    }
                }
                Err(error) => {
                    finish_enumeration(next, &cancel_cb, tx, Err(error));
                    return;
                }
            }
        }
        if count == 0 || shares.len() >= request.limit() || scanned + count >= MAX_BROWSE_ENTRIES {
            let truncated = count != 0;
            let result = validate_result(&host, &request, SmbBrowseResult { shares, truncated });
            finish_enumeration(next, &cancel_cb, tx, result);
        } else {
            next_batch(next, host, request, cancel_cb, tx, shares, scanned + count);
        }
    });
}

fn finish_enumeration(
    enumerator: gio::FileEnumerator,
    cancel: &gio::Cancellable,
    tx: Reply<SmbBrowseResult>,
    result: Result<SmbBrowseResult, SmbNetworkError>,
) {
    enumerator.close_async(glib::Priority::DEFAULT, Some(cancel), move |closed| {
        // Keep the permit until cleanup finishes, including after cancellation.
        let _ = tx.send(result.and_then(|rows| closed.map(|()| rows).map_err(map_error)));
    });
}

#[cfg(test)]
mod native_tests {
    use super::*;

    #[test]
    fn concurrent_workspace_services_read_native_schemes_only_once() {
        let barrier = Arc::new(std::sync::Barrier::new(8));
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let barrier = barrier.clone();
                scope.spawn(move || {
                    barrier.wait();
                    for _ in 0..16 {
                        let _ = GioSmbNetwork::default().capabilities();
                    }
                });
            }
        });
        assert_eq!(
            NATIVE_CAPABILITY_READS.load(Ordering::Relaxed),
            1,
            "GIO returns a borrowed mutable schemes array; constructors must copy it once"
        );
    }

    #[test]
    fn native_gio_enumerator_rejects_local_entries_as_smb_shares() {
        let _guard = TEST_GIO_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Public"), b"local marker").unwrap();
        let path = dir.path().to_path_buf();
        let result = run(None, &SmbRequest::default(), move |cancel, tx| {
            enumerate(
                gio::File::for_path(path),
                "nas.local".into(),
                SmbRequest::default(),
                cancel,
                tx,
                gio::MountOperation::new,
                false,
            );
        });
        assert_eq!(result, Err(SmbNetworkError::InvalidData));
    }
}
