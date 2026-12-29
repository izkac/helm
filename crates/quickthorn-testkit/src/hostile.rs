//! Hostile-filename fixture library.
//!
//! A curated set of entry names that are individually well-known to break
//! naive path handling (embedded control characters, non-UTF-8 bytes,
//! unicode normalization ambiguity, OS-reserved names, case collisions…).
//! Each [`HostileFixture`] is tagged with an [`Applicability`] describing on
//! which of the three supported host OSes the *name itself can exist as a
//! filesystem entry* — this is a statement about what Quickthorn's local medium
//! accepts (on Windows: always via `\\?\` extended paths), not about Win32
//! without that prefix.
//!
//! Two ways to exercise the suite:
//! - [`apply_to_fake`] adds every applicable-on-the-current-OS entry to a
//!   [`crate::FakeVfsBuilder`] (in-memory, no real FS).
//! - [`materialize`] creates every applicable-on-the-current-OS entry as a
//!   real file in a directory (backs the local-provider hostile suite).
//!
//! Fixtures inapplicable on the current OS are skipped, never treated as a
//! failure (see the `Fixture applicability respected` scenario in
//! `specs/fake-vfs-harness/spec.md`).

use std::io;
use std::path::{Path, PathBuf};

use quickthorn_vfs::VfsName;

use crate::fake_vfs::FakeVfsBuilder;

/// One of the three host OSes the hostile suite reasons about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Linux,
    Macos,
    Windows,
}

impl Os {
    /// The OS this binary is currently running/compiled for.
    pub fn current() -> Self {
        if cfg!(target_os = "windows") {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Macos
        } else {
            // Anything else POSIX-like is treated as the Linux case for the
            // purposes of this suite (ext4-style case-sensitive, byte-opaque
            // names); the suite only ships CI coverage for these three.
            Os::Linux
        }
    }
}

/// Where a hostile fixture's name can exist as a real filesystem entry.
///
/// Deliberately a simple per-OS flag set rather than a filesystem-level
/// model (case sensitivity, normalization form, etc. vary even within one
/// OS depending on the volume) — good enough to decide "skip vs. create" for
/// the three CI targets. Each fixture below documents the OS-level reasoning
/// behind its flags inline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Applicability {
    linux: bool,
    macos: bool,
    windows: bool,
}

impl Applicability {
    /// Creatable as a distinct entry on all three OSes.
    pub const ALL: Self = Self {
        linux: true,
        macos: true,
        windows: true,
    };
    /// Creatable on Linux and macOS, not Windows.
    pub const UNIX: Self = Self {
        linux: true,
        macos: true,
        windows: false,
    };
    /// Creatable (as a *distinct* entry) on Linux only.
    pub const LINUX_ONLY: Self = Self {
        linux: true,
        macos: false,
        windows: false,
    };
    /// Creatable (as a *distinct* entry) on Linux and Windows, not macOS.
    pub const LINUX_AND_WINDOWS: Self = Self {
        linux: true,
        macos: false,
        windows: true,
    };
    /// Creatable on Windows only.
    pub const WINDOWS_ONLY: Self = Self {
        linux: false,
        macos: false,
        windows: true,
    };

    /// Whether this fixture's name can exist as a distinct entry on `os`.
    pub const fn applies_on(&self, os: Os) -> bool {
        match os {
            Os::Linux => self.linux,
            Os::Macos => self.macos,
            Os::Windows => self.windows,
        }
    }

    /// Convenience for [`Self::applies_on`]`(`[`Os::current`]`())`.
    pub fn applies_now(&self) -> bool {
        self.applies_on(Os::current())
    }
}

/// One hostile-filename fixture: a name, why it's interesting, and where it
/// can exist.
#[derive(Debug, Clone)]
pub struct HostileFixture {
    pub name: VfsName,
    pub description: &'static str,
    pub applicability: Applicability,
}

