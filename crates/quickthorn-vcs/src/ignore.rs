use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

pub(super) const MAX_CACHED_DIRECTORIES: usize = 16;

struct CheckedDirectory {
    path: PathBuf,
    generation: u64,
    names: HashMap<OsString, bool>,
}

/// Worker-owned cache of ignored and non-ignored names from requested windows.
#[derive(Default)]
pub struct IgnoreCache {
    directories: VecDeque<CheckedDirectory>,
}

impl IgnoreCache {
    /// Return one ignored flag per name in the window. Run on a background worker:
    /// a window containing uncached names can start one Git process.
    pub fn check_window(
        &mut self,
        directory: &Path,
        generation: u64,
        names: &[&OsStr],
        cancel: &AtomicBool,
    ) -> io::Result<Vec<bool>> {
        self.check_window_with(directory, generation, names, cancel, check_ignored)
    }

    pub(super) fn check_window_with(
        &mut self,
        directory: &Path,
        generation: u64,
        names: &[&OsStr],
        cancel: &AtomicBool,
        run: impl FnOnce(&Path, Vec<u8>, &AtomicBool) -> io::Result<Vec<u8>>,
    ) -> io::Result<Vec<bool>> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let cached = self
            .directories
            .iter()
            .position(|entry| entry.path == directory)
            .and_then(|position| self.directories.remove(position));
        self.directories
            .push_back(cached.unwrap_or_else(|| CheckedDirectory {
                path: directory.to_owned(),
                generation,
                names: HashMap::new(),
            }));
        if self.directories.len() > MAX_CACHED_DIRECTORIES {
            self.directories.pop_front();
        }
        let last = self.directories.len() - 1;
        let cached = &mut self.directories[last];
        if cached.generation != generation {
            cached.generation = generation;
            cached.names.clear();
        }

        let mut seen = HashSet::new();
        let mut missing = Vec::new();
        let mut input = Vec::new();
        for &name in names {
            let bytes = name.as_encoded_bytes();
            if cached.names.contains_key(name)
                || Path::new(name).file_name() != Some(name)
                || bytes.contains(&0)
                || (cfg!(windows) && name.to_str().is_none())
                || !seen.insert(name)
            {
                continue;
            }
            // Make pathspec-looking names literal, and accept raw Unix bytes.
            input.extend_from_slice(b"./");
            input.extend_from_slice(bytes);
            input.push(0);
            missing.push(name);
        }
        if !missing.is_empty() {
            let output = run(directory, input, cancel)?;
            let ignored: HashSet<_> = output
                .split(|byte| *byte == 0)
                .filter_map(|record| record.strip_prefix(b"./"))
                .collect();
            for name in missing {
                cached
                    .names
                    .insert(name.to_owned(), ignored.contains(name.as_encoded_bytes()));
            }
        }
        Ok(names
            .iter()
            .map(|&name| cached.names.get(name).copied().unwrap_or(false))
            .collect())
    }
}

pub(super) fn check_ignored(
    directory: &Path,
    input: Vec<u8>,
    cancel: &AtomicBool,
) -> io::Result<Vec<u8>> {
    // Keep the index check so tracked paths never get an ignored marker.
    // With non-verbose NUL output, Git prints only ignored input names.
    crate::git_with_input(
        directory,
        &[
            "-c",
            "core.fsmonitor=false",
            "check-ignore",
            "--stdin",
            "-z",
        ],
        cancel,
        Some(input),
        Some(1),
    )
}
