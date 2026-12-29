use std::{
    cell::RefCell,
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf, Prefix},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};

use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{
            GetLastError, SetLastError, ERROR_SUCCESS, ERROR_TIMEOUT, HINSTANCE, HWND, LPARAM,
            LRESULT, WAIT_FAILED, WPARAM,
        },
        System::{DataExchange::COPYDATASTRUCT, LibraryLoader::GetModuleHandleW},
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW,
            GetWindowLongPtrW, MsgWaitForMultipleObjectsEx, PeekMessageW, RegisterClassExW,
            SendMessageTimeoutW, SetWindowLongPtrW, GWLP_USERDATA, HWND_MESSAGE, MSG,
            MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT, SMTO_BLOCK, SMTO_ERRORONEXIT,
            WINDOW_EX_STYLE, WINDOW_STYLE, WM_COPYDATA, WM_QUIT, WM_USER, WNDCLASSEXW,
        },
    },
};

use super::{
    everything_wire::{decode_reply, encode_query, QUERY_REPLY},
    Availability, BackendId, CoverageReason, Freshness, IndexError, IndexProbe, NameIndex,
    Omissions, QueryEnd, QueryRequest, RootCoverage, UnavailableReason, BATCH_SIZE,
    CANDIDATE_LIMIT, FIRST_BATCH_TIMEOUT, PROBE_TIMEOUT,
};

// Everything 1.4 IPC command and message IDs, as documented in everything_ipc.h.
const GET_MAJOR_VERSION: usize = 0;
const GET_MINOR_VERSION: usize = 1;
const GET_REVISION: usize = 2;
const IS_NTFS_DRIVE_INDEXED: usize = 400;
const IS_DB_LOADED: usize = 401;
const COPYDATA_QUERY2W: usize = 18;
const REPLY_CLASS_NAME: PCWSTR = w!("Quickthorn.Everything.QueryReply");
const CANCEL_POLL: Duration = Duration::from_millis(15);

/// Read-only Windows adapter for a running Everything instance.
#[derive(Debug, Default)]
pub struct EverythingNameIndex;

impl NameIndex for EverythingNameIndex {
    fn probe(&self, deadline: Instant) -> IndexProbe {
        let deadline = deadline.min(Instant::now() + PROBE_TIMEOUT);
        let mut version = None;
        let result = (|| {
            let hwnd = everything_window(deadline)?;
            let major = command(hwnd, GET_MAJOR_VERSION, 0, deadline)?;
            let minor = command(hwnd, GET_MINOR_VERSION, 0, deadline)?;
            let revision = command(hwnd, GET_REVISION, 0, deadline)?;
            version = Some(format!("{major}.{minor}.{revision}"));
            if major != 1 || (minor, revision) < (4, 1) {
                return Err(UnavailableReason::UnsupportedVersion);
            }
            if command(hwnd, IS_DB_LOADED, 0, deadline)? == 0 {
                return Err(UnavailableReason::DatabaseMissing);
            }
            Ok(())
        })();
        let availability = match result {
            Ok(()) => Availability::Available {
                freshness: Freshness::Live,
                omissions: Omissions::everything(),
            },
            Err(reason) => Availability::Unavailable { reason },
        };
        IndexProbe {
            backend: Some(BackendId::Everything),
            version,
            availability,
        }
    }

    fn coverage(&self, root: &Path, deadline: Instant) -> RootCoverage {
        let deadline = deadline.min(Instant::now() + PROBE_TIMEOUT);
        let Some(drive) = drive_letter(root) else {
            return RootCoverage::Unknown;
        };
        let result = everything_window(deadline).and_then(|hwnd| {
            command(
                hwnd,
                IS_NTFS_DRIVE_INDEXED,
                isize::from(drive - b'A'),
                deadline,
            )
        });
        match result {
            Ok(indexed) if indexed != 0 => RootCoverage::Covered,
            Err(UnavailableReason::Timeout) => RootCoverage::NotCovered {
                reason: CoverageReason::Timeout,
            },
            // The drive may still be covered by an Everything folder index.
            _ => RootCoverage::Unknown,
        }
    }

