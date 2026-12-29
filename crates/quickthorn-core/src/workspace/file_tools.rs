//! Immutable file-tool sessions. Native work never borrows a workspace or listing.
use super::Workspace;
use crate::{CoreError, Result};
use quickthorn_api::{
    ApplicationChoice, ApplicationInfo, FileExport, FileInformation, FileInformationKind,
    FileMetadata, FileSource, FileToolPurpose, FileToolState, FileToolWindow, FolderTarget,
    QueryResult, MAX_FILE_HANDOFF_BYTES, MAX_FILE_TOOL_ROWS,
};
use quickthorn_platform::file_tools::{
    Application, Applications, FileMetadataProbe, NativeMetadata, NodeKind, OsApplications,
    OsFileMetadataProbe, MAX_APPLICATIONS, MAX_APPLICATION_BYTES, MAX_TEXT_BYTES,
};
use quickthorn_vfs::{VPath, VfsProvider};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError},
        Arc,
    },
};

fn refused(message: impl Into<String>) -> CoreError {
    CoreError::InvalidArguments {
        id: "file.tools".into(),
        message: message.into(),
    }
}

/// A cancelled native syscall keeps its admission permit until it really returns.
struct Permit(Arc<AtomicBool>);
impl Drop for Permit {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

enum Message {
    Row(FileInformation),
    Applications(Vec<ApplicationInfo>, Option<String>),
    Finished(std::result::Result<(), String>),
}

struct Session {
    id: u64,
    purpose: FileToolPurpose,
    capture: Arc<FileExport>,
    provider: Arc<dyn VfsProvider + Send + Sync>,
    cancel: Arc<AtomicBool>,
    receiver: Option<Receiver<Message>>,
    state: FileToolState,
    rows: Vec<FileInformation>,
    applications: Vec<ApplicationInfo>,
    applications_unavailable: Option<String>,
    error: Option<String>,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

pub(super) struct FileTools {
    next_id: u64,
    gate: Arc<AtomicBool>,
    session: Option<Session>,
    metadata: Arc<dyn FileMetadataProbe>,
    applications: Arc<dyn Applications>,
}
impl Default for FileTools {
    fn default() -> Self {
        Self {
            next_id: 1,
            gate: Arc::new(AtomicBool::new(false)),
            session: None,
            metadata: Arc::new(OsFileMetadataProbe),
            applications: Arc::new(OsApplications),
        }
    }
}
impl FileTools {
    fn permit(&self) -> Result<Permit> {
        self.gate.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| refused("File information or application work is still running; try again when it finishes"))?;
        Ok(Permit(self.gate.clone()))
    }
    fn session(&mut self, id: u64) -> Result<&mut Session> {
        self.session.as_mut().filter(|s| s.id == id).ok_or_else(|| {
            refused("This file-tool request is closed or superseded; open the dialog again")
        })
    }
}

impl Workspace {
    /// Injectable native services; production defaults allocate no worker threads.
    pub fn set_file_tool_services(
        &mut self,
        metadata: Arc<dyn FileMetadataProbe>,
        applications: Arc<dyn Applications>,
    ) {
        self.file_tools.metadata = metadata;
        self.file_tools.applications = applications;
    }

    pub(crate) fn prepare_file_tool(
        &mut self,
        source: FileSource,
        purpose: FileToolPurpose,
    ) -> Result<QueryResult> {
        let permit = self.file_tools.permit()?;
        let capture = self.export_files(
            source.source_id,
            source.pane,
            source.tab,
            source.generation,
            source.fallback_index,
            false,
        )?;
        self.start_file_tool(permit, capture, purpose)
    }

    /// `Command::PrepareFolderProperties`: Quickthorn's Properties dialog for a
    /// background menu's captured folder itself, never its marked files. A
    /// folder the pane no longer shows refuses before any work starts.
    pub(crate) fn prepare_folder_properties(
        &mut self,
        folder: &FolderTarget,
    ) -> Result<QueryResult> {
        let permit = self.file_tools.permit()?;
        let capture = self.export_folder(folder)?;
        self.start_file_tool(permit, capture, FileToolPurpose::Properties)
    }

