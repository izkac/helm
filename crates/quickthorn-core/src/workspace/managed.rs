use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

use quickthorn_api::{
    ApiError, ManagedApplyOutcome, ManagedApplyReport, ManagedConfigChange, ManagedConfigEdit,
    ManagedConfirmArgs, ManagedFolderCommand, ManagedFolderGroup, ManagedLastReport,
    ManagedLocationDraft, ManagedMutation, ManagedPathArgs, ManagedPlan, ManagedPlanQuery,
    ManagedPlanWindow, ManagedQuarantineWindow, ManagedReportWindow, ManagedRestoreCommand,
    ManagedScheduleState, ManagedSettingsSnapshot, ManagedVerdict, MANAGED_WINDOW_LIMIT,
};
use quickthorn_vfs::{ProviderKind, VPath};

use super::Workspace;
use crate::command::{CommandId, NoArgs, Registry};
use crate::listing_deadline::{classify_listing_budget, ListingBudgetClass};
use crate::managed::{maps_to_local_path, ManagedInventory, ManagedStore, QuarantineInventory};
use crate::{CoreError, Result};

#[derive(Default)]
pub(super) struct ManagedWorkspace {
    store: Option<ManagedStore>,
    report: Work<ManagedInventory>,
    report_stale: bool,
    queue_cursor: u64,
    quarantine: Work<QuarantineInventory>,
    quarantine_cursor: u64,
    quarantine_dirty: bool,
    preview: Work<ManagedInventory>,
    preview_edit: Option<ManagedConfigEdit>,
    preview_cursor: u64,
    plan: Work<Review>,
    mutation: Work<ManagedMutation>,
}

impl ManagedWorkspace {
    pub(super) fn is_default_store(&self) -> bool {
        self.store.is_none()
    }
}

#[derive(Default)]
enum Work<T> {
    #[default]
    Idle,
    Pending(Receiver<Result<T>>),
    Ready(T),
    Failed(ApiError),
}

impl<T: Send + 'static> Work<T> {
    fn start(name: &str, run: impl FnOnce() -> Result<T> + Send + 'static) -> Result<Self> {
        let (send, receive) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let _ = send.send(run());
            })
            .map_err(|error| refusal(format!("Could not start managed-folder work. {error}")))?;
        Ok(Self::Pending(receive))
    }

    fn poll(&mut self) -> bool {
        let Self::Pending(receive) = self else {
            return false;
        };
        *self = match receive.try_recv() {
            Ok(Ok(value)) => Self::Ready(value),
            Ok(Err(error)) => Self::Failed(error.into()),
            Err(TryRecvError::Disconnected) => {
                Self::Failed(refusal("Managed-folder work stopped unexpectedly.").into())
            }
            Err(TryRecvError::Empty) => return false,
        };
        true
    }

    fn pending(&self) -> bool {
        matches!(self, Self::Pending(_))
    }
}

struct Review {
    plan: ManagedPlan,
    order: Vec<usize>,
    quarantine_count: usize,
    keep_count: usize,
    bytes: u64,
    shown: bool,
}

impl Review {
    fn new(plan: ManagedPlan) -> Self {
        let mut order: Vec<_> = (0..plan.folders.len()).collect();
        order.sort_by_key(|index| plan.folders[*index].verdict != ManagedVerdict::Quarantine);
        let (mut quarantine_count, mut keep_count, mut bytes) = (0, 0, 0_u64);
        for folder in &plan.folders {
            match folder.verdict {
                ManagedVerdict::Keep => keep_count += 1,
                ManagedVerdict::Quarantine => {
                    quarantine_count += 1;
                    bytes = bytes.saturating_add(folder.bytes.unwrap_or_default());
                }
                ManagedVerdict::ReportOnly => {}
            }
        }
        Self {
            plan,
            order,
            quarantine_count,
            keep_count,
            bytes,
            shown: false,
        }
    }

    fn window(&mut self, offset: usize, limit: usize) -> ManagedPlanWindow {
        let total = self.plan.folders.len();
        self.shown = true;
        ManagedPlanWindow::Ready {
            plan_id: self.plan.integrity.clone().unwrap_or_default(),
            expires: self.plan.expires.clone(),
            quarantine_count: self.quarantine_count,
            keep_count: self.keep_count,
            report_only_count: total - self.quarantine_count - self.keep_count,
            bytes: self.bytes,
            total,
            offset,
            rows: self
                .order
                .iter()
                .skip(offset)
                .take(limit.min(MANAGED_WINDOW_LIMIT))
                .map(|&index| self.plan.folders[index].clone())
                .collect(),
        }
    }
}

