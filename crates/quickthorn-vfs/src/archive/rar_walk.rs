//! The high-level unrar reader only exposes a whole-member Vec. The same
//! decoder's test callback delivers data in chunks without writing files.

use std::path::Path;
use std::ptr;

use unrar_sys as native;

use super::*;
use crate::archive::inspect::{normalize_member_segments, rar_link, BudgetState, RatioBasis};

pub(super) fn walk(
    provider: &dyn VfsProvider,
    path: &VPath,
    limits: ArchiveInspectLimits,
    walker: &Walker<'_>,
) -> Result<()> {
    let (input, compressed) = stage_archive(provider, path, limits, walker)?;
    let archive = NativeArchive::open(input.path())?;
    let mut budget = BudgetState::default();
    while let Some(header) = archive.header()? {
        if (walker.stop)() {
            return Err(interrupted());
        }
        let info = member_info(header, walker)?;
        let requests = match info {
            Some(info) => match walker.start_member(info) {
                Some(requests) => Some(requests),
                None => return Ok(()),
            },
            None => None,
        };
        let mut member = NativeMember {
            walker,
            requests,
            budget: &mut budget,
            compressed,
            limits,
            error: None,
        };
        archive.deliver(&mut member)?;
    }
    Ok(())
}

fn stage_archive(
    provider: &dyn VfsProvider,
    path: &VPath,
    limits: ArchiveInspectLimits,
    walker: &Walker<'_>,
) -> Result<(tempfile::NamedTempFile, u64)> {
    let mut input = provider.read(path)?;
    let mut output = tempfile::Builder::new()
        .suffix(".rar")
        .tempfile()
        .map_err(io_error)?;
    let mut total = 0u64;
    let mut buf = vec![0; walker.chunk_size];
    while !(walker.stop)() {
        let n = input.read(&mut buf)?;
        if n == 0 {
            output.flush().map_err(io_error)?;
            return Ok((output, total));
        }
        total = total.saturating_add(n as u64);
        if total > limits.max_buffered_archive_bytes {
            return Err(VfsError::InvalidInput {
                message: "RAR archive exceeded the compressed input limit".into(),
            });
        }
        output.write_all(&buf[..n]).map_err(io_error)?;
    }
    Err(interrupted())
}

fn member_info(
    header: native::HeaderDataEx,
    walker: &Walker<'_>,
) -> Result<Option<ArchiveMemberInfo>> {
    let redirected = header.redir_type != 0;
    let entry = unrar::FileHeader::from(header);
    if entry.is_encrypted() {
        return Err(native_error(native::ERAR_MISSING_PASSWORD));
    }
    let raw = entry.filename.to_string_lossy();
    if entry.is_directory() || !(walker.admit)(&raw, redirected || rar_link(&entry)) {
        return Ok(None);
    }
    Ok(
        normalize_member_segments(&raw).map(|(segments, name, relative_path, _)| {
            ArchiveMemberInfo {
                segments,
                is_hidden: name.starts_with('.'),
                name,
                relative_path,
                is_dir: false,
                size: entry.unpacked_size,
                mtime: None,
                encrypted: false,
            }
        }),
    )
}

struct NativeArchive(*const native::Handle);

