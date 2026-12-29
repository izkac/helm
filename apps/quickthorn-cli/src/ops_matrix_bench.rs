//! `quickthorn-cli bench --ops-matrix`: repeatable local matrix covering multi-subdir
//! durable tree copy (with undo provider identity), multi-file same-volume move,
//! and recursive permanent delete.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use quickthorn_api::{ConflictPolicy, JobState};
use quickthorn_ops::{Engine, JobRequest, JobSpec, Journal, ProviderIdentity};
use quickthorn_vfs::{LocalProvider, MountTable, MountedProvider, VPath, VfsProvider};
use serde::Serialize;

use crate::CliError;

const FILE_BYTES: usize = 5_120;
const DEFAULT_SUBDIRS: usize = 100;
const DEFAULT_FILES_PER_DIR: usize = 100;
const DEFAULT_MOVE_FILES: usize = 200;

#[derive(Debug, Clone, Serialize)]
pub(crate) struct OpsCaseReport {
    pub(crate) items: usize,
    pub(crate) seconds: f64,
    pub(crate) items_per_second: f64,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct OpsMatrixReport {
    pub(crate) case: &'static str,
    pub(crate) subdirs: usize,
    pub(crate) files_per_dir: usize,
    pub(crate) file_bytes: usize,
    pub(crate) copy_tree: OpsCaseReport,
    pub(crate) delete_tree: OpsCaseReport,
    pub(crate) move_same_volume: OpsCaseReport,
}

pub(crate) fn run(entries: usize, parent: Option<&Path>) -> Result<(), CliError> {
    let (subdirs, files_per_dir) = if entries == 0 {
        (DEFAULT_SUBDIRS, DEFAULT_FILES_PER_DIR)
    } else {
        let subdirs = DEFAULT_SUBDIRS.min(entries).max(1);
        let files_per_dir = (entries / subdirs).max(1);
        (subdirs, files_per_dir)
    };
    let move_files = DEFAULT_MOVE_FILES.min(subdirs * files_per_dir).max(1);
    let report = measure_with_sizes(subdirs, files_per_dir, move_files, parent)?;
    let json = serde_json::to_string(&report).map_err(|error| CliError::Msg(error.to_string()))?;
    println!("{json}");
    Ok(())
}

pub(crate) fn measure_with_sizes(
    subdirs: usize,
    files_per_dir: usize,
    move_files: usize,
    parent: Option<&Path>,
) -> Result<OpsMatrixReport, CliError> {
    if subdirs == 0 || files_per_dir == 0 || move_files == 0 {
        return Err(CliError::Msg(
            "ops-matrix requires positive subdirs, files_per_dir, and move_files".into(),
        ));
    }
    let root = match parent {
        Some(path) => tempfile::tempdir_in(path)?,
        None => tempfile::tempdir()?,
    };
    let payload: Vec<u8> = (0..FILE_BYTES).map(|i| (i % 251) as u8).collect();
    let src_root = root.path().join("src");
    let dst_copy = root.path().join("dst-copy");
    let mv_src = root.path().join("mv-src");
    let mv_dst = root.path().join("mv-dst");
    fs::create_dir(&src_root)?;
    fs::create_dir(&dst_copy)?;
    fs::create_dir(&mv_src)?;
    fs::create_dir(&mv_dst)?;

    for d in 0..subdirs {
        let dir = src_root.join(format!("dir_{d:03}"));
        fs::create_dir(&dir)?;
        for f in 0..files_per_dir {
            fs::write(dir.join(format!("file_{f:03}.bin")), &payload)?;
        }
    }
    let mut move_sources = Vec::with_capacity(move_files);
    for i in 0..move_files {
        let name = format!("mv_{i:04}.bin");
        fs::write(mv_src.join(&name), &payload)?;
        move_sources.push(
            VPath::parse(&format!("/mv-src/{name}"))
                .map_err(|error| CliError::Msg(error.to_string()))?,
        );
    }

    let mut table = MountTable::new();
    table.mount(
        VPath::root(),
        Arc::new(LocalProvider::new(root.path().to_path_buf())),
    );
    let mounted = MountedProvider::new(table);
    let identity = ProviderIdentity::new(
        mounted
            .stable_undo_identity()
            .ok_or_else(|| CliError::Msg("local mount has no stable undo identity".into()))?,
    );
    let provider: Arc<dyn VfsProvider + Send + Sync> = mounted.as_provider();
    let journal = Journal::open(root.path().join("queue.jsonl"))
        .map_err(|error| CliError::Msg(error.to_string()))?;
    let engine = Engine::open_with_provider_identity(provider, identity, journal, |_| {})
        .map_err(|error| CliError::Msg(error.to_string()))?;

    let total_tree_files = subdirs * files_per_dir;

    let copy_started = Instant::now();
    let copy_job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![VPath::parse("/src").map_err(|e| CliError::Msg(e.to_string()))?],
                destination: VPath::parse("/dst-copy").map_err(|e| CliError::Msg(e.to_string()))?,
            },
            ConflictPolicy::Fail,
        ))
        .map_err(|error| CliError::Msg(error.to_string()))?;
    if engine.wait(copy_job) != Some(JobState::Completed) {
        return Err(CliError::Msg("ops-matrix copy job failed".into()));
    }
    let copy_secs = copy_started.elapsed().as_secs_f64();

    let del_started = Instant::now();
    let del_job = engine
        .submit(JobSpec::new(
            JobRequest::Delete {
                targets: vec![
                    VPath::parse("/dst-copy/src").map_err(|e| CliError::Msg(e.to_string()))?
                ],
                recursive: true,
            },
            ConflictPolicy::Fail,
        ))
        .map_err(|error| CliError::Msg(error.to_string()))?;
    if engine.wait(del_job) != Some(JobState::Completed) {
        return Err(CliError::Msg("ops-matrix delete job failed".into()));
    }
    let del_secs = del_started.elapsed().as_secs_f64();

    let mv_started = Instant::now();
    let mv_job = engine
        .submit(JobSpec::new(
            JobRequest::Move {
                sources: move_sources,
                destination: VPath::parse("/mv-dst").map_err(|e| CliError::Msg(e.to_string()))?,
            },
            ConflictPolicy::Fail,
        ))
        .map_err(|error| CliError::Msg(error.to_string()))?;
    if engine.wait(mv_job) != Some(JobState::Completed) {
        return Err(CliError::Msg("ops-matrix move job failed".into()));
    }
    let mv_secs = mv_started.elapsed().as_secs_f64();

    Ok(OpsMatrixReport {
        case: "ops-matrix",
        subdirs,
        files_per_dir,
        file_bytes: FILE_BYTES,
        copy_tree: OpsCaseReport {
            items: total_tree_files,
            seconds: copy_secs,
            items_per_second: total_tree_files as f64 / copy_secs.max(1e-9),
        },
        delete_tree: OpsCaseReport {
            items: total_tree_files,
            seconds: del_secs,
            items_per_second: total_tree_files as f64 / del_secs.max(1e-9),
        },
        move_same_volume: OpsCaseReport {
            items: move_files,
            seconds: mv_secs,
            items_per_second: move_files as f64 / mv_secs.max(1e-9),
        },
    })
}
