//! Shared selected-document planning and one locked import publication.
use super::FavoriteStore;
use crate::favorites_interchange::ClassifiedFavoritesSource;
use crate::{FavoriteError, FavoriteSnapshot};
use quickthorn_api::{
    FavoriteGroup, FavoritePlace, FavoriteRecord, FavoritesImportBound as Bound,
    FavoritesImportOptionField, FavoritesInterchangeError as Error, FavoritesInterchangeOperation,
    FAVORITES_IMPORT_MAX_CANDIDATES,
};
use std::collections::{HashMap, HashSet};

pub(crate) struct ImportAppend {
    pub snapshot: FavoriteSnapshot,
    pub favorite_ids: Vec<String>,
    pub group_ids: Vec<String>,
}

pub(crate) struct SelectionLimit {
    pub bound: Bound,
    pub limit: u64,
    pub excess: u64,
}

/// Preview and apply use the same group ordering, record shape and serializer.
pub(crate) fn selection_limits(
    snapshot: &FavoriteSnapshot,
    source: &ClassifiedFavoritesSource,
    selected: &[usize],
) -> Result<Vec<SelectionLimit>, Error> {
    let mut sequence = 0u64;
    let appended = build_append(snapshot, source, selected, |used| loop {
        let id = format!("c{sequence:016x}");
        sequence += 1;
        if !used.contains(&id) {
            break id;
        }
    })?;
    document_limits(&appended.snapshot)
}

fn build_append(
    before: &FavoriteSnapshot,
    source: &ClassifiedFavoritesSource,
    selected: &[usize],
    mut next_id: impl FnMut(&HashSet<String>) -> String,
) -> Result<ImportAppend, Error> {
    if selected.len() > FAVORITES_IMPORT_MAX_CANDIDATES {
        return Err(Error::InvalidOptions {
            field: FavoritesImportOptionField::Selection,
        });
    }
    let mut snapshot = before.clone();
    let mut ids: HashSet<_> = before
        .entries()
        .iter()
        .map(|r| r.id.clone())
        .chain(before.groups().iter().map(|g| g.id.clone()))
        .collect();
    let mut groups: HashMap<_, _> = before
        .groups()
        .iter()
        .map(|g| (crate::alias_key(&g.name), g.id.clone()))
        .collect();
    let mut aliases: HashSet<_> = before
        .entries()
        .iter()
        .filter_map(|r| r.alias.as_deref())
        .map(crate::alias_key)
        .collect();
    let mut slots: HashSet<_> = before
        .entries()
        .iter()
        .filter_map(|r| r.quick_key)
        .collect();
    let mut needed = HashSet::new();
    for index in selected {
        let row = source
            .candidates
            .get(*index)
            .filter(|r| r.metadata().selectable)
            .ok_or(Error::InvalidOptions {
                field: FavoritesImportOptionField::Selection,
            })?
            .metadata();
        if let Some(group) = &row.group {
            needed.insert(crate::alias_key(group));
        }
    }
    let mut group_ids = Vec::new();
    // Classified portable sources retain declaration order; foreign sources retain
    // first appearance. Unselected-only groups never enter the store.
    for name in &source.groups {
        let key = crate::alias_key(name);
        if needed.contains(&key) && !groups.contains_key(&key) {
            let id = next_id(&ids);
            ids.insert(id.clone());
            groups.insert(key, id.clone());
            snapshot.group.push(FavoriteGroup {
                id: id.clone(),
                name: name.clone(),
            });
            group_ids.push(id);
        }
    }
    let mut favorite_ids = Vec::with_capacity(selected.len());
    for index in selected {
        let row = source.candidates[*index].metadata();
        if let Some(alias) = &row.alias {
            if crate::alias_token_reason(alias).is_some()
                || !aliases.insert(crate::alias_key(alias))
            {
                return Err(Error::StoreLoadFailed);
            }
        }
        if row
            .quick_key
            .is_some_and(|slot| !(1..=9).contains(&slot) || !slots.insert(slot))
        {
            return Err(Error::StoreLoadFailed);
        }
        let group_id = row
            .group
            .as_ref()
            .map(|name| {
                groups
                    .get(&crate::alias_key(name))
                    .cloned()
                    .ok_or(Error::StoreLoadFailed)
            })
            .transpose()?;
        let place = row
            .place
            .clone()
            .map(FavoritePlace::from)
            .ok_or(Error::StoreLoadFailed)?;
        let id = next_id(&ids);
        ids.insert(id.clone());
        snapshot.favorite.push(FavoriteRecord {
            id: id.clone(),
            name: row.label.clone(),
            place,
            group_id,
            alias: row.alias.clone(),
            quick_key: row.quick_key,
        });
        favorite_ids.push(id);
    }
    snapshot.version = snapshot.required_version();
    snapshot.revision = snapshot
        .revision
        .checked_add(1)
        .ok_or(Error::StoreLoadFailed)?;
    Ok(ImportAppend {
        snapshot,
        favorite_ids,
        group_ids,
    })
}