/// One fixture actually created by [`materialize`].
#[derive(Debug, Clone)]
pub struct AppliedFixture {
    pub name: VfsName,
    pub path: PathBuf,
}

/// The full hostile-filename fixture set.
///
/// Not a `const`/`&'static` slice: [`VfsName`] wraps an owned `OsString`
/// (platform bytes/UTF-16 aren't const-constructible), so this builds a
/// fresh `Vec` each call. Cheap — a handful of entries.
pub fn fixtures() -> Vec<HostileFixture> {
    let mut out = Vec::with_capacity(11);

    // --- Unicode normalization pair -----------------------------------
    // NFC form: a single precomposed codepoint (U+00E9 'é'). An entirely
    // ordinary name; creatable and distinct everywhere.
    out.push(HostileFixture {
        name: VfsName::from("caf\u{00e9}_nfc.txt"),
        description: "unicode NFC form (precomposed 'é', U+00E9) — normal everywhere",
        applicability: Applicability::ALL,
    });
    // NFD form: base 'e' + combining acute (U+0301) — same rendered glyph as
    // the NFC sibling above, different byte sequence. The two filenames also
    // differ by the `_nfc` / `_nfd` suffix, so they remain distinct entries
    // even on APFS (which would otherwise fold a same-basename NFC/NFD pair).
    // Both must round-trip on every OS; the case-collision pair below is what
    // covers "two spellings, one entry".
    out.push(HostileFixture {
        name: VfsName::from("cafe\u{0301}_nfd.txt"),
        description: "unicode NFD form ('e' + combining acute, U+0301); pairs with the NFC entry above — distinct via the _nfd suffix",
        applicability: Applicability::ALL,
    });

    // --- Emoji name -----------------------------------------------------
    out.push(HostileFixture {
        name: VfsName::from("\u{1f389}party.txt"),
        description:
            "emoji in the name (multi-byte UTF-8 / surrogate-pair UTF-16) — ordinary everywhere",
        applicability: Applicability::ALL,
    });

    // --- Embedded newline -------------------------------------------------
    // Windows rejects control characters (including '\n') in path
    // components; Unix and macOS treat '\n' as an ordinary name byte.
    out.push(HostileFixture {
        name: VfsName::from("line1\nline2.txt"),
        description: "embedded newline byte — rejected by Windows, ordinary on Unix/macOS",
        applicability: Applicability::UNIX,
    });

    // --- Trailing dot -----------------------------------------------------
    // Win32 without `\\?\` strips or rejects a trailing '.'; POSIX keeps it.
    // Quickthorn's LocalProvider (and this library's materialize) always uses the
    // extended form on Windows, so the name round-trips everywhere.
    out.push(HostileFixture {
        name: VfsName::from("trailing_dot_name."),
        description: "trailing '.' — ordinary under `\\?\\` (and on Unix/macOS); Win32 without the prefix strips or rejects it",
        applicability: Applicability::ALL,
    });

    // --- Trailing space ---------------------------------------------------
    // Same story as the trailing dot once extended paths are in play.
    out.push(HostileFixture {
        name: VfsName::from("trailing_space_name "),
        description: "trailing space — ordinary under `\\?\\` (and on Unix/macOS); Win32 without the prefix trims it",
        applicability: Applicability::ALL,
    });

    // --- Windows reserved device name -------------------------------------
    // CON (and PRN/AUX/NUL/COM#/LPT#) is a reserved Win32 device name, but
    // `\\?\` bypasses that namespace — LocalProvider creates `CON` as a
    // regular file. Soft refusal is a later product decision; declare what
    // the medium actually accepts today (same honesty as conformance_local).
    out.push(HostileFixture {
        name: VfsName::from("CON"),
        description: "Windows-reserved device name under Win32; creatable as a file under `\\?\\` and ordinary on Unix/macOS",
        applicability: Applicability::ALL,
    });

    // --- Case-collision pair ----------------------------------------------
    out.push(HostileFixture {
        name: VfsName::from("File.txt"),
        description: "case-collision pair, first member — an ordinary name by itself",
        applicability: Applicability::ALL,
    });
    // Default macOS (APFS/HFS+: case-insensitive, case-preserving) and
    // default Windows (NTFS: case-insensitive) treat this as the *same*
    // entry as "File.txt" above — creating it collides with (renames onto,
    // or errors against) the sibling rather than producing a second entry.
    // Only Linux's typical case-sensitive filesystems (ext4, etc.) keep the
    // pair distinct, so that's the only OS where the pair's "two distinct
    // entries" expectation holds.
    out.push(HostileFixture {
        name: VfsName::from("file.txt"),
        description: "case-collision pair, second member — collides with its sibling on case-insensitive filesystems (default macOS/Windows)",
        applicability: Applicability::LINUX_ONLY,
    });

    // --- Non-UTF-8 bytes (Linux only) --------------------------------------
    // Linux (ext4-style) filenames are opaque byte strings, so arbitrary
    // invalid-UTF-8 bytes are a legal name. APFS enforces valid UTF-8 on
    // creation, so the same bytes cannot be created on macOS. Windows names
    // are UTF-16 code-unit sequences — there is no byte-level "non-UTF-8"
    // concept there; the analogous "invalid encoding" case is an unpaired
    // UTF-16 surrogate, modeled as its own fixture below.
    #[cfg(unix)]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let bytes = [
            b'n', b'o', b'n', b'u', b't', b'f', b'8', b'_', 0xFF, b'.', b't', b'x', b't',
        ];
        out.push(HostileFixture {
            name: VfsName::from(OsStr::from_bytes(&bytes)),
            description: "non-UTF-8 bytes in the name — Linux only, see doc comment",
            applicability: Applicability::LINUX_ONLY,
        });
    }

    // --- Unpaired UTF-16 surrogate (Windows only) --------------------------
    // The Windows equivalent of "invalid encoding in a name": an unpaired
    // surrogate code unit is a valid component of a Windows OsString /
    // filename but has no lossless UTF-8 representation. A distinct fixture
    // from the non-UTF-8-bytes one above (a different platform's encoding
    // model), not a variant of it.
    #[cfg(windows)]
    {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;

        let wide: Vec<u16> = "surrogate_"
            .encode_utf16()
            .chain(std::iter::once(0xD800))
            .chain(".txt".encode_utf16())
            .collect();
        out.push(HostileFixture {
            name: VfsName::from(OsString::from_wide(&wide)),
            description: "unpaired UTF-16 surrogate — Windows only, see doc comment",
            applicability: Applicability::WINDOWS_ONLY,
        });
    }

    out
}

