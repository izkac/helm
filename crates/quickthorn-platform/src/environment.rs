//! Shared identity rules for validated environment-variable names.

use std::cmp::Ordering;

/// Ordered native identity for request caches. The owner validates lookup names
/// and input byte limits; native import references may exceed F6's name limit.
#[derive(Debug, Clone)]
pub struct EnvironmentName {
    #[cfg(windows)]
    units: Vec<u16>,
    #[cfg(not(windows))]
    text: String,
    #[cfg(test)]
    work: Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
}

impl EnvironmentName {
    pub fn new(name: &str) -> Self {
        Self {
            #[cfg(windows)]
            units: name.encode_utf16().collect(),
            #[cfg(not(windows))]
            text: name.into(),
            #[cfg(test)]
            work: None,
        }
    }
}

impl PartialEq for EnvironmentName {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for EnvironmentName {}
impl PartialOrd for EnvironmentName {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for EnvironmentName {
    fn cmp(&self, other: &Self) -> Ordering {
        #[cfg(test)]
        if let Some(work) = self.work.as_ref().or(other.work.as_ref()) {
            work.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        #[cfg(windows)]
        {
            compare_units(&self.units, &other.units)
        }
        #[cfg(not(windows))]
        {
            self.text.cmp(&other.text)
        }
    }
}

#[cfg(windows)]
fn compare_units(left: &[u16], right: &[u16]) -> Ordering {
    use windows::Win32::Globalization::{
        CompareStringOrdinal, CSTR_EQUAL, CSTR_GREATER_THAN, CSTR_LESS_THAN,
    };
    // SAFETY: cached UTF-16 buffers stay alive; the binding supplies their lengths.
    // Owners validate names and bound input before constructing lookup keys.
    match unsafe { CompareStringOrdinal(left, right, true) } {
        CSTR_LESS_THAN => Ordering::Less,
        CSTR_EQUAL => Ordering::Equal,
        CSTR_GREATER_THAN => Ordering::Greater,
        // Invalid native input cannot undermine the key's total ordering.
        _ => left.cmp(right),
    }
}

/// Compare names as native environment lookup does: Windows uses ordinal
/// case-insensitive comparison; other platforms preserve exact spelling.
/// Reuse this policy for injected lookups and per-resolution snapshots.
pub fn names_equal(left: &str, right: &str) -> bool {
    #[cfg(windows)]
    {
        let left: Vec<u16> = left.encode_utf16().collect();
        let right: Vec<u16> = right.encode_utf16().collect();
        // Native import fallback may accept names longer than F6's 128 bytes.
        compare_units(&left, &right) == Ordering::Equal
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::BTreeMap,
        sync::{
            atomic::{AtomicUsize, Ordering as AtomicOrdering},
            Arc,
        },
    };

    #[test]
    fn environment_name_order_preserves_native_unicode_identity_and_long_names() {
        let long = "name_".repeat(40);
        for (left, right) in [
            ("case_ü", "CASE_Ü"),
            ("case_ß", "CASE_SS"),
            ("case_İ", "case_i"),
            (&format!("{long}ü"), &format!("{long}Ü")),
        ] {
            let order = EnvironmentName::new(left).cmp(&EnvironmentName::new(right));
            assert_eq!(order == Ordering::Equal, names_equal(left, right));
            assert_eq!(
                order.reverse(),
                EnvironmentName::new(right).cmp(&EnvironmentName::new(left))
            );
        }
    }

    #[test]
    #[allow(clippy::mutable_key_type)] // The fixture counter never changes ordered name data.
    fn environment_name_index_comparison_work_is_bounded_by_tree_depth() {
        let fixture: Vec<_> = (0..10_000).map(|n| format!("native_ü_{n:05}")).collect();
        let work = Arc::new(AtomicUsize::new(0));
        let key = |name: &str| {
            let mut key = EnvironmentName::new(name);
            key.work = Some(work.clone());
            key
        };
        let mut index = BTreeMap::new();
        for (position, name) in fixture.iter().enumerate() {
            index.insert(key(name), position);
        }
        for (position, name) in fixture.iter().enumerate().rev() {
            let lookup = if cfg!(windows) {
                name.to_uppercase()
            } else {
                name.clone()
            };
            assert_eq!(index.get(&key(&lookup)), Some(&position));
        }
        let tree_depth = fixture.len().ilog2() as usize + 1;
        let bound = fixture.len() * tree_depth * 8;
        assert!(
            work.load(AtomicOrdering::Relaxed) < bound,
            "ordered-key work exceeded {bound}"
        );
    }
}