pub(super) fn attach_handlers(registry: &mut Registry<Workspace>) -> Result<()> {
    registry.attach_handler(CommandId::new("managed.view"), |_, NoArgs| Ok(()))?;
    registry.attach_handler(CommandId::new("managed.storage"), |_, NoArgs| Ok(()))?;
    registry.attach_handler(CommandId::new("managed.tools"), |_, NoArgs| Ok(()))?;
    registry.attach_handler(CommandId::new("managed.open"), Workspace::open_managed)?;
    registry.attach_handler(CommandId::new("managed.pin"), |ws, args| {
        ws.pin_managed(args, true)
    })?;
    registry.attach_handler(CommandId::new("managed.unpin"), |ws, args| {
        ws.pin_managed(args, false)
    })?;
    registry.attach_handler(CommandId::new("managed.plan"), Workspace::plan_managed)?;
    registry.attach_handler(CommandId::new("managed.apply"), Workspace::apply_managed)?;
    registry.attach_handler(
        CommandId::new("managed.restore"),
        Workspace::restore_managed,
    )?;
    Ok(())
}

impl Workspace {
    /// Select the same managed config directory accepted by the standalone CLI.
    pub fn set_managed_store(&mut self, store: ManagedStore) {
        self.managed = ManagedWorkspace {
            store: Some(store),
            ..Default::default()
        };
    }

    pub(super) fn has_explicit_managed_store(&self) -> bool {
        self.managed.store.is_some()
    }

    pub(super) fn managed_store(&self) -> Result<ManagedStore> {
        self.managed
            .store
            .clone()
            .map_or_else(|| ManagedStore::open_default().map_err(CoreError::from), Ok)
    }

    fn open_managed(&mut self, args: ManagedPathArgs) -> Result<()> {
        self.managed_config_available()?;
        let path = self.managed_store()?.open_path(Path::new(&args.path))?;
        let target = VPath::from_os_path(&path)?;
        if !maps_to_local_path(&self.mounts, &target, &path) {
            return Err(refusal(
                "The active workspace sees a different location for this folder.",
            ));
        }
        self.navigate(self.active_side(), target)
    }

    fn pin_managed(&mut self, args: ManagedPathArgs, pin: bool) -> Result<()> {
        self.managed_config_available()?;
        let command = if pin {
            ManagedFolderCommand::Pin { path: args.path }
        } else {
            ManagedFolderCommand::Unpin { path: args.path }
        };
        self.managed_store()?.command(command, false)?;
        self.managed.report_stale = true;
        Ok(())
    }

    fn plan_managed(&mut self, query: ManagedPlanQuery) -> Result<()> {
        self.poll_managed_mutation();
        self.managed.plan.poll();
        if self.managed.plan.pending() || self.managed.mutation.pending() {
            return Err(refusal(
                "Wait for the current managed-folder work to finish.",
            ));
        }
        let store = self.managed_store()?;
        self.managed.plan = Work::start("quickthorn-managed-plan", move || {
            Ok(Review::new(store.query_plan(query, None)?))
        })?;
        Ok(())
    }

    fn apply_managed(&mut self, args: ManagedConfirmArgs) -> Result<()> {
        self.poll_managed_mutation();
        if self.managed.mutation.pending() {
            return Err(refusal(
                "Wait for the current managed-folder work to finish.",
            ));
        }
        self.managed.plan.poll();
        let Work::Ready(review) = &self.managed.plan else {
            return Err(review_required());
        };
        if !review.shown || review.plan.integrity.as_deref() != Some(&args.plan_id) {
            return Err(review_required());
        }
        if review.quarantine_count == 0 {
            return Err(refusal("The reviewed plan has no folders to set aside."));
        }
        let store = self.managed_store()?;
        let engine = self.engine().cloned().ok_or(CoreError::NoEngine)?;
        let plan = review.plan.clone();
        self.managed.mutation = Work::start("quickthorn-managed-apply", move || {
            let report = store.apply_in_workspace(plan, engine)?;
            Ok(summarize_apply(report))
        })?;
        self.managed.plan = Work::Idle;
        Ok(())
    }