/// Add every fixture applicable on the current OS to `builder` as a
/// zero-byte file under `/`.
pub fn apply_to_fake(mut builder: FakeVfsBuilder) -> FakeVfsBuilder {
    for fixture in fixtures() {
        if fixture.applicability.applies_now() {
            builder = builder.file_named("/", fixture.name, 0);
        }
    }
    builder
}

/// Create every fixture applicable on the current OS as a real zero-byte
/// file directly under `dir`.
///
/// Inapplicable fixtures are skipped (not an error — see the `Fixture
/// applicability respected` scenario). A fixture the current OS *does*
/// claim to support failing to create is a real error, surfaced as
/// `io::Error`, not silently dropped.
///
/// On Windows, creates go through the same `\\?\` extended-length form
/// [`quickthorn_vfs::LocalProvider`] uses, so names that Win32 would strip or
/// refuse (trailing dots/spaces, DOS device names) match what the provider
/// actually accepts.
pub fn materialize(dir: &Path) -> io::Result<Vec<AppliedFixture>> {
    let mut applied = Vec::new();
    for fixture in fixtures() {
        if !fixture.applicability.applies_now() {
            continue;
        }
        let path = extended_create_path(&dir.join(fixture.name.as_os_str()))?;
        std::fs::File::create(&path).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!(
                    "failed to materialize hostile fixture {:?} ({}) at {}: {e}",
                    fixture.name,
                    fixture.description,
                    path.display()
                ),
            )
        })?;
        applied.push(AppliedFixture {
            name: fixture.name,
            path,
        });
    }
    Ok(applied)
}