impl NativeArchive {
    fn open(path: &Path) -> Result<Self> {
        let mut data = native::OpenArchiveDataEx::new(ptr::null(), native::RAR_OM_EXTRACT);
        #[cfg(windows)]
        let name = {
            use std::os::windows::ffi::OsStrExt;
            let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
            data.archive_name_w = name.as_ptr();
            name
        };
        #[cfg(not(windows))]
        let name = {
            let name =
                std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).map_err(|error| {
                    VfsError::InvalidInput {
                        message: error.to_string(),
                    }
                })?;
            data.archive_name = name.as_ptr();
            name
        };
        data.callback = Some(callback);
        // SAFETY: data and its NUL-terminated name stay valid until open returns.
        let handle = unsafe { native::RAROpenArchiveEx(ptr::addr_of_mut!(data)) };
        drop(name);
        let archive = Self(handle);
        check(data.open_result as i32)?;
        if handle.is_null() {
            return Err(native_error(native::ERAR_EOPEN));
        }
        Ok(archive)
    }

    fn header(&self) -> Result<Option<native::HeaderDataEx>> {
        let mut header = native::HeaderDataEx::default();
        // SAFETY: this is a live handle and header is writable for the call.
        let code = unsafe { native::RARReadHeaderEx(self.0, ptr::addr_of_mut!(header)) };
        if code == native::ERAR_END_ARCHIVE {
            return Ok(None);
        }
        check(code).map(|()| Some(header))
    }

    fn deliver(&self, member: &mut NativeMember<'_>) -> Result<()> {
        // SAFETY: the decoder invokes callback synchronously during this call.
        // Reset its userdata before releasing the borrowed member.
        let code = unsafe {
            native::RARSetCallback(
                self.0,
                Some(callback),
                ptr::from_mut(member) as native::LPARAM,
            );
            let code = native::RARProcessFileW(self.0, native::RAR_TEST, ptr::null(), ptr::null());
            native::RARSetCallback(self.0, Some(callback), 0);
            code
        };
        let result = member.error.take().map_or_else(|| check(code), Err);
        if let Some((_, reply)) = member
            .requests
            .as_ref()
            .and_then(|requests| requests.recv().ok())
        {
            let _ = reply.send(result.clone().map(|()| Vec::new()));
        }
        result
    }
}

impl Drop for NativeArchive {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: this wrapper owns the live handle and closes it once.
            unsafe { native::RARCloseArchive(self.0) };
        }
    }
}

struct NativeMember<'a> {
    walker: &'a Walker<'a>,
    requests: Option<Receiver<ChunkRequest>>,
    budget: &'a mut BudgetState,
    compressed: u64,
    limits: ArchiveInspectLimits,
    error: Option<VfsError>,
}

impl NativeMember<'_> {
    fn send(&mut self, data: &[u8]) -> Result<()> {
        let mut offset = 0;
        while offset < data.len() && !(self.walker.stop)() {
            let request = self
                .requests
                .as_ref()
                .and_then(|requests| requests.recv().ok());
            let size = request
                .as_ref()
                .map_or(self.walker.chunk_size, |(size, _)| *size)
                .min(self.walker.chunk_size)
                .min(data.len() - offset);
            let chunk = &data[offset..offset + size];
            let budget = self
                .budget
                .record_uncompressed(
                    size as u64,
                    0,
                    RatioBasis::Archive(self.compressed),
                    self.limits,
                )
                .map_err(|error| member_read_error(error, self.walker.stop));
            if let Some((_, reply)) = request {
                reply
                    .send(budget.clone().map(|()| chunk.to_vec()))
                    .map_err(|_| interrupted())?;
            } else {
                self.requests = None;
                budget.clone()?;
                self.walker
                    .output
                    .send(Event::Drained(size as u64))
                    .map_err(|_| interrupted())?;
            }
            budget?;
            offset += size;
        }
        if offset == data.len() {
            Ok(())
        } else {
            Err(interrupted())
        }
    }
}

extern "C" fn callback(
    message: native::UINT,
    user_data: native::LPARAM,
    data: native::LPARAM,
    len: native::LPARAM,
) -> i32 {
    if message != native::UCM_PROCESSDATA || user_data == 0 {
        return -1;
    }
    if data == 0 || len <= 0 {
        return 0;
    }
    // SAFETY: deliver supplies the live exclusive member and unrar supplies a
    // readable byte buffer for the duration of this synchronous callback.
    let (member, chunk) = unsafe {
        (
            &mut *(user_data as *mut NativeMember<'_>),
            std::slice::from_raw_parts(data as *const u8, len as usize),
        )
    };
    match member.send(chunk) {
        Ok(()) => 0,
        Err(error) => {
            member.error = Some(error);
            -1
        }
    }
}

fn check(code: i32) -> Result<()> {
    if code == native::ERAR_SUCCESS {
        Ok(())
    } else {
        Err(native_error(code))
    }
}

fn native_error(code: i32) -> VfsError {
    let message = unrar::error::Code::from(code).map_or_else(
        || format!("unknown RAR decoder error {code}"),
        |code| format!("RAR decoder: {code:?}"),
    );
    VfsError::InvalidInput { message }
}