    fn query(
        &self,
        request: &QueryRequest<'_>,
        sink: &mut dyn FnMut(Vec<PathBuf>),
        cancel: &AtomicBool,
    ) -> Result<QueryEnd, IndexError> {
        if cancel.load(Ordering::Acquire) {
            return Ok(QueryEnd::Cancelled);
        }
        if request.query.backend() != BackendId::Everything {
            return Err(IndexError::WrongBackend);
        }
        let deadline = Instant::now() + FIRST_BATCH_TIMEOUT;
        let limit = request.limit.min(CANDIDATE_LIMIT);
        let search = scoped_search(request.root, request.query.argument())?;
        let (sender, receiver) = mpsc::sync_channel(1);
        let abandon = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&abandon);
        // Keep the caller cancellable even while the worker is in a synchronous Win32 send.
        thread::Builder::new()
            .name("quickthorn-everything-query".into())
            .spawn(move || {
                let _ = sender.send(query_reply(&search, limit, deadline, &worker_cancel));
            })?;

        let result = loop {
            if cancel.load(Ordering::Acquire) {
                break Ok(QueryEnd::Cancelled);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break Err(IndexError::Timeout);
            }
            match receiver.recv_timeout(remaining.min(CANCEL_POLL)) {
                Ok(Ok(bytes)) => break deliver_reply(&bytes, limit, deadline, sink, cancel),
                Ok(Err(err)) => break Err(err),
                Err(mpsc::RecvTimeoutError::Disconnected) => break Err(IndexError::IpcRefused),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        };
        abandon.store(true, Ordering::Release);
        result
    }
}

fn drive_letter(root: &Path) -> Option<u8> {
    if !root.is_absolute() {
        return None;
    }
    match root.components().next()? {
        std::path::Component::Prefix(prefix) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                Some(letter.to_ascii_uppercase())
            }
            _ => None,
        },
        _ => None,
    }
}

fn scoped_search(root: &Path, name: &str) -> Result<String, IndexError> {
    let drive = drive_letter(root).ok_or(IndexError::InvalidOutput(
        "Everything requires an absolute drive path",
    ))?;
    let drive_root = format!("{}:\\", char::from(drive));
    let path = root.to_str().map(|path| {
        let path = path.strip_prefix(r"\\?\").unwrap_or(path);
        path.replace('/', "\\")
    });
    let path = path.as_deref().filter(|path| {
        !path.contains(['&', '"', '*', '?', '\0'])
            && !path.split('\\').any(|part| matches!(part, "." | ".."))
    });
    // For roots with ambiguous query syntax, widen to their drive. Core checks containment.
    let folder = path.unwrap_or(&drive_root).trim_end_matches('\\');
    Ok(format!("\"{folder}\\\" {name}"))
}

fn everything_window(deadline: Instant) -> Result<HWND, UnavailableReason> {
    if Instant::now() >= deadline {
        return Err(UnavailableReason::Timeout);
    }
    // SAFETY: Both arguments are valid Win32 string parameters; null omits the title filter.
    unsafe { FindWindowW(w!("EVERYTHING_TASKBAR_NOTIFICATION"), PCWSTR::null()) }
        .map_err(|_| UnavailableReason::NotRunning)
}

fn command(
    hwnd: HWND,
    command: usize,
    param: isize,
    deadline: Instant,
) -> Result<usize, UnavailableReason> {
    // SAFETY: These WM_USER commands take only integer parameters.
    unsafe { send(hwnd, WM_USER, WPARAM(command), LPARAM(param), deadline) }
}

unsafe fn send(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    deadline: Instant,
) -> Result<usize, UnavailableReason> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(UnavailableReason::Timeout);
    }
    let mut reply = 0;
    let flags = if message == WM_COPYDATA {
        // Allow a synchronous reply to re-enter the message-only window.
        SMTO_ERRORONEXIT
    } else {
        SMTO_ERRORONEXIT | SMTO_BLOCK
    };
    // SAFETY: The caller keeps any pointer in the message alive for the duration
    // of the send. Win32 copies the WM_COPYDATA payload across process boundaries.
    let sent = unsafe {
        SetLastError(ERROR_SUCCESS);
        SendMessageTimeoutW(
            hwnd,
            message,
            wparam,
            lparam,
            flags,
            remaining.as_millis().max(1) as u32,
            Some(&mut reply),
        )
    };
    if sent.0 != 0 {
        return Ok(reply);
    }
    // SAFETY: Read the error left by SendMessageTimeoutW on this thread.
    let error = unsafe { GetLastError() };
    if error == ERROR_TIMEOUT || (error == ERROR_SUCCESS && Instant::now() >= deadline) {
        Err(UnavailableReason::Timeout)
    } else {
        Err(UnavailableReason::IpcRefused)
    }
}

