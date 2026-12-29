//! Real-filesystem stress-tree generator for enumerate/sort/filter benches.
//!
//! Emits a flat directory of deterministically-named, zero-byte files.
//! Deliberately minimal — a plain `File::create` loop — so generation cost
//! never distorts what a bench is measuring. The 100k-entry scale this is
//! meant for runs only from benches (task 7.x); unit tests here only smoke
//! a small count.

use std::io;
use std::path::{Path, PathBuf};

/// Create `entries` deterministically-named, zero-byte files directly under
/// `dir` (creating `dir` itself if needed).
///
/// Names are `stress_{i:06}.dat` for `i` in `0..entries` — stable across
/// runs/OSes, sortable lexicographically in numeric order for the common
/// case, and cheap to generate (no content, no subdirectories).
pub fn materialize_stress_tree(dir: &Path, entries: usize) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for i in 0..entries {
        let path = dir.join(format!("stress_{i:06}.dat"));
        std::fs::File::create(&path)?;
    }
    Ok(())
}

/// A tiny embedded PRNG (splitmix64) for the deterministic-but-varied
/// choices [`materialize_stress_forest`] makes (parent selection, file
/// sizes, content patterning). `quickthorn-testkit` has no `rand` dependency; this
/// avoids adding one for a handful of `u64` draws.
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// Specification for a nested stress-test forest: total entry count, depth,
/// fanout, seed, and the file-size distribution [`materialize_stress_forest`]
/// draws from.
///
/// "Entries" means files *and* directories created under the target
/// directory — the target directory itself is not counted, mirroring
/// [`materialize_stress_tree`].
#[derive(Debug, Clone, Copy)]
pub struct ForestSpec {
    /// Total number of files + directories to create.
    pub entries: usize,
    /// Maximum nesting depth of a created entry below the target directory
    /// (a direct child of the target directory is depth 1).
    pub max_depth: usize,
    /// Maximum number of direct children any single directory (including
    /// the target directory) may receive.
    pub max_fanout: usize,
    /// PRNG seed; the same spec + seed always materializes an identical
    /// tree (structure, names, sizes) on every run and OS.
    pub seed: u64,
    /// Inclusive byte-size range for "small" files.
    pub small_min_bytes: u64,
    pub small_max_bytes: u64,
    /// Inclusive byte-size range for "large" (multi-megabyte) files.
    pub large_min_bytes: u64,
    pub large_max_bytes: u64,
    /// Every `large_every_nth`-th file (0-indexed among files, in creation
    /// order) is drawn from the large range instead of the small one; `0`
    /// disables large files entirely.
    pub large_every_nth: usize,
}

impl ForestSpec {
    /// A spec with a conventional small/large size mix: small files
    /// 0B–4KiB, large files 2MiB–8MiB, one large file in every 25.
    pub fn new(entries: usize, max_depth: usize, max_fanout: usize, seed: u64) -> Self {
        Self {
            entries,
            max_depth,
            max_fanout,
            seed,
            small_min_bytes: 0,
            small_max_bytes: 4 * 1024,
            large_min_bytes: 2 * 1024 * 1024,
            large_max_bytes: 8 * 1024 * 1024,
            large_every_nth: 25,
        }
    }

    /// Overrides the small/large size mix (inclusive byte ranges) and the
    /// large-file frequency.
    pub fn with_size_mix(
        mut self,
        small_min_bytes: u64,
        small_max_bytes: u64,
        large_min_bytes: u64,
        large_max_bytes: u64,
        large_every_nth: usize,
    ) -> Self {
        self.small_min_bytes = small_min_bytes;
        self.small_max_bytes = small_max_bytes;
        self.large_min_bytes = large_min_bytes;
        self.large_max_bytes = large_max_bytes;
        self.large_every_nth = large_every_nth;
        self
    }

    /// Byte size at/above which a generated file counts as "large" for
    /// size-mix assertions.
    pub fn large_size_threshold(&self) -> u64 {
        self.large_min_bytes
    }
}

/// Counts and totals from a [`materialize_stress_forest`] run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ForestSummary {
    pub files_created: usize,
    pub dirs_created: usize,
    pub total_bytes: u64,
}

struct ForestNode {
    parent: usize,
    depth: usize,
    children: usize,
}