    fn restore_managed(&mut self, command: ManagedRestoreCommand) -> Result<()> {
        self.poll_managed_mutation();
        if self.managed.mutation.pending() {
            return Err(refusal(
                "Wait for the current managed-folder work to finish.",
            ));
        }
        let store = self.managed_store()?;
        let engine = self.engine().cloned().ok_or(CoreError::NoEngine)?;
        self.managed.mutation = Work::start("quickthorn-managed-restore", move || {
            let (job, report) = store.restore_in_workspace(&command, &engine)?;
            Ok(ManagedMutation::Restored { job, report })
        })?;
        Ok(())
    }

    fn poll_managed_mutation(&mut self) {
        if self.managed.mutation.poll() {
            self.managed.report_stale = true;
            self.managed.quarantine_dirty = true;
        }
    }

    fn managed_config_available(&mut self) -> Result<()> {
        self.poll_managed_mutation();
        if self.managed.mutation.pending() {
            return Err(refusal(
                "Finish or cancel the managed-folder job in Operations and try again.",
            ));
        }
        Ok(())
    }

    pub(crate) fn managed_report_window(
        &mut self,
        group: Option<ManagedFolderGroup>,
        view: Option<&quickthorn_api::ManagedReportView>,
        offset: usize,
        limit: usize,
        refresh: bool,
    ) -> Result<ManagedReportWindow> {
        self.poll_managed_mutation();
        self.managed.report.poll();
        let cursor = self
            .engine()
            .map_or(0, |engine| engine.terminal_sequence_cursor());
        self.managed.report_stale |= cursor != self.managed.queue_cursor;
        if !self.managed.report.pending()
            && (refresh || self.managed.report_stale || matches!(self.managed.report, Work::Idle))
        {
            let store = self.managed_store()?;
            self.managed.report =
                Work::start("quickthorn-managed-report", move || Ok(store.inventory()?))?;
            self.managed.queue_cursor = cursor;
            self.managed.report_stale = false;
        }
        match &self.managed.report {
            Work::Ready(inventory) => Ok(inventory.window(group, view, offset, limit)),
            Work::Failed(error) => Err(CoreError::Managed {
                reason: error.reason.clone(),
                setting: error.target.clone(),
                fix: error.action.clone(),
            }),
            _ => Ok(pending_report(offset)),
        }
    }

    pub(crate) fn managed_plan_window(&mut self, offset: usize, limit: usize) -> ManagedPlanWindow {
        self.managed.plan.poll();
        match &mut self.managed.plan {
            Work::Idle => ManagedPlanWindow::Idle,
            Work::Pending(_) => ManagedPlanWindow::Pending,
            Work::Ready(plan) => plan.window(offset, limit),
            Work::Failed(error) => ManagedPlanWindow::Failed {
                error: error.clone(),
            },
        }
    }

    pub(crate) fn managed_mutation(&mut self) -> ManagedMutation {
        self.poll_managed_mutation();
        match &self.managed.mutation {
            Work::Idle => ManagedMutation::Idle,
            Work::Pending(_) => ManagedMutation::Pending,
            Work::Ready(result) => result.clone(),
            Work::Failed(error) => ManagedMutation::Failed {
                error: error.clone(),
            },
        }
    }

    pub(crate) fn managed_quarantine_window(
        &mut self,
        offset: usize,
        limit: usize,
        refresh: bool,
    ) -> Result<ManagedQuarantineWindow> {
        self.poll_managed_mutation();
        self.managed.quarantine.poll();
        let cursor = self
            .engine()
            .map_or(0, |engine| engine.terminal_sequence_cursor());
        self.managed.quarantine_dirty |= cursor != self.managed.quarantine_cursor;
        if !self.managed.quarantine.pending()
            && (refresh
                || self.managed.quarantine_dirty
                || matches!(self.managed.quarantine, Work::Idle))
        {
            let store = self.managed_store()?;
            let engine = self.engine().cloned();
            self.managed.quarantine = Work::start("quickthorn-managed-quarantine", move || {
                Ok(store.quarantine_inventory(engine.as_deref())?)
            })?;
            self.managed.quarantine_cursor = cursor;
            self.managed.quarantine_dirty = false;
        }
        match &self.managed.quarantine {
            Work::Ready(inventory) => Ok(inventory.window(offset, limit)),
            Work::Failed(error) => Err(managed_error(error)),
            _ => Ok(ManagedQuarantineWindow {
                pending: true,
                total: 0,
                offset,
                rows: Vec::new(),
                issues: Vec::new(),
            }),
        }
    }