struct ReplySlot {
    bytes: RefCell<Option<Result<Vec<u8>, IndexError>>>,
    max_bytes: usize,
}

struct ReplyWindow {
    hwnd: HWND,
    slot: Rc<ReplySlot>,
}

fn register_reply_class() -> Result<HINSTANCE, IndexError> {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    // SAFETY: Null requests the handle of the current executable.
    let instance = unsafe { GetModuleHandleW(PCWSTR::null()) }
        .map(HINSTANCE::from)
        .map_err(|_| IndexError::IpcRefused)?;
    if !REGISTERED.get_or_init(|| {
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(reply_window_proc),
            hInstance: instance,
            lpszClassName: REPLY_CLASS_NAME,
            ..Default::default()
        };
        // SAFETY: The class has a static name and a window procedure for this process.
        unsafe { RegisterClassExW(&class) != 0 }
    }) {
        return Err(IndexError::IpcRefused);
    }
    Ok(instance)
}

impl ReplyWindow {
    fn new(max_results: usize) -> Result<Self, IndexError> {
        let instance = register_reply_class()?;
        let slot = Rc::new(ReplySlot {
            bytes: RefCell::new(None),
            // LIST2 header plus each ITEM2, path length and terminated Win32 long path.
            max_bytes: 20
                + max_results
                    .saturating_mul(8 + 4 + 2 * 32_768)
                    .min(isize::MAX as usize - 20),
        });
        // SAFETY: The registered class and module handle are valid. The window
        // stays on this thread, and the reply slot lives until it is destroyed.
        unsafe {
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                REPLY_CLASS_NAME,
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(instance),
                None,
            )
            .map_err(|_| IndexError::IpcRefused)?;
            let window = Self { hwnd, slot };
            let slot = Rc::as_ptr(&window.slot);
            SetLastError(ERROR_SUCCESS);
            if SetWindowLongPtrW(hwnd, GWLP_USERDATA, slot as isize) == 0
                && GetLastError() != ERROR_SUCCESS
            {
                return Err(IndexError::IpcRefused);
            }
            Ok(window)
        }
    }

    fn wait(&self, cancel: &AtomicBool, deadline: Instant) -> Result<Vec<u8>, IndexError> {
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(IndexError::Cancelled);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(IndexError::Timeout);
            }
            if let Some(reply) = self.slot.bytes.borrow_mut().take() {
                return reply;
            }
            let mut msg = MSG::default();
            // SAFETY: This thread owns the reply window. PeekMessageW also dispatches
            // pending sent messages, including the synchronous WM_COPYDATA reply.
            unsafe {
                if PeekMessageW(&mut msg, Some(self.hwnd), 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_QUIT {
                        return Err(IndexError::IpcRefused);
                    }
                    DispatchMessageW(&msg);
                    continue;
                }
                if self.slot.bytes.borrow().is_none()
                    && MsgWaitForMultipleObjectsEx(
                        None,
                        remaining.min(CANCEL_POLL).as_millis().max(1) as u32,
                        QS_ALLINPUT,
                        MWMO_INPUTAVAILABLE,
                    ) == WAIT_FAILED
                {
                    return Err(IndexError::IpcRefused);
                }
            }
        }
    }
}