/// Materialize a nested directory forest under `dir` per `spec`.
///
/// Builds the tree shape first in memory (breadth-first-ish, bounded by
/// `max_depth` and `max_fanout`), then materializes it: nodes that ended up
/// with children become directories, nodes that stayed leaves become files
/// sized per the spec's small/large mix. Same `spec` + `seed` always
/// produces identical structure, names, and file sizes on every run and OS.
///
/// Returns `Err` if `spec.entries` exceeds what `max_depth`/`max_fanout` can
/// structurally hold (`max_fanout + max_fanout^2 + ... +
/// max_fanout^max_depth`) — never silently materializes fewer entries than
/// requested.
pub fn materialize_stress_forest(dir: &Path, spec: &ForestSpec) -> io::Result<ForestSummary> {
    std::fs::create_dir_all(dir)?;

    // Phase 1: build the shape (parent links, depth) in memory. `nodes[0]`
    // is a sentinel for `dir` itself (uncounted); real entries are indices
    // `1..=spec.entries`.
    let mut nodes: Vec<ForestNode> = Vec::with_capacity(spec.entries + 1);
    nodes.push(ForestNode {
        parent: 0,
        depth: 0,
        children: 0,
    });

    let mut rng = SplitMix64::new(spec.seed);
    let mut open: Vec<usize> = if spec.max_fanout > 0 && spec.max_depth > 0 {
        vec![0]
    } else {
        Vec::new()
    };

    for _ in 0..spec.entries {
        if open.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "ForestSpec requests {} entries but max_depth={} / max_fanout={} cannot hold that many",
                    spec.entries, spec.max_depth, spec.max_fanout
                ),
            ));
        }
        let pick = (rng.next_u64() as usize) % open.len();
        let parent_idx = open[pick];
        let child_depth = nodes[parent_idx].depth + 1;
        nodes[parent_idx].children += 1;
        if nodes[parent_idx].children >= spec.max_fanout {
            open.remove(pick);
        }
        let new_idx = nodes.len();
        nodes.push(ForestNode {
            parent: parent_idx,
            depth: child_depth,
            children: 0,
        });
        if child_depth < spec.max_depth {
            open.push(new_idx);
        }
    }

    // Phase 2: materialize. A node's parent index is always lower than its
    // own index (a node is only ever referenced as a parent after it
    // exists), so a single forward pass suffices.
    let mut paths: Vec<PathBuf> = Vec::with_capacity(nodes.len());
    paths.push(dir.to_path_buf());
    let mut summary = ForestSummary::default();
    let mut leaf_index = 0usize;

    for idx in 1..nodes.len() {
        let is_internal = nodes[idx].children > 0;
        let parent_path = paths[nodes[idx].parent].clone();
        if is_internal {
            let path = parent_path.join(format!("stress_dir_{idx:06}"));
            std::fs::create_dir(&path)?;
            paths.push(path);
            summary.dirs_created += 1;
        } else {
            let path = parent_path.join(format!("stress_file_{idx:06}.dat"));
            let is_large =
                spec.large_every_nth != 0 && leaf_index.is_multiple_of(spec.large_every_nth);
            let (min, max) = if is_large {
                (spec.large_min_bytes, spec.large_max_bytes)
            } else {
                (spec.small_min_bytes, spec.small_max_bytes)
            };
            let span = max.saturating_sub(min).saturating_add(1);
            let size = min + (rng.next_u64() % span);
            write_patterned_file(&path, size, idx as u64)?;
            paths.push(path);
            summary.files_created += 1;
            summary.total_bytes += size;
            leaf_index += 1;
        }
    }

    Ok(summary)
}