    fn start_file_tool(
        &mut self,
        permit: Permit,
        capture: FileExport,
        purpose: FileToolPurpose,
    ) -> Result<QueryResult> {
        let capture = Arc::new(capture);
        if purpose == FileToolPurpose::OpenWith {
            if let Some(file) = capture.entries.iter().find(|file| file.os_path.is_none()) {
                return Err(CoreError::SystemOpenPathUnsupported {
                    path: file.path.as_str().to_owned(),
                });
            }
        }
        let provider = self.vfs_provider();
        let id = self.file_tools.next_id;
        self.file_tools.next_id = id
            .checked_add(1)
            .ok_or_else(|| refused("File-tool request limit reached; reopen the workspace"))?;
        let cancel = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = mpsc::sync_channel(MAX_FILE_TOOL_ROWS as usize);
        let work = Work {
            capture: capture.clone(),
            provider: provider.clone(),
            metadata: self.file_tools.metadata.clone(),
            applications: self.file_tools.applications.clone(),
            cancel: cancel.clone(),
        };
        spawn(permit, sender, move |sender| work.prepare(purpose, sender))?;
        let total = capture.entries.len() as u64;
        self.file_tools.session = Some(Session {
            id,
            purpose,
            capture,
            provider,
            cancel,
            receiver: Some(receiver),
            state: FileToolState::Pending,
            rows: vec![],
            applications: vec![],
            applications_unavailable: None,
            error: None,
        });
        Ok(QueryResult::FileToolStarted {
            request_id: id,
            total,
        })
    }

    pub(crate) fn close_file_tool(&mut self, request_id: u64) -> Result<()> {
        self.file_tools.session(request_id)?;
        // Drop also closes the receiver: a worker sending to a full bounded
        // channel wakes and exits, without joining on a native syscall.
        self.file_tools.session = None;
        Ok(())
    }

    pub(crate) fn file_tool_window(
        &mut self,
        request_id: u64,
        offset: u64,
        len: u32,
    ) -> Result<FileToolWindow> {
        let session = self.file_tools.session(request_id)?;
        session.drain();
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(session.rows.len());
        let end = start
            .saturating_add(len.min(MAX_FILE_TOOL_ROWS) as usize)
            .min(session.rows.len());
        Ok(FileToolWindow {
            request_id,
            purpose: session.purpose,
            state: session.state,
            total: session.capture.entries.len() as u64,
            processed: session.rows.len() as u64,
            offset,
            rows: session.rows[start..end].to_vec(),
            applications: session.applications.clone(),
            applications_unavailable: session.applications_unavailable.clone(),
            error: session.error.clone(),
        })
    }

