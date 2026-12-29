//! The streaming read/write handles [`FakeVfs`](super::FakeVfs) hands out.
//!
//! Both are thin adapters over [`Tree`](super::model::Tree): the write sink
//! never touches the published node map, it only feeds a staging slot and
//! then asks the tree to publish it. That separation is what makes
//! "abandon at a chosen byte" a matter of dropping the staging slot rather
//! than of unwinding half-applied state.

use std::sync::{Arc, Mutex};

use quickthorn_vfs::{
    unsupported, CheckVerdict, MutationProof, ReadSource, Result as VfsResult, StagedCheck, VPath,
    VfsError, WritePublication, WriteSink,
};

use super::consult;
use super::faults::{ChunkOutcome, FaultSchedule, OpKind};
use super::model::{FileBody, StageId, Tree};
use super::util::lock_or_recover;

/// Reads a snapshot of a file's content taken when the handle was opened.
enum FakeReadBody {
    Bytes {
        bytes: Vec<u8>,
        pos: usize,
    },
    /// A fixture-declared size with no explicit content: yields that many
    /// zero bytes without ever allocating them (see [`FileBody::Declared`]).
    Zeros {
        remaining: u64,
    },
}

pub(crate) struct FakeReadSource {
    body: FakeReadBody,
    proof: MutationProof,
}

impl FakeReadSource {
    pub(crate) fn new(body: &FileBody, proof: MutationProof) -> Self {
        let body = match body {
            FileBody::Declared(size) => FakeReadBody::Zeros { remaining: *size },
            FileBody::Bytes(bytes) => FakeReadBody::Bytes {
                bytes: bytes.clone(),
                pos: 0,
            },
        };
        Self { body, proof }
    }
}

impl ReadSource for FakeReadSource {
    fn read_chunk(&mut self, buf: &mut [u8]) -> VfsResult<usize> {
        match &mut self.body {
            FakeReadBody::Bytes { bytes, pos } => {
                let take = buf.len().min(bytes.len().saturating_sub(*pos));
                buf[..take].copy_from_slice(&bytes[*pos..*pos + take]);
                *pos += take;
                Ok(take)
            }
            FakeReadBody::Zeros { remaining } => {
                let take = (buf.len() as u64).min(*remaining) as usize;
                buf[..take].fill(0);
                *remaining -= take as u64;
                Ok(take)
            }
        }
    }

    fn remaining_bytes(&self) -> Option<u64> {
        Some(match &self.body {
            FakeReadBody::Bytes { bytes, pos } => (bytes.len() - pos) as u64,
            FakeReadBody::Zeros { remaining } => *remaining,
        })
    }

    fn mutation_proof(&mut self) -> Option<MutationProof> {
        (self.remaining_bytes() == Some(0)).then_some(self.proof)
    }
}

/// Reads the live staging slot without cloning it or holding the tree lock
/// across the check callback.
struct StagedReadSource<'a> {
    tree: &'a Mutex<Tree>,
    stage: StageId,
    offset: usize,
}

impl ReadSource for StagedReadSource<'_> {
    fn read_chunk(&mut self, buf: &mut [u8]) -> VfsResult<usize> {
        let count = lock_or_recover(self.tree).read_staged(self.stage, self.offset, buf)?;
        self.offset += count;
        Ok(count)
    }

    fn remaining_bytes(&self) -> Option<u64> {
        lock_or_recover(self.tree).staged_bytes_remaining(self.stage, self.offset)
    }
}

/// Accepts bytes into a staging slot and publishes them on `finish`.
pub(crate) struct StagedWriteSink {
    tree: Arc<Mutex<Tree>>,
    /// Shared with the provider: a byte budget is spent here, not at `write`.
    faults: Arc<Mutex<FaultSchedule>>,
    dest: VPath,
    stage: StageId,
    /// Cleared by the first of `finish`/`abandon` to run, so the second is a
    /// no-op rather than a double-publish or a double-free.
    live: bool,
    staged_readback: bool,
    sync_parent: Option<(VPath, quickthorn_vfs::ObjectIdentity)>,
}

impl StagedWriteSink {
    pub(crate) fn new(
        tree: Arc<Mutex<Tree>>,
        faults: Arc<Mutex<FaultSchedule>>,
        dest: VPath,
        stage: StageId,
        staged_readback: bool,
    ) -> Self {
        Self {
            tree,
            faults,
            dest,
            stage,
            live: true,
            staged_readback,
            sync_parent: None,
        }
    }