/// Write `size` deterministic (non-uniform) bytes to `path`, cheaply: a
/// small pattern derived from `pattern_seed` is generated once and repeated,
/// rather than filling the whole file byte-by-byte or with real randomness.
fn write_patterned_file(path: &Path, size: u64, pattern_seed: u64) -> io::Result<()> {
    use std::io::Write;

    let mut file = std::fs::File::create(path)?;
    if size == 0 {
        return Ok(());
    }
    const CHUNK: usize = 64 * 1024;
    let buf_len = CHUNK.min(size as usize).max(1);
    let mut buf = vec![0u8; buf_len];
    for (i, b) in buf.iter_mut().enumerate() {
        *b = pattern_seed.wrapping_add(i as u64) as u8;
    }
    let mut remaining = size;
    while remaining > 0 {
        let n = remaining.min(buf.len() as u64) as usize;
        file.write_all(&buf[..n])?;
        remaining -= n as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn materialize_stress_tree_smoke_count() {
        let dir = tempfile::tempdir().expect("tempdir");
        materialize_stress_tree(dir.path(), 200).expect("materialize_stress_tree must succeed");

        let count = std::fs::read_dir(dir.path()).expect("read_dir").count();
        assert_eq!(count, 200);
    }
}

#[cfg(test)]
mod forest_tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Recursively describe every entry under `root`: `/`-joined relative
    /// path (OS-independent), whether it's a directory, and its size in
    /// bytes (0 for directories).
    fn walk(root: &Path) -> BTreeMap<String, (bool, u64)> {
        fn go(dir: &Path, root: &Path, out: &mut BTreeMap<String, (bool, u64)>) {
            for entry in std::fs::read_dir(dir).expect("read_dir") {
                let entry = entry.expect("dir entry");
                let path = entry.path();
                let meta = entry.metadata().expect("metadata");
                let rel = path
                    .strip_prefix(root)
                    .expect("entry under root")
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                if meta.is_dir() {
                    out.insert(rel, (true, 0));
                    go(&path, root, out);
                } else {
                    out.insert(rel, (false, meta.len()));
                }
            }
        }
        let mut out = BTreeMap::new();
        go(root, root, &mut out);
        out
    }

    #[test]
    fn materialize_stress_forest_is_deterministic() {
        let spec = ForestSpec::new(60, 3, 4, 42);
        let dir_a = tempfile::tempdir().expect("tempdir a");
        let dir_b = tempfile::tempdir().expect("tempdir b");

        materialize_stress_forest(dir_a.path(), &spec).expect("materialize a");
        materialize_stress_forest(dir_b.path(), &spec).expect("materialize b");

        let tree_a = walk(dir_a.path());
        let tree_b = walk(dir_b.path());
        assert_eq!(
            tree_a, tree_b,
            "same spec+seed must produce identical structure/names/sizes"
        );
    }

    #[test]
    fn materialize_stress_forest_honors_count_depth_fanout() {
        let spec = ForestSpec::new(60, 3, 4, 7);
        let dir = tempfile::tempdir().expect("tempdir");
        let summary = materialize_stress_forest(dir.path(), &spec).expect("materialize");

        assert_eq!(
            summary.files_created + summary.dirs_created,
            spec.entries,
            "entries created must equal the spec's requested count exactly"
        );

        let tree = walk(dir.path());
        assert_eq!(tree.len(), spec.entries);

        let mut fanout: BTreeMap<String, usize> = BTreeMap::new();
        for path_str in tree.keys() {
            let depth = path_str.split('/').count();
            assert!(
                depth <= spec.max_depth,
                "entry {path_str} at depth {depth} exceeds max_depth {}",
                spec.max_depth
            );
            let parent = path_str.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
            *fanout.entry(parent.to_string()).or_default() += 1;
        }
        for (parent, count) in &fanout {
            assert!(
                *count <= spec.max_fanout,
                "directory {parent:?} has {count} direct children, exceeding max_fanout {}",
                spec.max_fanout
            );
        }
    }

    #[test]
    fn materialize_stress_forest_size_mix_has_small_and_large_files() {
        let spec = ForestSpec::new(60, 3, 4, 99);
        let dir = tempfile::tempdir().expect("tempdir");
        materialize_stress_forest(dir.path(), &spec).expect("materialize");

        let tree = walk(dir.path());
        let sizes: Vec<u64> = tree
            .values()
            .filter(|(is_dir, _)| !is_dir)
            .map(|(_, size)| *size)
            .collect();

        assert!(!sizes.is_empty(), "forest must contain files");
        assert!(
            sizes.iter().any(|&s| s < spec.large_size_threshold()),
            "forest must contain at least one small file below the large threshold"
        );
        assert!(
            sizes.iter().any(|&s| s >= spec.large_size_threshold()),
            "forest must contain at least one file at/above the large threshold"
        );
    }

    #[test]
    fn materialize_stress_forest_errors_when_entries_exceed_capacity() {
        // depth=1, fanout=2 => capacity = 2^1 = 2 direct children of `dir`
        // are structurally possible, but 5 entries are requested.
        let spec = ForestSpec::new(5, 1, 2, 1);
        let dir = tempfile::tempdir().expect("tempdir");

        let result = materialize_stress_forest(dir.path(), &spec);
        assert!(
            result.is_err(),
            "over-capacity spec must error, not silently under-fill"
        );
    }
}
