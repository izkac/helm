//! Guarded fixture root and disk/inode preflight for soak scenarios.
//!
//! [`FixtureRoot`] is the one place a soak scenario creates its own
//! scratch tree: a fresh, empty directory removed by a [`Drop`] guard that
//! fires even when the scenario panics mid-run (spec: "Panic does not
//! strand the tree"), with `--keep` opting out for debugging (spec: "Keep
//! preserves the fixture"). [`preflight`] is the guard scenarios call
//! *before* materializing anything: spec's "Disk guard skips rather than
//! false-fails" requires SKIPPED — not a partial tree, not a false FAIL —
//! when the target filesystem lacks headroom.

use std::path::{Path, PathBuf};

use crate::CliError;

/// Safety margin the preflight check demands beyond a scenario's own
/// projection. Spec: "insufficient headroom (< 2x projected bytes...)".
const HEADROOM_MULTIPLIER: u64 = 2;

/// Byte/inode footprint a scenario projects before materializing its
/// fixture tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreflightRequirement {
    pub bytes: u64,
    pub inodes: u64,
}

/// Preflight verdict: enough headroom to proceed, or not — with the
/// shortfall named, ready to become a SKIPPED report line/stderr message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreflightOutcome {
    Proceed,
    Skip(String),
}

/// Available bytes/inodes on the filesystem holding `path`, as reported by
/// the platform. `available_inodes` is `None` when the filesystem does not
/// report a meaningful inode count (spec: "inode shortfall where the fs
/// reports inodes" — a carve-out for filesystems, and platforms, where the
/// concept does not apply).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DiskStats {
    available_bytes: u64,
    available_inodes: Option<u64>,
}

/// Check `target`'s filesystem for at least [`HEADROOM_MULTIPLIER`]×
/// `requirement`'s headroom, without creating anything. Insufficient
/// headroom (bytes, or inodes where the filesystem reports them) →
/// [`PreflightOutcome::Skip`] naming the shortfall; a probe that cannot
/// run at all (unsupported platform, OS error) is treated the same way —
/// an unmet precondition, never a hard error that would read as a real
/// assertion failure.
pub fn preflight(target: &Path, requirement: PreflightRequirement) -> PreflightOutcome {
    let stats = match disk_stats(target) {
        Ok(stats) => stats,
        Err(reason) => {
            return PreflightOutcome::Skip(format!(
                "disk/inode preflight probe unavailable at {}: {reason}",
                target.display()
            ));
        }
    };

    let required_bytes = requirement.bytes.saturating_mul(HEADROOM_MULTIPLIER);
    if stats.available_bytes < required_bytes {
        return PreflightOutcome::Skip(format!(
            "insufficient disk headroom at {}: need {required_bytes} bytes \
             ({HEADROOM_MULTIPLIER}x the {} byte projection), have {} available",
            target.display(),
            requirement.bytes,
            stats.available_bytes
        ));
    }

    if let Some(available_inodes) = stats.available_inodes {
        let required_inodes = requirement.inodes.saturating_mul(HEADROOM_MULTIPLIER);
        if available_inodes < required_inodes {
            return PreflightOutcome::Skip(format!(
                "insufficient inode headroom at {}: need {required_inodes} inodes \
                 ({HEADROOM_MULTIPLIER}x the {} inode projection), have {available_inodes} available",
                target.display(),
                requirement.inodes
            ));
        }
    }

    PreflightOutcome::Proceed
}

/// Walk up from `path` to the nearest ancestor that already exists —
/// `preflight` must probe a scenario's projected fixture root *before*
/// creating it (spec: "no partial tree created" on skip), so the path
/// handed to the platform disk-stats call is rarely `path` itself.
fn existing_ancestor(path: &Path) -> Result<PathBuf, String> {
    let mut cur = path;
    loop {
        if cur.exists() {
            return Ok(cur.to_path_buf());
        }
        match cur.parent() {
            Some(parent) => cur = parent,
            None => return Err(format!("no existing ancestor of {}", path.display())),
        }
    }
}