/// Absolute path suitable for creating a hostile name on the real FS.
///
/// Windows: lexical absolute + `\\?\` (mirrors `LocalProvider::resolve`), so
/// materialize and the provider agree on which names exist. Other OSes: as-is.
#[cfg(windows)]
fn extended_create_path(path: &Path) -> io::Result<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStrExt;

    const VERBATIM_PREFIX: &str = r"\\?\";

    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::absolute(path)?
    };

    let prefix_wide: Vec<u16> = VERBATIM_PREFIX.encode_utf16().collect();
    let already_prefixed = absolute
        .as_os_str()
        .encode_wide()
        .take(prefix_wide.len())
        .eq(prefix_wide.iter().copied());

    if already_prefixed {
        Ok(absolute)
    } else {
        let mut prefixed = OsString::from(VERBATIM_PREFIX);
        prefixed.push(absolute.as_os_str());
        Ok(PathBuf::from(prefixed))
    }
}

#[cfg(not(windows))]
fn extended_create_path(path: &Path) -> io::Result<PathBuf> {
    Ok(path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickthorn_vfs::{ListOptions, VPath, VfsProvider};

    #[test]
    fn materialize_creates_every_applicable_fixture_byte_exact() {
        let dir = tempfile::tempdir().expect("tempdir");
        let applied = materialize(dir.path()).expect("materialize must succeed");

        let expected_count = fixtures()
            .iter()
            .filter(|f| f.applicability.applies_now())
            .count();
        assert_eq!(applied.len(), expected_count);
        assert!(
            expected_count > 0,
            "current OS should apply at least one fixture"
        );

        let observed: Vec<_> = std::fs::read_dir(dir.path())
            .expect("read_dir")
            .map(|entry| entry.expect("dir entry").file_name())
            .collect();

        for fixture in &applied {
            assert!(
                observed.iter().any(|name| name == fixture.name.as_os_str()),
                "materialized name {:?} not observed back byte-exactly via read_dir",
                fixture.name,
            );
        }
    }

    #[test]
    fn apply_to_fake_round_trips_all_applicable_names_through_fake_vfs_list() {
        let builder = apply_to_fake(FakeVfsBuilder::new());
        let vfs = builder.build();

        let root = VPath::parse("/").expect("root path");
        let stream = vfs
            .list(&root, ListOptions::default())
            .expect("list must succeed");
        let listed: Vec<VfsName> = stream.map(|r| r.expect("entry").name).collect();

        let applicable: Vec<_> = fixtures()
            .into_iter()
            .filter(|f| f.applicability.applies_now())
            .collect();
        assert!(
            !applicable.is_empty(),
            "current OS should apply at least one fixture"
        );
        for fixture in applicable {
            assert!(
                listed.iter().any(|name| name == &fixture.name),
                "fixture {:?} missing from FakeVfs listing",
                fixture.name,
            );
        }
    }

    #[test]
    fn applicability_respects_per_os_flags() {
        let unix_only = Applicability::UNIX;
        assert!(unix_only.applies_on(Os::Linux));
        assert!(unix_only.applies_on(Os::Macos));
        assert!(!unix_only.applies_on(Os::Windows));

        let windows_only = Applicability::WINDOWS_ONLY;
        assert!(!windows_only.applies_on(Os::Linux));
        assert!(!windows_only.applies_on(Os::Macos));
        assert!(windows_only.applies_on(Os::Windows));
    }
}