    pub(crate) fn with_sync_parent(
        mut self,
        parent: VPath,
        identity: quickthorn_vfs::ObjectIdentity,
    ) -> Self {
        self.sync_parent = Some((parent, identity));
        self
    }

    fn spent() -> VfsError {
        VfsError::Other {
            message: "write handle used after it was completed or abandoned".to_owned(),
        }
    }

    /// What a scheduled [`Effect::Abandon`](super::faults::FaultRule::abandon)
    /// hands back to the caller.
    ///
    /// A crashed process gets no return value at all; the test process
    /// survives, so it gets an error saying which handle died. Distinct text
    /// from [`Self::spent`] so a test can tell the crash itself apart from a
    /// later call on the corpse.
    fn crashed(dest: &VPath) -> VfsError {
        VfsError::Other {
            message: format!(
                "simulated crash: the write handle for {} was abandoned mid-write",
                dest.display()
            ),
        }
    }

    fn publish(&mut self) -> VfsResult<MutationProof> {
        if !self.live {
            return Err(Self::spent());
        }
        self.live = false;
        let no_replace = lock_or_recover(&self.tree).stage_is_no_replace(self.stage);
        if no_replace {
            if let Err(err) = consult(
                &self.faults,
                &self.tree,
                OpKind::NoReplacePublish,
                &self.dest,
            ) {
                // A refused no-replace publish removes its staged artefact.
                lock_or_recover(&self.tree).discard(self.stage);
                return Err(err);
            }
        }
        let mut tree = lock_or_recover(&self.tree);
        if let Some((parent, identity)) = &self.sync_parent {
            if !super::sync_identity(&tree, parent).is_ok_and(|current| current == *identity) {
                tree.discard(self.stage);
                return Err(super::changed_sync_path(parent));
            }
        }
        tree.publish(self.stage, &self.dest)
    }
}

impl WriteSink for StagedWriteSink {
    fn write_chunk(&mut self, buf: &[u8]) -> VfsResult<usize> {
        if !self.live {
            return Err(Self::spent());
        }
        if buf.is_empty() {
            // `WriteHandle::write` never offers an empty buffer, so this is a
            // boundary guard rather than a path a caller reaches: it keeps
            // `before_chunk`'s "accept at least one byte" total instead of a
            // panic waiting on some future caller. Nothing offered is also not
            // a call the schedule should charge for.
            return Ok(0);
        }
        // Bound before the match so the schedule lock is released before any
        // arm takes the tree lock.
        let outcome = lock_or_recover(&self.faults).before_chunk(&self.dest, buf.len());
        match outcome {
            ChunkOutcome::Fail(err) => Err(err),
            ChunkOutcome::Abandon => {
                // The whole crash: the staging slot goes *here*, at the failing
                // chunk, because the process that owned it is gone. A scheduled
                // failure deliberately leaves the slot alone, so a survivor can
                // still inspect what landed — neither can publish, and that
                // half is enforced once, by `WriteHandle`.
                self.abandon();
                Err(Self::crashed(&self.dest))
            }
            ChunkOutcome::Accept(accepted) => {
                lock_or_recover(&self.tree).stage_bytes(self.stage, &buf[..accepted])
            }
        }
    }

    fn finish(&mut self) -> VfsResult<()> {
        self.publish().map(|_| ())
    }

    fn finish_with_proof(&mut self) -> VfsResult<WritePublication> {
        Ok(WritePublication {
            proof: Some(self.publish()?),
        })
    }

    fn check_staged(&mut self, check: &mut StagedCheck<'_>) -> VfsResult<CheckVerdict> {
        if !self.staged_readback {
            return unsupported("staged_readback");
        }
        let corruptions = consult(&self.faults, &self.tree, OpKind::StagedReadback, &self.dest)?;
        if !corruptions.is_empty() {
            lock_or_recover(&self.tree).corrupt_staged_bytes(self.stage, corruptions)?;
        }
        check(&mut StagedReadSource {
            tree: &self.tree,
            stage: self.stage,
            offset: 0,
        })
    }

    fn abandon(&mut self) {
        if !self.live {
            return;
        }
        self.live = false;
        lock_or_recover(&self.tree).discard(self.stage);
    }
}
