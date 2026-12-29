use std::io::{self, Read};

use quickthorn_vfs::{FileType, VPath, VfsError, WriteHandle, WriteOptions};
use sha2::{Digest, Sha256};

use crate::job::LocalFilePayload;
use crate::runner::{Executed, ItemContext, ItemMutation, PROGRESS_STEP};
use crate::{ConflictPolicy, OpsError, PlanItem};

pub(crate) fn plan(
    local: LocalFilePayload,
    target: &VPath,
    policy: ConflictPolicy,
) -> crate::Result<PlanItem> {
    if policy != ConflictPolicy::Overwrite {
        return Err(OpsError::InvalidRequest {
            message: "publishing an edit requires Overwrite".into(),
        });
    }
    let (_, bytes) = local
        .source
        .open_with_len()
        .map_err(|error| OpsError::InvalidRequest {
            message: format!("cannot open the local edit for publishing: {error}"),
        })?;
    Ok(PlanItem::publish_local_file(
        target.clone(),
        Some(local),
        bytes,
    ))
}

pub(crate) fn execute(item: &PlanItem, ctx: &ItemContext<'_>) -> Executed {
    match publish(item, ctx) {
        Ok(Some(bytes)) => Executed::Done {
            bytes,
            mutations: vec![ItemMutation::Irreversible {
                reason: "external edit replaced the source without an undo copy".into(),
            }],
        },
        Ok(None) => Executed::Interrupted,
        Err(error) => Executed::Failed(error),
    }
}

fn publish(item: &PlanItem, ctx: &ItemContext<'_>) -> Result<Option<u64>, VfsError> {
    let target = item.target();
    if ctx.control.interrupted() {
        return Ok(None);
    }
    let caps = ctx.provider.capabilities_at(target)?;
    if !caps.write || !caps.atomic_publish {
        return Err(VfsError::Unsupported {
            op: "publish_local_file",
        });
    }
    let local = item.local_file().ok_or(VfsError::Unsupported {
        op: "resume_edit_session_publish",
    })?;
    let (source, _) = local.source.open_with_len().map_err(io_error)?;
    let expected = local.expected_source_sha256.as_deref();
    let mut writer = ctx
        .provider
        .write(
            target,
            WriteOptions {
                no_replace: false,
                staging_tag: ctx.staging_tag.clone(),
                require_proof: false,
                direct_new_file: false,
            },
        )
        .map_err(|error| {
            if expected.is_some() {
                source_check_error(target, error)
            } else {
                error
            }
        })?;
    let mut buffer = vec![0; 64 * 1024];
    let Some(bytes) = stream(source, &mut writer, ctx, &mut buffer)? else {
        return Ok(None);
    };
    // The target may have changed while queued or while the write was
    // staging. Any error here drops the handle without publishing.
    if let Some(expected) = expected {
        if !check_source(target, expected, local.max_source_bytes, ctx, &mut buffer)? {
            return Ok(None);
        }
    }
    if ctx.control.interrupted() {
        return Ok(None);
    }
    writer.finish()?;
    Ok(Some(bytes))
}

fn stream(
    mut source: impl Read,
    writer: &mut WriteHandle,
    ctx: &ItemContext<'_>,
    buffer: &mut [u8],
) -> Result<Option<u64>, VfsError> {
    let mut bytes = 0;
    let mut announced = 0;
    while !ctx.control.interrupted() {
        let read = match source.read(buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result.map_err(io_error)?,
        };
        if read == 0 {
            return Ok(Some(bytes));
        }
        writer.write_all(&buffer[..read])?;
        bytes += read as u64;
        if bytes - announced >= PROGRESS_STEP {
            announced = bytes;
            if let Some(progress) = ctx.progress {
                progress(bytes);
            }
        }
    }
    Ok(None)
}

fn check_source(
    target: &VPath,
    expected: &str,
    max_bytes: Option<u64>,
    ctx: &ItemContext<'_>,
    buffer: &mut [u8],
) -> Result<bool, VfsError> {
    let check_error = |error| source_check_error(target, error);
    let changed = || VfsError::SourceChanged {
        path: target.display(),
    };
    let meta = ctx.provider.metadata(target).map_err(check_error)?;
    if meta.file_type != FileType::File || max_bytes.is_some_and(|max| meta.size > max) {
        return Err(changed());
    }
    let mut reader = ctx.provider.read(target).map_err(check_error)?;
    let mut remaining = meta.size;
    let mut hash = Sha256::new();
    while !ctx.control.interrupted() {
        let chunk = remaining.saturating_add(1).min(buffer.len() as u64) as usize;
        let read = reader.read(&mut buffer[..chunk]).map_err(check_error)?;
        if read == 0 {
            if remaining == 0 && format!("{:x}", hash.finalize()).eq_ignore_ascii_case(expected) {
                return Ok(true);
            }
            return Err(changed());
        }
        remaining = remaining.checked_sub(read as u64).ok_or_else(changed)?;
        hash.update(&buffer[..read]);
    }
    Ok(false)
}

fn source_check_error(target: &VPath, error: VfsError) -> VfsError {
    match error {
        VfsError::NotFound { .. }
        | VfsError::NotADirectory { .. }
        | VfsError::IsADirectory { .. }
        | VfsError::LinkRefused { .. }
        | VfsError::NotRegularFile { .. } => VfsError::SourceChanged {
            path: target.display(),
        },
        other => other,
    }
}

fn io_error(error: impl std::fmt::Display) -> VfsError {
    VfsError::Io {
        message: error.to_string(),
    }
}
