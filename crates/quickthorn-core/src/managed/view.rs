use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::DateTime;
use quickthorn_api::{
    ManagedCheck, ManagedCheckStatus, ManagedConfigEdit, ManagedFolderGroup, ManagedLeaseState,
    ManagedQuarantineRow, ManagedQuarantineWindow, ManagedReportRow, ManagedReportSort,
    ManagedReportSummary, ManagedReportView, ManagedReportWindow, ManagedSize, ManagedSizeSummary,
    ManagedVerdict, MANAGED_WINDOW_LIMIT,
};
use quickthorn_platform::process_probe::{OsProcessProbe, ProcessProbe};
use quickthorn_vfs::{LocalProvider, VPath};

use super::config::{invalid, Config, Documents, EffectiveRoot, PORTABLE};
use super::plan::allows_quarantine;
use super::plan_file::{canonicalize, check_git, decide_from_report, probe_facts, walk_candidate};
use super::quarantine_store::QUARANTINE_DIRECTORY;
use super::report::{Inspection, SIZE_BUDGET};
use super::{capture_folder_identity, now, ConfigView, ManagedError, ManagedStore};

pub(crate) struct ManagedInventory {
    groups: BTreeMap<ManagedFolderGroup, Vec<ManagedReportRow>>,
    issues: Vec<String>,
}

#[derive(Clone, Copy)]
enum ScanScope<'a> {
    All,
    Location(&'a str),
    ChangedRetention(&'a Config),
}

fn keep_rule(config: &Config, root: &EffectiveRoot, kind: &str) -> Option<(u32, u32)> {
    config
        .keep_days(Some(root), kind)
        .flatten()
        .map(|days| (days, config.max_retain_days))
}

pub(crate) struct QuarantineInventory {
    rows: Vec<ManagedQuarantineRow>,
    issues: Vec<String>,
}

impl QuarantineInventory {
    pub(crate) fn window(&self, offset: usize, limit: usize) -> ManagedQuarantineWindow {
        ManagedQuarantineWindow {
            pending: false,
            total: self.rows.len(),
            offset,
            rows: self
                .rows
                .iter()
                .skip(offset)
                .take(limit.min(MANAGED_WINDOW_LIMIT))
                .cloned()
                .collect(),
            issues: self.issues.clone(),
        }
    }
}

fn measured(row: &ManagedReportRow) -> Option<u64> {
    match row.folder.size {
        ManagedSize::Known { bytes } => Some(bytes),
        ManagedSize::Pending => None,
    }
}

fn summarize<'a>(rows: impl Iterator<Item = &'a ManagedReportRow>) -> ManagedSizeSummary {
    let mut result = ManagedSizeSummary::default();
    let mut top = [0; 3];
    for row in rows {
        if let Some(bytes) = measured(row) {
            result.bytes = result.bytes.saturating_add(bytes);
            if bytes > top[0] {
                top[0] = bytes;
                top.sort_unstable();
            }
        } else {
            result.unknown += 1;
        }
    }
    result.largest = top[2];
    result.largest_three = top.into_iter().fold(0, u64::saturating_add);
    result
}

fn compare_known<T: Ord>(a: Option<T>, b: Option<T>, descending: bool) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) if descending => b.cmp(&a),
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn compare_rows(a: &ManagedReportRow, b: &ManagedReportRow, view: &ManagedReportView) -> Ordering {
    let (left, right) = (&a.folder, &b.folder);
    match view.sort {
        ManagedReportSort::Name => compare_known(
            Path::new(&left.path).file_name(),
            Path::new(&right.path).file_name(),
            view.descending,
        ),
        ManagedReportSort::Size => compare_known(measured(a), measured(b), view.descending),
        ManagedReportSort::Age => {
            compare_known(left.age_seconds, right.age_seconds, view.descending)
        }
    }
    .then_with(|| left.path.cmp(&right.path))
    .then_with(|| a.root.cmp(&b.root))
}

/// Partition at the page boundaries so only the returned rows need a full sort.
fn sorted_page(
    matching: &mut [&ManagedReportRow],
    offset: usize,
    limit: usize,
    view: &ManagedReportView,
) -> Vec<ManagedReportRow> {
    if offset >= matching.len() || limit == 0 {
        return Vec::new();
    }
    let order = |a: &&ManagedReportRow, b: &&ManagedReportRow| compare_rows(a, b, view);
    if offset > 0 {
        matching.select_nth_unstable_by(offset, order);
    }
    let page = &mut matching[offset..];
    let page = if page.len() > limit {
        page.select_nth_unstable_by(limit, order).0
    } else {
        page
    };
    page.sort_unstable_by(order);
    page.iter().copied().cloned().collect()
}