fn document_limits(snapshot: &FavoriteSnapshot) -> Result<Vec<SelectionLimit>, Error> {
    use crate::favorites::{MAX_FAVORITES, MAX_FAVORITES_FILE_BYTES, MAX_FAVORITE_GROUPS};
    let mut limits = Vec::new();
    for (bound, count, limit) in [
        (Bound::Favorites, snapshot.entries().len(), MAX_FAVORITES),
        (Bound::Groups, snapshot.groups().len(), MAX_FAVORITE_GROUPS),
    ] {
        if count > limit {
            limits.push(SelectionLimit {
                bound,
                limit: limit as u64,
                excess: (count - limit) as u64,
            });
        }
    }
    let body = toml::to_string_pretty(snapshot).map_err(|_| Error::StoreLoadFailed)?;
    if body.len() as u64 > MAX_FAVORITES_FILE_BYTES {
        limits.push(SelectionLimit {
            bound: Bound::StoreBytes,
            limit: MAX_FAVORITES_FILE_BYTES,
            excess: body.len() as u64 - MAX_FAVORITES_FILE_BYTES,
        });
    }
    Ok(limits)
}

impl FavoriteStore {
    pub(crate) fn import_transaction(
        &self,
        expected: &str,
        source: &ClassifiedFavoritesSource,
        selected: &[usize],
        recheck_connections: impl FnOnce() -> Result<(), Error>,
    ) -> Result<(ImportAppend, FavoriteSnapshot), Error> {
        if selected.is_empty() {
            return Err(Error::NothingSelected);
        }
        let _lock = self.lock().map_err(apply_error)?;
        // Unlike ordinary edit loading, import never migrates legacy documents.
        let before = self.load_import_snapshot()?;
        if before.revision() != expected {
            return Err(Error::RevisionConflict {
                expected: expected.into(),
                current: before.revision(),
            });
        }
        let mut appended = build_append(
            &before,
            source,
            selected,
            crate::connections::generate_record_id,
        )?;
        if let Some(exceeded) = document_limits(&appended.snapshot)?.first() {
            return Err(Error::LimitExceeded {
                bound: exceeded.bound,
                limit: exceeded.limit,
            });
        }
        appended
            .snapshot
            .validate()
            .map_err(|_| Error::StoreLoadFailed)?;
        recheck_connections()?;
        self.publish_lowest_version(&mut appended.snapshot, before.version)
            .map_err(apply_error)?;
        Ok((appended, before))
    }
}

fn apply_error(error: FavoriteError) -> Error {
    match error {
        FavoriteError::Limit { field, max } if field == "file" => Error::LimitExceeded {
            bound: Bound::StoreBytes,
            limit: max,
        },
        _ => Error::Io {
            operation: FavoritesInterchangeOperation::Apply,
        },
    }
}