#[cfg(unix)]
fn disk_stats(path: &Path) -> Result<DiskStats, String> {
    use std::ffi::CString;
    use std::mem::MaybeUninit;
    use std::os::unix::ffi::OsStrExt;

    let probe = existing_ancestor(path)?;
    let c_path = CString::new(probe.as_os_str().as_bytes())
        .map_err(|_| format!("path {} contains a NUL byte", probe.display()))?;

    let mut buf: MaybeUninit<libc::statvfs> = MaybeUninit::uninit();
    // SAFETY: `c_path` is a valid NUL-terminated C string for the
    // lifetime of this call, and `buf` is sized exactly for
    // `libc::statvfs`, the struct this FFI call fills in on success.
    let ret = unsafe { libc::statvfs(c_path.as_ptr(), buf.as_mut_ptr()) };
    if ret != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    // SAFETY: `statvfs` returned 0 (success), so `buf` was fully written.
    let stats = unsafe { buf.assume_init() };

    // `libc::statvfs`'s `f_bavail`/`f_frsize`/`f_favail` fields are `u64`
    // on this target but narrower (`u32`) on some 32-bit ones (e.g.
    // `armv7`/`i686`), so the `as u64` widening is load-bearing there even
    // though clippy sees it as a same-type no-op here.
    #[allow(clippy::unnecessary_cast)]
    let available_bytes = (stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64);
    // `f_files == 0` on some filesystems (certain tmpfs/network mounts)
    // means "inode accounting not applicable" rather than "zero total
    // inodes" — treat as unreported per the spec's carve-out, not as an
    // automatic skip.
    #[allow(clippy::unnecessary_cast)]
    let available_inodes = if stats.f_files == 0 {
        None
    } else {
        Some(stats.f_favail as u64)
    };

    Ok(DiskStats {
        available_bytes,
        available_inodes,
    })
}

#[cfg(windows)]
fn disk_stats(path: &Path) -> Result<DiskStats, String> {
    use std::os::windows::ffi::OsStrExt;

    let probe = existing_ancestor(path)?;
    let mut wide: Vec<u16> = probe.as_os_str().encode_wide().collect();
    wide.push(0);

    // Minimal local FFI binding for `GetDiskFreeSpaceExW` (kernel32) —
    // same minimal-FFI style as `quickthorn-testkit/src/memory.rs`'s Windows RSS
    // probe, deliberately not pulling in the `windows`/`winapi` crates for
    // one call.
    type Bool = i32;

    extern "system" {
        fn GetDiskFreeSpaceExW(
            lp_directory_name: *const u16,
            lp_free_bytes_available_to_caller: *mut u64,
            lp_total_number_of_bytes: *mut u64,
            lp_total_number_of_free_bytes: *mut u64,
        ) -> Bool;
    }

    let mut free_available: u64 = 0;
    // SAFETY: `wide` is a NUL-terminated UTF-16 path valid for the call,
    // and the three out-pointers point at valid `u64` locations
    // (`std::ptr::null_mut()` is an explicitly accepted "don't want this
    // one" value per the Win32 contract for this API).
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }

    // NTFS/Windows exposes no per-volume inode-style count via this call
    // (or any other call this module uses), so inode headroom is simply
    // never checked on Windows — the spec's "where the fs reports inodes"
    // carve-out, platform-wide.
    Ok(DiskStats {
        available_bytes: free_available,
        available_inodes: None,
    })
}

#[cfg(not(any(unix, windows)))]
fn disk_stats(_path: &Path) -> Result<DiskStats, String> {
    Err("no disk-stats probe on this platform".to_owned())
}

/// A scenario's own temporary root, removed by [`Drop`] unless `--keep`
/// was requested. The guard runs during unwind too (spec: "Panic does not
/// strand the tree") because `Drop::drop` always runs on unwind unless the
/// process itself aborts.
pub struct FixtureRoot {
    path: PathBuf,
    keep: bool,
}