impl ManagedInventory {
    pub(crate) fn window(
        &self,
        group: Option<ManagedFolderGroup>,
        view: Option<&ManagedReportView>,
        offset: usize,
        limit: usize,
    ) -> ManagedReportWindow {
        let limit = limit.min(MANAGED_WINDOW_LIMIT);
        let groups = self
            .groups
            .iter()
            .filter(|(key, _)| group.is_none_or(|group| group == **key))
            .map(|(_, rows)| rows);
        let (total, rows, summary) = if let Some(view) = view {
            let filter = view.filter.trim().to_lowercase();
            let mut matching: Vec<_> = groups
                .flatten()
                .filter(|row| filter.is_empty() || row.folder.path.to_lowercase().contains(&filter))
                .collect();
            let summary = ManagedReportSummary {
                matching: summarize(matching.iter().copied()),
                reclaimable: summarize(
                    self.groups
                        .get(&ManagedFolderGroup::Reclaimable)
                        .into_iter()
                        .flatten(),
                ),
            };
            let rows = sorted_page(&mut matching, offset, limit, view);
            (matching.len(), rows, Some(summary))
        } else {
            let total = groups.clone().map(Vec::len).sum();
            let rows = groups.flatten().skip(offset).take(limit).cloned().collect();
            (total, rows, None)
        };
        ManagedReportWindow {
            summary,
            pending: false,
            total,
            offset,
            counts: self
                .groups
                .iter()
                .map(|(key, group)| (*key, group.len()))
                .collect(),
            rows,
            issues: self.issues.clone(),
        }
    }
}

impl ManagedStore {
    pub(crate) fn inventory(&self) -> Result<ManagedInventory, ManagedError> {
        let ConfigView {
            documents,
            effective,
        } = self.config()?;
        Ok(self.scan_inventory(&documents, &effective, ScanScope::All))
    }

    pub(crate) fn preview_settings(
        &self,
        edit: ManagedConfigEdit,
    ) -> Result<ManagedInventory, ManagedError> {
        let location = match &edit {
            ManagedConfigEdit::AddLocation { draft } => Some(draft.id.clone()),
            _ if edit.affects_retention() => None,
            _ => {
                return Err(invalid(
                    &self.dir.join(PORTABLE),
                    "preview",
                    "this edit has no retention preview",
                    "choose a keep time or use the settings dry run",
                ))
            }
        };
        let ConfigView {
            mut documents,
            effective,
        } = self.config()?;
        documents.edit(&self.dir, &effective, edit)?;
        let proposed = documents.validate(&self.dir)?;
        let scope = location
            .as_deref()
            .map_or(ScanScope::ChangedRetention(&effective), ScanScope::Location);
        Ok(self.scan_inventory(&documents, &proposed, scope))
    }