    pub(crate) fn managed_settings(&mut self) -> Result<ManagedSettingsSnapshot> {
        self.managed_config_available()?;
        let local_folder = self
            .column(self.active_side())
            .active()
            .file()
            .ok()
            .and_then(|tab| {
                let path = tab.path();
                let (provider, relative) = self.mounts.resolve(path).ok()?;
                if provider.kind() != ProviderKind::Local
                    || classify_listing_budget(
                        provider.kind(),
                        path,
                        &self.cached_drive_locations(),
                    ) == ListingBudgetClass::Network
                {
                    return None;
                }
                let native = provider.to_os_path(&relative).ok()?;
                // Require a native path in the local namespace. Windows UNC
                // mounts have native paths too, but do not use that namespace.
                VPath::from_os_path(&native).ok().map(|_| native)
            });
        Ok(self
            .managed_store()?
            .settings_snapshot(local_folder.as_deref())?)
    }

    pub(crate) fn managed_last_report(&self) -> Result<Option<ManagedLastReport>> {
        Ok(self.managed_store()?.last_report()?)
    }

    pub(crate) fn set_managed_schedule(&mut self, enabled: bool) -> Result<ManagedScheduleState> {
        self.managed_config_available()?;
        Ok(self.managed_store()?.set_schedule(enabled)?)
    }

    pub(crate) fn edit_managed_settings(
        &mut self,
        edit: ManagedConfigEdit,
        dry_run: bool,
    ) -> Result<ManagedConfigChange> {
        self.managed_config_available()?;
        let change = self.managed_store()?.edit_config(edit, dry_run)?;
        if !dry_run {
            self.managed.report_stale = true;
            self.managed.quarantine_dirty = true;
            self.managed.preview_edit = None;
        }
        Ok(change)
    }

    pub(crate) fn preview_managed_location(
        &mut self,
        draft: ManagedLocationDraft,
        offset: usize,
        limit: usize,
        refresh: bool,
    ) -> Result<ManagedReportWindow> {
        self.preview_managed_settings(
            ManagedConfigEdit::AddLocation { draft },
            offset,
            limit,
            refresh,
        )
    }

    pub(crate) fn preview_managed_retention(
        &mut self,
        edit: ManagedConfigEdit,
        offset: usize,
        limit: usize,
        refresh: bool,
    ) -> Result<ManagedReportWindow> {
        if !edit.affects_retention() {
            return Err(refusal("Choose a keep-time setting for this preview."));
        }
        self.preview_managed_settings(edit, offset, limit, refresh)
    }

    fn preview_managed_settings(
        &mut self,
        edit: ManagedConfigEdit,
        offset: usize,
        limit: usize,
        refresh: bool,
    ) -> Result<ManagedReportWindow> {
        if refresh {
            self.managed.preview_edit = None;
        }
        self.managed.preview.poll();
        let cursor = self
            .engine()
            .map_or(0, |engine| engine.terminal_sequence_cursor());
        if !self.managed.preview.pending()
            && (self.managed.preview_edit.as_ref() != Some(&edit)
                || self.managed.preview_cursor != cursor)
        {
            let store = self.managed_store()?;
            let proposed = edit.clone();
            self.managed.preview = Work::start("quickthorn-managed-preview", move || {
                Ok(store.preview_settings(proposed)?)
            })?;
            self.managed.preview_edit = Some(edit);
            self.managed.preview_cursor = cursor;
        }
        match &self.managed.preview {
            Work::Ready(inventory) => Ok(inventory.window(None, None, offset, limit)),
            Work::Failed(error) => Err(managed_error(error)),
            _ => Ok(pending_report(offset)),
        }
    }