impl Drop for ReplyWindow {
    fn drop(&mut self) {
        // SAFETY: The window is owned by this thread, and the slot remains alive
        // until after clearing user data and destroying the window.
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn reply_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: This procedure runs on the thread that owns the window.
    let slot = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    if message == WM_COPYDATA && lparam.0 != 0 && slot != 0 {
        // SAFETY: Win32 supplies a COPYDATASTRUCT valid for this call. The
        // window's user data points to the live slot until teardown clears it.
        let (data, slot) = unsafe {
            (
                &*(lparam.0 as *const COPYDATASTRUCT),
                &*(slot as *const ReplySlot),
            )
        };
        if data.dwData == QUERY_REPLY {
            let mut reply = slot.bytes.borrow_mut();
            if reply.is_none() {
                let len = data.cbData as usize;
                *reply = Some(
                    if len == 0 || len > slot.max_bytes || data.lpData.is_null() {
                        Err(IndexError::InvalidOutput("invalid WM_COPYDATA reply size"))
                    } else {
                        // SAFETY: Win32 keeps the read-only payload live during this callback.
                        let bytes =
                            unsafe { std::slice::from_raw_parts(data.lpData.cast::<u8>(), len) };
                        let mut owned = Vec::new();
                        match owned.try_reserve_exact(len) {
                            Ok(()) => {
                                owned.extend_from_slice(bytes);
                                Ok(owned)
                            }
                            Err(_) => {
                                Err(IndexError::InvalidOutput("could not buffer QUERY2W reply"))
                            }
                        }
                    },
                );
            }
            return LRESULT(1);
        }
    }
    // SAFETY: Forward the live window and its unchanged message parameters.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn query_reply(
    search: &str,
    limit: usize,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, IndexError> {
    let hwnd = everything_window(deadline)?;
    let max_results = limit + 1;
    let reply_window = ReplyWindow::new(max_results)?;
    // QUERY2W carries the low 32 bits of HWND.
    let mut bytes = encode_query(
        reply_window.hwnd.0 as usize as u32,
        max_results as u32,
        search,
    );
    let data = COPYDATASTRUCT {
        dwData: COPYDATA_QUERY2W,
        cbData: u32::try_from(bytes.len())
            .map_err(|_| IndexError::InvalidOutput("QUERY2W search is too long"))?,
        lpData: bytes.as_mut_ptr().cast(),
    };
    // SAFETY: The payload and COPYDATASTRUCT remain live through the synchronous send.
    let accepted = unsafe {
        send(
            hwnd,
            WM_COPYDATA,
            WPARAM(reply_window.hwnd.0 as usize),
            LPARAM(&raw const data as isize),
            deadline,
        )
    }
    .map_err(|reason| match reason {
        UnavailableReason::Timeout => IndexError::Timeout,
        UnavailableReason::IpcRefused => IndexError::IpcRefused,
        _ => IndexError::Unavailable(reason),
    })?;
    if accepted == 0 {
        return Err(UnavailableReason::UnsupportedVersion.into());
    }
    reply_window.wait(cancel, deadline)
}

fn deliver_reply(
    bytes: &[u8],
    limit: usize,
    deadline: Instant,
    sink: &mut dyn FnMut(Vec<PathBuf>),
    cancel: &AtomicBool,
) -> Result<QueryEnd, IndexError> {
    let reply = decode_reply(bytes, limit)?;
    let mut batch = Vec::new();
    let mut delivered = false;
    for path in reply.paths() {
        if cancel.load(Ordering::Acquire) {
            return Ok(QueryEnd::Cancelled);
        }
        if !delivered && Instant::now() >= deadline {
            return Err(IndexError::Timeout);
        }
        batch.push(PathBuf::from(OsString::from_wide(&path?)));
        if batch.len() == BATCH_SIZE {
            if !delivered && Instant::now() >= deadline {
                return Err(IndexError::Timeout);
            }
            sink(std::mem::take(&mut batch));
            delivered = true;
        }
    }
    if cancel.load(Ordering::Acquire) {
        return Ok(QueryEnd::Cancelled);
    }
    if !delivered && Instant::now() >= deadline {
        return Err(IndexError::Timeout);
    }
    if !batch.is_empty() {
        sink(batch);
    }
    Ok(reply.end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::name_index::{translate, NameMode};
    use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, SendMessageW};

    #[test]
    fn query2w_uses_the_everything_14_folder_and_name_syntax() {
        let pattern = "*.rs";
        let terms = translate(BackendId::Everything, pattern, NameMode::Wildcard).unwrap();
        let search = scoped_search(Path::new(r"C:\work"), terms[0].argument()).unwrap();
        let actual = encode_query(0, 1, &search);
        let expected: Vec<_> =
            r#""C:\work\" *.rs"#.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        assert_eq!(&actual[8..12], &0u32.to_le_bytes()); // search_flags
        assert_eq!(&actual[28..], expected); // UTF-16 search string
    }

    #[test]
    fn everything_quotes_spaces_and_operators_in_name_terms() {
        for pattern in ["a b", "a|b", "a!b", "a<b", "a>b"] {
            let terms = translate(BackendId::Everything, pattern, NameMode::Text).unwrap();
            assert_eq!(terms[0].argument(), format!("\"*{pattern}*\""));
        }
        for pattern in [r#"a"b"#, "a:b", "a&b"] {
            assert!(translate(BackendId::Everything, pattern, NameMode::Text).is_err());
        }
    }

    #[test]
    fn everything_probe_reports_the_match_diacritics_omission() {
        let probe = EverythingNameIndex.probe(Instant::now());
        assert!(probe
            .omissions()
            .as_slice()
            .iter()
            .any(|note| { note.contains("Match Diacritics") && note.contains("Search folders") }));
    }

    #[test]
    fn reply_window_uses_quickthorns_own_class() {
        let reply = ReplyWindow::new(1).unwrap();
        let mut class = [0; 128];
        // SAFETY: The HWND is live on this thread and the output buffer is writable.
        let len = unsafe { GetClassNameW(reply.hwnd, &mut class) };
        assert_eq!(
            String::from_utf16(&class[..len as usize]).unwrap(),
            "Quickthorn.Everything.QueryReply"
        );
    }

    #[test]
    fn reply_window_copies_wm_copydata_into_only_the_target_slot() {
        let first = ReplyWindow::new(1).unwrap();
        let second = ReplyWindow::new(1).unwrap();
        let mut expected = b"reply".to_vec();
        let data = COPYDATASTRUCT {
            dwData: QUERY_REPLY,
            cbData: expected.len() as u32,
            lpData: expected.as_mut_ptr().cast(),
        };
        // SAFETY: Same-thread send, and the struct and payload live through the callback.
        let result = unsafe {
            SendMessageW(
                second.hwnd,
                WM_COPYDATA,
                None,
                Some(LPARAM(&raw const data as isize)),
            )
        };
        assert_eq!(result, LRESULT(1));
        assert!(first.slot.bytes.borrow().is_none());
        let cancel = AtomicBool::new(false);
        assert_eq!(
            second
                .wait(&cancel, Instant::now() + Duration::from_secs(1))
                .unwrap(),
            expected
        );
    }
}