    pub(crate) fn launch_file_application(
        &mut self,
        request_id: u64,
        application: ApplicationChoice,
    ) -> Result<()> {
        let permit = self.file_tools.permit()?;
        let applications = self.file_tools.applications.clone();
        let session = self.file_tools.session(request_id)?;
        session.drain();
        if session.purpose != FileToolPurpose::OpenWith || session.state != FileToolState::Ready {
            return Err(refused(
                "Open With must be ready and must not already have launched",
            ));
        }
        let application = match application {
            ApplicationChoice::Executable { path } => {
                if path.is_empty() || path.len() > MAX_TEXT_BYTES || path.contains('\0') {
                    return Err(refused(
                        "Choose an executable path within the text limit, without NUL",
                    ));
                }
                Application::Executable(path.into())
            }
            ApplicationChoice::Installed { id } => {
                if !session.applications.iter().any(|a| a.id == id) {
                    return Err(refused(
                        "Choose an application from this request's installed choices",
                    ));
                }
                Application::Installed(id)
            }
        };
        let capture = session.capture.clone();
        let provider = session.provider.clone();
        let cancel = session.cancel.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        spawn(permit, sender, move |_| {
            // Validate every mapping before the first launch. Captured native
            // paths are never replaced by a later selection or mount mapping.
            let mut paths = Vec::with_capacity(capture.entries.len());
            for file in &capture.entries {
                check_cancel(&cancel)?;
                paths.push(native_path(provider.as_ref(), file)?);
            }
            check_cancel(&cancel)?;
            applications
                .launch(&application, &paths)
                .map_err(|e| bounded_text(&e.to_string()))
        })?;
        session.receiver = Some(receiver);
        session.state = FileToolState::Launching;
        Ok(())
    }
}

impl Session {
    fn drain(&mut self) {
        // Fixed work per poll, independent of the selected-set size.
        for _ in 0..MAX_FILE_TOOL_ROWS {
            let Some(receiver) = &self.receiver else {
                break;
            };
            match receiver.try_recv() {
                Ok(Message::Row(row)) => self.rows.push(row),
                Ok(Message::Applications(apps, unavailable)) => {
                    self.applications = apps;
                    self.applications_unavailable = unavailable;
                }
                Ok(Message::Finished(result)) => {
                    self.state = match result {
                        Ok(()) if self.state == FileToolState::Launching => FileToolState::Launched,
                        Ok(()) => FileToolState::Ready,
                        Err(error) => {
                            self.error = Some(error);
                            FileToolState::Failed
                        }
                    };
                    self.receiver = None;
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.state = FileToolState::Failed;
                    self.error = Some("File-tool worker stopped; open the dialog again".into());
                    self.receiver = None;
                    break;
                }
            }
        }
    }
}

fn spawn(
    permit: Permit,
    sender: SyncSender<Message>,
    work: impl FnOnce(&SyncSender<Message>) -> std::result::Result<(), String> + Send + 'static,
) -> Result<()> {
    std::thread::Builder::new()
        .name("quickthorn-file-tools".into())
        .spawn(move || {
            let result = work(&sender);
            // Ready is observable only after actual work has relinquished admission.
            drop(permit);
            let _ = sender.send(Message::Finished(result));
        })
        .map(|_| ())
        .map_err(|e| refused(format!("Cannot start file-tool worker: {e}")))
}

fn check_cancel(cancel: &AtomicBool) -> std::result::Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("File-tool request cancelled".into())
    } else {
        Ok(())
    }
}
fn send(sender: &SyncSender<Message>, message: Message) -> std::result::Result<(), String> {
    sender
        .send(message)
        .map_err(|_| "File-tool request closed".into())
}
fn bounded_text(text: &str) -> String {
    if text.len() <= MAX_TEXT_BYTES {
        return text.into();
    }
    let mut end = MAX_TEXT_BYTES - 32;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{} [text truncated]", &text[..end])
}

fn native_path(
    provider: &(dyn VfsProvider + Send + Sync),
    file: &quickthorn_api::FileExportEntry,
) -> std::result::Result<PathBuf, String> {
    let path = VPath::parse(file.path.as_str()).map_err(|e| bounded_text(&e.to_string()))?;
    let projected = file
        .os_path
        .as_ref()
        .ok_or_else(|| "Copy these files to a local directory first".to_owned())?;
    let mapped = provider
        .to_os_path(&path)
        .map_err(|e| bounded_text(&e.to_string()))?;
    // Exports simplify `\\?\` paths the same way (interchange.rs).
    #[cfg(windows)]
    let mapped = dunce::simplified(&mapped).to_path_buf();
    if !mapped.is_absolute() || mapped != std::path::Path::new(projected) {
        return Err("Native file mapping changed; choose the files again".into());
    }
    Ok(mapped)
}