    pub fn active_pane_local_os_path(&self) -> Option<PathBuf> {
        let path = self.active_tab_path().ok()?;
        self.vfs_provider().to_os_path(&path).ok()
    }

    /// Clone the managed store handle so callers can run blocking scans/intakes
    /// outside the workspace mutex lock.
    pub fn managed_store_handle(&self) -> Result<ManagedStore> {
        self.managed_store()
    }

    /// Clone the attached operations engine so callers can run blocking intake
    /// batches outside the workspace mutex lock while keeping queue queries live.
    pub fn managed_engine_handle(&self) -> Result<std::sync::Arc<quickthorn_ops::Engine>> {
        self.engine().cloned().ok_or(CoreError::NoEngine)
    }

    /// Mark the cached managed folder report stale after an out-of-lock intake.
    pub fn mark_managed_report_stale(&mut self) {
        self.managed.report_stale = true;
    }

    pub(crate) fn managed_scan(
        &self,
        request: &quickthorn_api::ManagedScanRequest,
    ) -> Result<quickthorn_api::ManagedScanReport> {
        let store = self.managed_store()?;
        let cancel = std::sync::atomic::AtomicBool::new(false);
        store.scan(request, &cancel).map_err(CoreError::from)
    }

    pub(crate) fn managed_intake(
        &mut self,
        items: Vec<quickthorn_api::ManagedIntakeChoice>,
        dry_run: bool,
    ) -> Result<quickthorn_api::ManagedIntakeReport> {
        let store = self.managed_store()?;
        let plan = store.build_intake_plan(items)?;
        let engine = self.engine().cloned().ok_or(CoreError::NoEngine)?;
        let report = store.intake_in_workspace(plan, engine, dry_run)?;
        if !dry_run {
            self.managed.report_stale = true;
        }
        Ok(report)
    }

    pub(crate) fn managed_wiring(
        &self,
        request: &quickthorn_api::ManagedWiringRequest,
    ) -> Result<quickthorn_api::ManagedWiringReport> {
        let store = self.managed_store()?;
        store
            .wiring(request, &crate::managed::WiringStores::from_env())
            .map_err(CoreError::from)
    }

    pub(crate) fn managed_shell_hook(
        &self,
        shell: quickthorn_api::ManagedShellHookShell,
        action: quickthorn_api::ManagedShellHookAction,
        profile: Option<&str>,
        dry_run: bool,
    ) -> Result<quickthorn_api::ManagedShellHookReport> {
        let store = self.managed_store()?;
        store
            .shell_hook(shell, action, profile.map(Path::new), dry_run)
            .map_err(CoreError::from)
    }
}

fn summarize_apply(report: ManagedApplyReport) -> ManagedMutation {
    let (mut quarantined_count, mut skipped_count, mut latest_receipt) = (0, 0, None);
    let mut skips = Vec::new();
    for folder in report.folders {
        match &folder.outcome {
            ManagedApplyOutcome::Quarantined { receipt, .. } => {
                quarantined_count += 1;
                latest_receipt = Some(PathBuf::from(receipt));
            }
            ManagedApplyOutcome::Skipped { .. } => {
                skipped_count += 1;
                if skips.len() < MANAGED_WINDOW_LIMIT {
                    skips.push(folder);
                }
            }
            ManagedApplyOutcome::Failed { .. } => {}
        }
    }
    ManagedMutation::Applied {
        quarantined_count,
        quarantined_bytes: report.quarantined_bytes,
        skipped_count,
        skips,
        not_attempted: report.not_attempted,
        stop_reason: report.stop_reason,
        latest_receipt,
    }
}

fn refusal(reason: impl Into<String>) -> CoreError {
    CoreError::Managed {
        reason: reason.into(),
        setting: None,
        fix: None,
    }
}

fn managed_error(error: &ApiError) -> CoreError {
    CoreError::Managed {
        reason: error.reason.clone(),
        setting: error.target.clone(),
        fix: error.action.clone(),
    }
}

fn pending_report(offset: usize) -> ManagedReportWindow {
    ManagedReportWindow {
        summary: None,
        pending: true,
        total: 0,
        offset,
        counts: Default::default(),
        rows: Vec::new(),
        issues: Vec::new(),
    }
}

fn review_required() -> CoreError {
    refusal("Open and review the current cleanup plan before confirming.")
}
