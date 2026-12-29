use std::ffi::OsStr;
use std::fs::{self, File, ReadDir};
use std::io::{self, Read as _};
use std::os::windows::{fs::OpenOptionsExt as _, io::AsRawHandle as _};
use std::path::Path;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    FileDispositionInfo, SetFileInformationByHandle, DELETE, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_READ,
    FILE_SHARE_WRITE,
};

use crate::folder_identity::FolderIdentity;
use crate::fs_no_follow::{node_info, NodeInfo};
use crate::rename_no_replace::{
    bind_windows_parent, final_windows_directory_path, set_windows_rename_name,
    verify_windows_identity,
};

pub(super) fn remove_receipt(
    path: &Path,
    parent: &FolderIdentity,
    contents: &[u8],
) -> io::Result<()> {
    mutate_receipt(path, parent, contents, |receipt, _| delete(receipt))
}

pub(super) fn finish_receipt(
    path: &Path,
    name: &OsStr,
    parent: &FolderIdentity,
    contents: &[u8],
) -> io::Result<()> {
    mutate_receipt(path, parent, contents, |receipt, parent| {
        set_windows_rename_name(receipt, &parent.join(name))
    })
}

fn mutate_receipt(
    path: &Path,
    parent: &FolderIdentity,
    contents: &[u8],
    mutation: impl FnOnce(&File, &Path) -> io::Result<()>,
) -> io::Result<()> {
    let parents = bind_windows_parent(path, FILE_READ_DATA.0)?;
    let parent_handle = parents.last().ok_or(io::ErrorKind::InvalidInput)?;
    verify_windows_identity(parent_handle, parent)?;
    let bound_parent = final_windows_directory_path(parent_handle)?;
    let bound_path = bound_parent.join(path.file_name().ok_or(io::ErrorKind::InvalidInput)?);
    let (receipt, info) = open_entry(&bound_path, parent, true, FILE_SHARE_READ.0)?;
    if is_directory(&info) {
        return Err(io::ErrorKind::IsADirectory.into());
    }
    let mut actual = Vec::new();
    (&receipt)
        .take((contents.len() + 1) as u64)
        .read_to_end(&mut actual)?;
    if contents != actual {
        return Err(io::Error::other(
            "The receipt changed during the operation.",
        ));
    }
    mutation(&receipt, &bound_parent)
}

pub(super) fn bind_disposable_directory(
    path: &Path,
    parent: &FolderIdentity,
) -> io::Result<(Vec<File>, std::path::PathBuf)> {
    let parents = bind_windows_parent(&path.join("entry"), FILE_READ_DATA.0)?;
    let handle = parents.last().ok_or(io::ErrorKind::InvalidInput)?;
    verify_windows_identity(handle, parent)?;
    let bound = final_windows_directory_path(handle)?;
    Ok((parents, bound))
}

pub(super) fn disposable_file(
    bound: &Path,
    parent: &FolderIdentity,
    expected: Option<super::FileProof>,
) -> io::Result<super::FileProof> {
    let (file, info) = if expected.is_some() {
        open_entry(bound, parent, true, 0)?
    } else {
        let file = crate::fs_no_follow::open_node(bound, false)?;
        let info = node_info(&file)?;
        (file, info)
    };
    if is_directory(&info)
        || info.links != 1
        || info.attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
        || info.volume_serial.to_le_bytes() != parent.volume()
    {
        return Err(io::Error::other("Linked, shared or replaced file."));
    }
    let proof = super::FileProof {
        id: info.file_id,
        length: info.length,
        modified: file.metadata()?.modified()?,
        change: info.change_time.into(),
    };
    if let Some(reviewed) = expected {
        if reviewed != proof {
            return Err(io::Error::other("File changed after review."));
        }
        delete(&file)?;
    }
    Ok(proof)
}

pub(super) fn remove_tree(
    path: &Path,
    parent: &FolderIdentity,
    folder: &FolderIdentity,
    mut entries: usize,
    removed_bytes: &mut u64,
) -> io::Result<()> {
    let parents = bind_windows_parent(path, FILE_READ_DATA.0)?;
    let parent_handle = parents.last().ok_or(io::ErrorKind::InvalidInput)?;
    verify_windows_identity(parent_handle, parent)?;
    let path = final_windows_directory_path(parent_handle)?
        .join(path.file_name().ok_or(io::ErrorKind::InvalidInput)?);
    let share = FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0;
    let (root, _) = open_entry(&path, parent, true, share)?;
    verify_windows_identity(&root, folder)?;
    let mut stack = vec![Frame::open(root)?];
    while let Some(frame) = stack.last_mut() {
        if let Some(child) = frame.children.next() {
            entries = entries.checked_sub(1).ok_or_else(entry_limit)?;
            let (handle, info) = open_entry(&child?.path(), parent, false, share)?;
            if is_directory(&info) {
                stack.push(Frame::open(handle)?);
            } else {
                delete(&handle)?;
                *removed_bytes = removed_bytes.saturating_add(info.length);
            }
        } else if let Some(frame) = stack.pop() {
            // End enumeration before marking its directory for deletion.
            drop(frame.children);
            delete(&frame.directory)?;
        }
    }
    Ok(())
}

struct Frame {
    directory: File,
    children: ReadDir,
}

impl Frame {
    fn open(directory: File) -> io::Result<Self> {
        let children = fs::read_dir(final_windows_directory_path(&directory)?)?;
        Ok(Self {
            directory,
            children,
        })
    }
}

fn open_entry(
    path: &Path,
    parent: &FolderIdentity,
    read: bool,
    share: u32,
) -> io::Result<(File, NodeInfo)> {
    let access = DELETE.0 | FILE_READ_ATTRIBUTES.0 | if read { FILE_READ_DATA.0 } else { 0 };
    let handle = fs::OpenOptions::new()
        .access_mode(access)
        .share_mode(share)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let info = node_info(&handle)?;
    if info.attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
        || info.volume_serial.to_le_bytes() != parent.volume()
    {
        return Err(io::Error::other(
            "A link or volume boundary appeared during purge.",
        ));
    }
    Ok((handle, info))
}

fn is_directory(info: &NodeInfo) -> bool {
    info.attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0
}

fn delete(file: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the live no-follow handle grants DELETE. The structure matches
    // the information class and remains initialized for the call.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfo,
            std::ptr::from_ref(&info).cast(),
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    }
    .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))
}

fn entry_limit() -> io::Error {
    io::Error::other("The folder exceeded the quarantine entry limit during purge.")
}