    pub(crate) fn open_path(&self, path: &Path) -> Result<PathBuf, ManagedError> {
        let config = self.config()?.effective;
        let file = self.dir.join(PORTABLE);
        let path = super::actions::child_folder(path, &config, &file)?;
        if path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(QUARANTINE_DIRECTORY))
        {
            return Err(invalid(
                &file,
                "path",
                "this is the quarantine directory",
                "choose a folder in the managed report",
            ));
        }
        Ok(path)
    }

    pub(crate) fn quarantine_inventory(
        &self,
        engine: Option<&quickthorn_ops::Engine>,
    ) -> Result<QuarantineInventory, ManagedError> {
        use super::quarantine_actions::{RecordedFolder, RECEIPT_EXTENSION};
        let config = self.config()?.effective;
        let config_dir = canonicalize(&self.dir).unwrap_or_else(|_| self.dir.clone());
        let mut window = QuarantineInventory {
            rows: Vec::new(),
            issues: Vec::new(),
        };
        if let Some(engine) = engine {
            if let Err(error) = self.retry_receipt_metadata_cleanup(engine) {
                window.issues.push(error.to_string());
            }
        }
        let mut budget = super::plan_file::WALK_ENTRY_BUDGET;
        let mut retire_remaining = MANAGED_WINDOW_LIMIT;
        for root in config.roots.iter().filter_map(|root| root.path.as_deref()) {
            match super::quarantine_purge::list_receipts(root, &mut budget, RECEIPT_EXTENSION) {
                Ok(receipts) => {
                    for path in receipts {
                        let row =
                            RecordedFolder::open(&path, &config, &config_dir).and_then(|folder| {
                                folder.actionable_path().map(|source| (folder, source))
                            });
                        match row {
                            Ok((folder, Some(source))) if source == folder.folder => {
                                window.rows.push(ManagedQuarantineRow {
                                    receipt: path,
                                    original: folder.receipt.original,
                                    quarantined_at: folder.receipt.quarantined_at,
                                    bytes: folder.receipt.bytes,
                                });
                            }
                            Ok((folder, None)) if retire_remaining > 0 => {
                                if let Some(engine) = engine {
                                    if folder.restore_undo_is_obsolete(engine).unwrap_or(false) {
                                        retire_remaining -= 1;
                                        if let Err(error) =
                                            self.retire_restored_receipt(&path, engine)
                                        {
                                            if window.issues.len() < MANAGED_WINDOW_LIMIT {
                                                window.issues.push(error.to_string());
                                            }
                                        }
                                    }
                                }
                            }
                            Err(error) if window.issues.len() < MANAGED_WINDOW_LIMIT => {
                                window.issues.push(format!("{}: {error}", path.display()));
                            }
                            _ => {}
                        }
                    }
                }
                Err(error) if window.issues.len() < MANAGED_WINDOW_LIMIT => {
                    window.issues.push(format!("{}: {error}", root.display()));
                }
                Err(_) => {}
            }
        }
        Ok(window)
    }

    fn scan_inventory(
        &self,
        documents: &Documents,
        config: &Config,
        scope: ScanScope<'_>,
    ) -> ManagedInventory {
        let mut inventory = ManagedInventory {
            groups: BTreeMap::new(),
            issues: Vec::new(),
        };
        let now = now();
        let mut budget = SIZE_BUDGET;
        let mut processes = None;
        for root in &config.roots {
            let prior = match scope {
                ScanScope::Location(id) if root.id != id => continue,
                ScanScope::ChangedRetention(before) => {
                    let Some(old_root) =
                        before.roots.iter().find(|old_root| old_root.id == root.id)
                    else {
                        continue;
                    };
                    if !config.kinds.keys().any(|kind| {
                        keep_rule(before, old_root, kind) != keep_rule(config, root, kind)
                    }) {
                        continue;
                    }
                    Some((before, old_root))
                }
                _ => None,
            };
            let provider = LocalProvider::new(root.path.clone().unwrap_or_default());
            let inspection = Inspection {
                provider: &provider,
                documents,
                config,
                root: Some(root),
                now,
            };
            let root_report = inspection.scan_root(
                &VPath::root(),
                root,
                &mut budget,
                |path, mut folder, notes| {
                    if let Some((before, old_root)) = prior {
                        if !folder.pins.is_empty() {
                            return;
                        }
                        let old_date = folder.kind.as_deref().zip(notes.retention).and_then(
                            |(kind, dates)| {
                                let (days, max_days) = keep_rule(before, old_root, kind)?;
                                dates
                                    .resolve(days, max_days)
                                    .map(|(date, _)| date.to_rfc3339())
                            },
                        );
                        if old_date == folder.retain_until {
                            return;
                        }
                    }
                    let expired = folder
                        .retain_until
                        .as_deref()
                        .and_then(|date| DateTime::parse_from_rfc3339(date).ok())
                        .is_some_and(|date| date < now);
                    let candidate = expired && allows_quarantine(config, folder.kind.as_deref());
                    let identity_available = !candidate || capture_folder_identity(path).is_some();
                    let decision = decide_from_report(
                        &inspection,
                        path,
                        &folder,
                        notes,
                        identity_available,
                        || {
                            let processes = processes
                                .get_or_insert_with(|| {
                                    OsProcessProbe
                                        .snapshot()
                                        .map(Arc::new)
                                        .map_err(|error| error.to_string())
                                })
                                .clone();
                            let walk = walk_candidate(path);
                            let git = check_git(path, &walk);
                            probe_facts(walk, processes, git)
                        },
                    );
                    let group = match folder.kind.as_deref() {
                        Some("worktree") => ManagedFolderGroup::Worktrees,
                        Some("cache") => ManagedFolderGroup::Caches,
                        _ if decision.verdict == ManagedVerdict::Quarantine => {
                            ManagedFolderGroup::Reclaimable
                        }
                        _ if decision.checks.get(&ManagedCheck::InUse)
                            == Some(&ManagedCheckStatus::Failed) =>
                        {
                            ManagedFolderGroup::Active
                        }
                        _ if folder.state != ManagedLeaseState::Bound
                            || !folder.pins.is_empty()
                            || decision.checks.get(&ManagedCheck::NeverTouch)
                                == Some(&ManagedCheckStatus::Failed)
                            || candidate =>
                        {
                            ManagedFolderGroup::Blocked
                        }
                        _ => ManagedFolderGroup::Active,
                    };
                    folder.reasons = decision.reasons;
                    if let Some(bytes) = decision.bytes {
                        folder.size = ManagedSize::Known { bytes };
                    }
                    inventory
                        .groups
                        .entry(group)
                        .or_default()
                        .push(ManagedReportRow {
                            root: root.id.clone(),
                            group,
                            folder,
                        });
                },
            );
            inventory.issues.extend(
                root_report
                    .reasons
                    .into_iter()
                    .map(|reason| format!("{}: {reason}", root.id)),
            );
        }
        if !matches!(scope, ScanScope::ChangedRetention(_)) {
            let root_id = match scope {
                ScanScope::Location(id) => Some(id),
                _ => None,
            };
            let config_dir = canonicalize(&self.dir).unwrap_or_else(|_| self.dir.clone());
            inventory.issues.extend(
                super::quarantine_recovery::inspect_pending(config, &config_dir, root_id)
                    .into_iter()
                    .filter_map(|entry| {
                        entry
                            .reason
                            .map(|reason| format!("{}: {reason}", entry.root))
                    }),
            );
        }
        inventory.issues.truncate(MANAGED_WINDOW_LIMIT);
        inventory
    }
}

