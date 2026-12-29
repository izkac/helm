use std::collections::BTreeSet;
use std::path::Path;

use quickthorn_api::{
    ManagedLocationKind, ManagedSettingSource, ManagedSettingValue, ManagedSettingsSnapshot,
};
use serde_json::{json, Value};

use super::config::{BUILTIN, DEFAULT_MAX_DAYS, LOCAL, PORTABLE};
use super::{ConfigView, ManagedError, ManagedStore};

impl ManagedStore {
    pub(crate) fn settings_snapshot(
        &self,
        local_folder: Option<&Path>,
    ) -> Result<ManagedSettingsSnapshot, ManagedError> {
        let ConfigView {
            documents,
            effective,
        } = self.config()?;
        let user = ManagedSettingSource::User {
            path: self.dir.join(PORTABLE),
        };
        let machine = ManagedSettingSource::Machine {
            path: self.dir.join(LOCAL),
        };
        let default = ManagedSettingSource::Default;
        let mut values = Vec::new();
        let mut add = |key: String,
                       description_id: &str,
                       value,
                       default_value,
                       source: &ManagedSettingSource,
                       has_location_override| {
            values.push(ManagedSettingValue {
                key,
                description_id: description_id.into(),
                value,
                default_value,
                source: source.clone(),
                has_location_override,
            });
        };
        let user_value = |is_set| if is_set { &user } else { &default };
        let machine_value = |is_set| if is_set { &machine } else { &default };
        let configured_kinds: BTreeSet<_> = documents
            .portable
            .kind
            .iter()
            .map(|kind| kind.id.as_str())
            .collect();
        add(
            "policy.max_retain_days".into(),
            "policy.max_retain_days",
            json!(effective.max_retain_days),
            Some(json!(DEFAULT_MAX_DAYS)),
            user_value(effective.max_retain_days != DEFAULT_MAX_DAYS),
            None,
        );
        add(
            "policy.never_touch".into(),
            "policy.never_touch",
            json!(documents.portable.policy.never_touch),
            Some(json!([])),
            user_value(!documents.portable.policy.never_touch.is_empty()),
            None,
        );
        add(
            "local.policy.never_touch".into(),
            "policy.never_touch",
            json!(documents.local.policy.never_touch),
            Some(json!([])),
            machine_value(!documents.local.policy.never_touch.is_empty()),
            None,
        );
        add(
            "profiles".into(),
            "profiles",
            json!(effective.profiles),
            Some(json!([])),
            user_value(!effective.profiles.is_empty()),
            None,
        );
        for (key, value) in [
            ("sessions.root", &effective.sessions.root),
            ("sessions.caches", &effective.sessions.caches),
            ("sessions.scratch", &effective.sessions.scratch),
        ] {
            add(
                key.into(),
                key,
                json!(value),
                Some(Value::Null),
                user_value(value.is_some()),
                None,
            );
        }
        add(
            "sessions.auto_env".into(),
            "sessions.auto_env",
            json!(effective.sessions.auto_env),
            Some(json!(false)),
            user_value(effective.sessions.auto_env),
            None,
        );
        for root in &effective.roots {
            let type_keep = root
                .kind
                .as_ref()
                .and_then(|kind| effective.kinds.get(kind).copied())
                .flatten();
            add(
                format!("root.{}.id", root.id),
                "root.id",
                json!(root.id),
                None,
                &user,
                None,
            );
            add(
                format!("root.{}.mode", root.id),
                "root.mode",
                json!(root.mode),
                Some(json!(quickthorn_api::ManagedRootMode::Observe)),
                &user,
                None,
            );
            add(
                format!("root.{}.kind", root.id),
                "root.<id>.kind",
                json!(root.kind),
                Some(Value::Null),
                user_value(root.kind.is_some()),
                None,
            );
            add(
                format!("root.{}.kinds", root.id),
                "root.<id>.kinds",
                json!(root.kinds),
                Some(Value::Null),
                user_value(root.kinds.is_some()),
                None,
            );
            let saved_layout = documents
                .portable
                .root
                .iter()
                .find(|entry| entry.id == root.id)
                .and_then(|entry| entry.layout);
            add(
                format!("root.{}.layout", root.id),
                "root.<id>.layout",
                json!(root.layout),
                Some(json!(quickthorn_api::ManagedRootLayout::Flat)),
                user_value(saved_layout.is_some()),
                None,
            );
            add(
                format!("root.{}.retain_days", root.id),
                "root.<id>.retain_days",
                json!(root.retain_days.or(type_keep)),
                Some(json!(type_keep)),
                user_value(
                    root.retain_days.is_some()
                        || root
                            .kind
                            .as_deref()
                            .is_some_and(|kind| configured_kinds.contains(kind)),
                ),
                Some(root.retain_days.is_some()),
            );
            add(
                format!("root.{}.quarantine_days", root.id),
                "root.<id>.quarantine_days",
                json!(root.quarantine_days),
                Some(Value::Null),
                user_value(root.quarantine_days.is_some()),
                None,
            );
            add(
                format!("root.{}.auto_quarantine", root.id),
                "root.<id>.auto_quarantine",
                json!(root.auto_quarantine.unwrap_or(false)),
                Some(json!(false)),
                user_value(root.auto_quarantine.is_some()),
                None,
            );
            add(
                format!("root.{}.auto_purge", root.id),
                "root.<id>.auto_purge",
                json!(root.auto_purge.unwrap_or(false)),
                Some(json!(false)),
                user_value(root.auto_purge.is_some()),
                None,
            );
            add(
                format!("root.{}.low_free_space_bytes", root.id),
                "root.<id>.low_free_space_bytes",
                json!(root.low_free_space_bytes),
                Some(Value::Null),
                user_value(root.low_free_space_bytes.is_some()),
                None,
            );
            add(
                format!("paths.{}", root.id),
                "paths.<id>",
                json!(root.path),
                Some(Value::Null),
                machine_value(root.path.is_some()),
                None,
            );
        }
        for (id, days) in &effective.kinds {
            let default_value = BUILTIN
                .iter()
                .find(|(kind, _)| id == kind)
                .map(|(_, days)| json!(days));
            let policy = effective.kind_policies.get(id).copied().unwrap_or_default();
            let saved_kind = documents.portable.kind.iter().find(|kind| kind.id == *id);
            let retain_overridden = saved_kind.is_some_and(|kind| {
                kind.retain_days != BUILTIN.iter().find(|(b, _)| b == id).and_then(|(_, d)| *d)
            });
            add(
                format!("kind.{id}.retain_days"),
                "kind.retain_days",
                json!(days),
                default_value,
                user_value(
                    retain_overridden
                        || (saved_kind.is_some() && !BUILTIN.iter().any(|(b, _)| b == id)),
                ),
                None,
            );
            add(
                format!("kind.{id}.auto_quarantine"),
                "kind.auto_quarantine",
                json!(policy.auto_quarantine.unwrap_or(false)),
                Some(json!(false)),
                user_value(policy.auto_quarantine.is_some()),
                None,
            );
            add(
                format!("kind.{id}.auto_purge"),
                "kind.auto_purge",
                json!(policy.auto_purge.unwrap_or(false)),
                Some(json!(false)),
                user_value(policy.auto_purge.is_some()),
                None,
            );
        }
        Ok(ManagedSettingsSnapshot {
            descriptions: super::describe::api_settings(),
            values,
            kinds: effective
                .kinds
                .iter()
                .map(|(id, retain_days)| {
                    let policy = effective.kind_policies.get(id).copied().unwrap_or_default();
                    let (label, example) = match id.as_str() {
                        "tmp" => ("Temporary", "Short-lived test and build output"),
                        "scratch" => ("Scratch", "Folders for experiments and drafts"),
                        "worktree" => ("Worktree", "Git working copies"),
                        "evidence" => ("Evidence", "Test results and diagnostics"),
                        "cache" => ("Cache", "Reusable downloads or build output"),
                        _ => (id.as_str(), "A folder type you added"),
                    };
                    ManagedLocationKind {
                        id: id.clone(),
                        label: label.into(),
                        example: example.into(),
                        retain_days: *retain_days,
                        auto_quarantine: policy.auto_quarantine,
                        auto_purge: policy.auto_purge,
                    }
                })
                .collect(),
            tools: super::profiles::profile_info(effective, local_folder),
            schedule: self.schedule_state(),
        })
    }
}