struct Work {
    capture: Arc<FileExport>,
    provider: Arc<dyn VfsProvider + Send + Sync>,
    metadata: Arc<dyn FileMetadataProbe>,
    applications: Arc<dyn Applications>,
    cancel: Arc<AtomicBool>,
}
impl Work {
    fn prepare(
        self,
        purpose: FileToolPurpose,
        sender: &SyncSender<Message>,
    ) -> std::result::Result<(), String> {
        // A terminal error may be produced later, including after launch.
        // Every control byte can JSON-escape into six bytes; reserve it plus
        // fixed envelope/scalar space independently of suggestion failures.
        let mut bytes = MAX_TEXT_BYTES * 6 + 1024;
        if purpose == FileToolPurpose::OpenWith {
            check_cancel(&self.cancel)?;
            let names: Vec<_> = self
                .capture
                .entries
                .iter()
                .map(|f| f.name.clone().into())
                .collect();
            let (apps, unavailable) = match self.applications.choices(&names) {
                Ok(apps) => {
                    if apps.len() > MAX_APPLICATIONS
                        || apps.iter().any(|a| {
                            a.id.is_empty()
                                || a.id.contains('\0')
                                || a.name.contains('\0')
                                || a.id.len() > MAX_TEXT_BYTES
                                || a.name.len() > MAX_TEXT_BYTES
                        })
                    {
                        return Err(
                            "Application choices exceed the result limit; choose a smaller batch"
                                .into(),
                        );
                    }
                    (
                        apps.into_iter()
                            .map(|a| ApplicationInfo {
                                id: a.id,
                                name: a.name,
                            })
                            .collect::<Vec<_>>(),
                        None,
                    )
                }
                Err(e) => (vec![], Some(bounded_text(&e.to_string()))),
            };
            let app_bytes = serde_json::to_vec(&apps).map_err(|e| e.to_string())?.len();
            if app_bytes > MAX_APPLICATION_BYTES {
                return Err("Application choices exceed the byte limit".into());
            }
            bytes += app_bytes
                + serde_json::to_vec(&unavailable)
                    .map_err(|e| e.to_string())?
                    .len();
            check_cancel(&self.cancel)?;
            send(sender, Message::Applications(apps, unavailable))?;
        }
        for file in &self.capture.entries {
            check_cancel(&self.cancel)?;
            let mut row = FileInformation {
                file: file.clone(),
                metadata: None,
                errors: vec![],
            };
            if purpose == FileToolPurpose::Properties {
                let result = if file.os_path.is_some() {
                    native_path(self.provider.as_ref(), file).and_then(|path| {
                        self.metadata
                            .inspect(&path)
                            .map(map_native)
                            .map_err(|e| bounded_text(&e.to_string()))
                    })
                } else {
                    VPath::parse(file.path.as_str())
                        .map_err(|e| bounded_text(&e.to_string()))
                        .and_then(|path| {
                            self.provider
                                .metadata(&path)
                                .map(map_vfs)
                                .map_err(|e| bounded_text(&e.to_string()))
                        })
                };
                match result {
                    Ok((metadata, errors)) => {
                        row.metadata = Some(metadata);
                        row.errors = errors;
                    }
                    Err(error) => row.errors.push(error),
                }
            }
            let row_bytes = serde_json::to_vec(&row).map_err(|e| e.to_string())?.len();
            bytes = bytes.saturating_add(row_bytes + 1);
            if bytes > MAX_FILE_HANDOFF_BYTES {
                return Err(
                    "File information exceeds the byte limit; choose a smaller batch".into(),
                );
            }
            check_cancel(&self.cancel)?;
            send(sender, Message::Row(row))?;
        }
        Ok(())
    }
}

fn map_native(info: NativeMetadata) -> (FileMetadata, Vec<String>) {
    let mut errors: Vec<_> = info
        .errors
        .iter()
        .take(8)
        .map(|e| bounded_text(e))
        .collect();
    let link_target = info.link_target.filter(|s| {
        if s.len() <= MAX_TEXT_BYTES {
            true
        } else {
            errors.push("Link target exceeds the text limit".into());
            false
        }
    });
    (
        FileMetadata {
            kind: match info.kind {
                NodeKind::File => FileInformationKind::File,
                NodeKind::Directory => FileInformationKind::Directory,
                NodeKind::Symlink => FileInformationKind::Symlink,
                NodeKind::Other => FileInformationKind::Other,
            },
            size: if info.kind == NodeKind::File {
                info.size
            } else {
                None
            },
            modified: info.modified,
            accessed: info.accessed,
            created: info.created,
            read_only: info.read_only,
            unix_mode: info.unix_mode,
            link_target,
        },
        errors,
    )
}
fn map_vfs(info: quickthorn_vfs::Metadata) -> (FileMetadata, Vec<String>) {
    let kind = match info.file_type {
        quickthorn_vfs::FileType::File => FileInformationKind::File,
        quickthorn_vfs::FileType::Dir => FileInformationKind::Directory,
        quickthorn_vfs::FileType::Symlink { .. } => FileInformationKind::Symlink,
    };
    (
        FileMetadata {
            kind,
            size: (kind == FileInformationKind::File).then_some(info.size),
            modified: info.mtime,
            accessed: None,
            created: None,
            read_only: None,
            unix_mode: None,
            link_target: None,
        },
        vec![],
    )
}