#[cfg(test)]
mod report_tests {
    use super::*;

    #[test]
    fn comparison_keeps_unknowns_last_and_unfiltered_totals_independent() {
        let group = ManagedFolderGroup::Reclaimable;
        let row = |name: &str, bytes: Option<u64>, age: Option<u64>| ManagedReportRow {
            group,
            root: "root".into(),
            folder: serde_json::from_value(serde_json::json!({
                "path": name,
                "size": bytes.map_or(ManagedSize::Pending, |bytes| ManagedSize::Known { bytes }),
                "state": "bound", "ageSeconds": age, "pins": [], "reasons": []
            }))
            .unwrap(),
        };
        let inventory = ManagedInventory {
            groups: BTreeMap::from([(
                group,
                vec![
                    row("missing", None, None),
                    row("data-b", Some(5), Some(6)),
                    row("data-a", Some(5), Some(8)),
                    row("empty", Some(0), Some(0)),
                ],
            )]),
            issues: Vec::new(),
        };
        let page = |sort, descending, filter: &str, offset| {
            let view = ManagedReportView {
                sort,
                descending,
                filter: filter.into(),
            };
            inventory.window(Some(group), Some(&view), offset, 1)
        };
        for sort in [ManagedReportSort::Age, ManagedReportSort::Size] {
            for descending in [true, false] {
                assert_eq!(page(sort, descending, "", 3).rows[0].folder.path, "missing");
            }
            assert_eq!(page(sort, true, "", 0).rows[0].folder.path, "data-a");
            assert_eq!(page(sort, false, "", 0).rows[0].folder.path, "empty");
        }
        let filtered = page(ManagedReportSort::Size, true, "DATA-B", 0);
        let summary = filtered.summary.unwrap();
        assert_eq!(summary.matching.bytes, 5);
        assert_eq!(summary.matching.unknown, 0);
        assert_eq!(summary.reclaimable.bytes, 10);
        assert_eq!(summary.reclaimable.unknown, 1);
        assert_eq!(filtered.counts[&group], 4);
        assert!(page(ManagedReportSort::Size, true, "", usize::MAX)
            .rows
            .is_empty());
    }
}
