mod plan;
pub(super) mod scan;

use quickthorn_api::{SyncRowFilter, SyncStartArgs, SyncWindowAnswer};
use quickthorn_vfs::VPath;

use self::scan::{Root, SyncSession};
use super::Workspace;
use crate::{CoreError, Result};

impl Workspace {
    pub(super) fn start_sync(&mut self, options: SyncStartArgs) -> Result<()> {
        if options.entry_limit == Some(0)
            || options
                .filter
                .as_ref()
                .is_some_and(|filter| filter.len() > 1024)
        {
            return Err(sync_error(
                "sync.start",
                "The entry limit or wildcard is out of range",
            ));
        }
        if self.sync.as_ref().is_some_and(SyncSession::is_running) {
            return Err(sync_error(
                "sync.start",
                "The previous directory scan is still running",
            ));
        }
        let paths = match (&options.left, &options.right) {
            (Some(left), Some(right)) => {
                [VPath::parse(left.as_str())?, VPath::parse(right.as_str())?]
            }
            (None, None) => [
                self.left.active().file()?.path().clone(),
                self.right.active().file()?.path().clone(),
            ],
            _ => return Err(sync_error("sync.start", "Supply both roots or omit both")),
        };
        let root = |absolute: VPath| {
            if absolute
                .segments()
                .iter()
                .any(|part| !part.as_os_str().to_str().is_some_and(scan::safe_component))
            {
                return Err(sync_error(
                    "sync.start",
                    "A root contains an unsafe path component",
                ));
            }
            let (provider, relative) = self.mounts.resolve(&absolute)?;
            Ok(Root {
                absolute,
                relative,
                provider,
                mounts: self.mounts.clone(),
            })
        };
        let [left, right] = paths;
        let id = self.sync_session_id.wrapping_add(1);
        self.sync = Some(
            SyncSession::start(
                id,
                [root(left)?, root(right)?],
                options,
                self.global_event_sender(),
            )
            .map_err(|err| sync_error("sync.start", err.to_string()))?,
        );
        self.sync_session_id = id;
        Ok(())
    }

    pub(super) fn set_sync_action(&self, args: quickthorn_api::SyncSetActionArgs) -> Result<()> {
        self.sync_session()?
            .set_action(args)
            .map_err(|msg| sync_error("sync.set_action", msg))
    }

    pub(super) fn preview_sync(&mut self) -> Result<()> {
        self.sync
            .as_mut()
            .ok_or_else(|| sync_error("sync.preview", "Start a directory comparison first"))?
            .preview(self.mounts.clone())
            .map_err(|msg| sync_error("sync.preview", msg))
    }

    pub(super) fn apply_sync(&mut self, args: quickthorn_api::SyncApplyArgs) -> Result<()> {
        let engine = self.engine().cloned();
        self.sync
            .as_mut()
            .ok_or_else(|| sync_error("sync.apply", "Start a directory comparison first"))?
            .apply(self.mounts.clone(), engine, &args.plan_digest)
            .map_err(|msg| sync_error("sync.apply", msg))
    }

    pub(super) fn cancel_sync(&self) -> Result<()> {
        let session = self.sync_session()?;
        session.cancel();
        if let (Some(engine), Some(job)) = (self.engine(), session.current_job()) {
            engine.cancel(job).map_err(crate::dispatch::from_ops)?;
        }
        Ok(())
    }

    pub(crate) fn sync_window(
        &self,
        offset: u64,
        len: u32,
        show: SyncRowFilter,
    ) -> Result<SyncWindowAnswer> {
        Ok(self.sync_session()?.window(offset, len, show))
    }

    fn sync_session(&self) -> Result<&SyncSession> {
        self.sync
            .as_ref()
            .ok_or_else(|| sync_error("sync.start", "Start a directory comparison first"))
    }
}

fn sync_error(id: &str, message: impl Into<String>) -> CoreError {
    CoreError::InvalidArguments {
        id: id.into(),
        message: message.into(),
    }
}