impl FixtureRoot {
    /// Create a fresh, empty directory for one scenario run: under `base`
    /// (an explicit `--fixture-dir` override) when given, else the system
    /// temp dir. The name embeds the scenario id, process id, and a
    /// monotonic-ish nanosecond timestamp so concurrent runs (or repeated
    /// runs in the same second) never collide.
    pub fn create(scenario_id: &str, base: Option<&Path>, keep: bool) -> Result<Self, CliError> {
        let root = match base {
            Some(dir) => dir.to_path_buf(),
            None => std::env::temp_dir(),
        };
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = root.join(format!(
            "quickthorn-soak-{scenario_id}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path)?;
        Ok(Self { path, keep })
    }

    /// The fixture root's own path — scenarios materialize their tree
    /// under this.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for FixtureRoot {
    fn drop(&mut self) {
        if self.keep {
            eprintln!(
                "soak: --keep set, retaining fixture root at {}",
                self.path.display()
            );
            return;
        }
        // Best-effort: `Drop::drop` cannot return an error, and this runs
        // during unwind too, where a second failure (a panic inside a
        // panic) would abort the process outright rather than merely fail
        // one soak run.
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trivial requirement (a handful of bytes/one inode) against the
    /// system temp dir must proceed — the anti-no-op pair for the
    /// impossible-requirement test below: if `preflight` always skipped,
    /// this would still spuriously pass without it.
    #[test]
    fn preflight_passes_a_trivial_requirement() {
        let outcome = preflight(
            &std::env::temp_dir().join("quickthorn-soak-preflight-trivial-probe"),
            PreflightRequirement {
                bytes: 4096,
                inodes: 1,
            },
        );
        assert_eq!(
            outcome,
            PreflightOutcome::Proceed,
            "a few KB / one inode against the system temp dir must have headroom"
        );
    }

    /// Spec: "Disk guard skips rather than false-fails" — an impossible
    /// byte requirement (u64::MAX) must SKIP, name the shortfall, and
    /// never proceed as if it could actually satisfy that budget.
    #[test]
    fn preflight_skips_an_impossible_byte_requirement() {
        let target = std::env::temp_dir().join("quickthorn-soak-preflight-impossible-probe");
        let outcome = preflight(
            &target,
            PreflightRequirement {
                bytes: u64::MAX,
                inodes: 0,
            },
        );
        match outcome {
            PreflightOutcome::Skip(reason) => {
                assert!(
                    reason.contains("byte") || reason.contains("headroom"),
                    "shortfall reason should name what was short, got: {reason}"
                );
            }
            PreflightOutcome::Proceed => {
                panic!("u64::MAX bytes must never fit the target filesystem's headroom")
            }
        }
    }

    /// `existing_ancestor` must not fabricate a path that never existed;
    /// walking up from a real dir returns that dir immediately.
    #[test]
    fn existing_ancestor_of_an_existing_dir_is_itself() {
        let dir = std::env::temp_dir();
        let found = existing_ancestor(&dir).expect("temp dir exists");
        assert_eq!(found, dir);
    }

    /// `FixtureRoot::create` makes a real, empty directory, and dropping
    /// it (without `--keep`) removes it — the ordinary, no-panic path.
    #[test]
    fn fixture_root_creates_and_removes_on_drop() {
        let path = {
            let root = FixtureRoot::create("unit-test", None, false).expect("create must succeed");
            assert!(root.path().is_dir(), "fixture root must exist while held");
            root.path().to_path_buf()
        };
        assert!(
            !path.exists(),
            "fixture root must be gone once its guard drops without --keep"
        );
    }

    /// `--keep` must retain the tree: spec's "Keep preserves the fixture"
    /// scenario. Anti-no-op pair with the test above — same code path,
    /// opposite `keep` value, opposite assertion.
    #[test]
    fn fixture_root_keeps_when_requested() {
        let path = {
            let root =
                FixtureRoot::create("unit-test-keep", None, true).expect("create must succeed");
            root.path().to_path_buf()
        };
        assert!(
            path.exists(),
            "fixture root must survive its guard dropping when --keep was set"
        );
        // Clean up after ourselves — this assertion, not `--keep`'s
        // production contract, owns removing it now.
        let _ = std::fs::remove_dir_all(&path);
    }

    /// Spec: "Panic does not strand the tree" — the guard must remove the
    /// tree even when the scenario panics mid-run, not only on a clean
    /// return. `catch_unwind` around a panic that happens while the guard
    /// is still alive is the in-process equivalent of a scenario crashing.
    #[test]
    fn fixture_root_removes_on_panic() {
        let path = {
            let root =
                FixtureRoot::create("unit-test-panic", None, false).expect("create must succeed");
            let path = root.path().to_path_buf();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _keep_alive = &root;
                panic!("simulated mid-scenario panic");
            }));
            assert!(result.is_err(), "the simulated panic must have unwound");
            path
        };
        assert!(
            !path.exists(),
            "fixture root must be removed even though the scenario panicked"
        );
    }
}
