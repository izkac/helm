//! Declarative construction of a [`FakeVfs`] tree: the builder and the TOML
//! fixture loader.
//!
//! Nothing here knows the write-side semantics — it only assembles the node
//! map that [`Tree`] then enforces rules over.
//!
//! # TOML fixture schema
//!
//! Path-keyed entries under `[entry."<path>"]`:
//!
//! ```toml
//! [entry."/"]
//! kind = "dir"
//!
//! [entry."/docs"]
//! kind = "dir"
//!
//! [entry."/docs/readme.txt"]
//! kind = "file"
//! size = 12
//! hidden = true
//! ```
//!
//! - `kind` is `"dir"`, `"file"` or `"symlink"` (required).
//! - `size` is required for files (bytes); ignored for directories (treated as 0).
//! - For symlinks, `target_kind` is `"file"` or `"dir"`; omitted means broken or
//!   unknown. Links hold metadata only, have size zero, and never resolve a path.
//! - `hidden` is optional, defaults to `false`.
//! - `readonly`, `system` and `executable` are optional booleans. Any omitted
//!   flag is unknown.
//! - Parent directories should be declared; `/` is ensured automatically.
//! - TOML is UTF-8 by definition, so fixture names loaded via [`FakeVfs::from_toml`]
//!   are always UTF-8. For non-UTF-8 entry names (any host OS), use the
//!   `*_named` builder methods (e.g. [`FakeVfsBuilder::file_named`]) instead.
//! - A file declared by `size` alone has no explicit content; reading it
//!   yields that many zero bytes (see [`FileBody::Declared`]). Fixtures that
//!   care about the bytes use [`FakeVfsBuilder::file_with_content`], which
//!   TOML cannot express.

use std::collections::BTreeMap;

use quickthorn_vfs::{EntryAttributes, TargetKind, VPath, VfsName};
use serde::Deserialize;
use thiserror::Error;

use super::model::{FileBody, Key, Node};
use super::FakeVfs;

/// Errors from constructing a [`FakeVfs`] (builder / TOML).
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum FakeVfsError {
    #[error("invalid path: {0}")]
    InvalidPath(String),
    #[error("fixture parse error: {0}")]
    Parse(String),
    #[error("{0}")]
    Other(String),
}

/// Split an absolute path string into [`VfsName`] segments.
///
/// Falls back to treating the whole string as a single segment if it does
/// not parse as an absolute [`VPath`] (defensive — never panics).
pub(crate) fn parse_segments(path: &str) -> Key {
    match VPath::parse(path) {
        Ok(p) => p.segments().to_vec(),
        Err(_) => vec![VfsName::from(path)],
    }
}

/// Segments for a child entry named `name` under the directory `parent`.
///
/// `parent` stays a UTF-8 path string; `name` may be any [`VfsName`],
/// including non-UTF-8 ones on any host OS.
fn child_segments(parent: &str, name: VfsName) -> Key {
    let mut segments = parse_segments(parent);
    segments.push(name);
    segments
}

/// Declarative builder for an in-memory fake filesystem tree.
#[derive(Debug)]
pub struct FakeVfsBuilder {
    nodes: BTreeMap<Key, Node>,
    parallel_items: usize,
    staged_readback: bool,
    read_only: bool,
    set_mtime: bool,
    set_windows_attrs: bool,
    set_posix_mode: bool,
}

impl Default for FakeVfsBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeVfsBuilder {
    pub fn new() -> Self {
        let mut nodes = BTreeMap::new();
        nodes.insert(Key::new(), Node::dir(false));
        Self {
            nodes,
            parallel_items: 1,
            staged_readback: true,
            read_only: false,
            set_mtime: true,
            set_windows_attrs: true,
            set_posix_mode: true,
        }
    }

    /// Expose the fixture through a read-only provider.
    pub fn read_only(mut self) -> Self {
        self.read_only = true;
        self
    }

    /// Declare a directory at an absolute path.
    pub fn dir(self, path: &str) -> Self {
        self.insert(parse_segments(path), Node::dir(false))
    }

    /// Declare a hidden directory at an absolute path.
    pub fn hidden_dir(self, path: &str) -> Self {
        self.insert(parse_segments(path), Node::dir(true))
    }

    /// Declare a file at an absolute path with the given size in bytes.
    ///
    /// The content is unspecified; reads yield `size` zero bytes. Use
    /// [`Self::file_with_content`] when the bytes matter.
    pub fn file(self, path: &str, size: u64) -> Self {
        self.insert(
            parse_segments(path),
            Node::file(FileBody::Declared(size), false),
        )
    }

    /// Declare a file with explicit content; its size is the content length.
    pub fn file_with_content(self, path: &str, content: impl Into<Vec<u8>>) -> Self {
        self.insert(
            parse_segments(path),
            Node::file(FileBody::Bytes(content.into()), false),
        )
    }

    /// Declare a metadata-only link. `target_kind` is an ordinary metadata
    /// hint; `None` models a broken or unknown target. No target path is stored
    /// or followed, and reading the link is refused regardless of the hint.
    pub fn symlink(self, path: &str, target_kind: Option<TargetKind>) -> Self {
        self.insert(parse_segments(path), Node::symlink(target_kind, false))
    }

    /// Lossless-name counterpart of [`Self::symlink`].
    pub fn symlink_named(
        self,
        parent: &str,
        name: impl Into<VfsName>,
        target_kind: Option<TargetKind>,
    ) -> Self {
        self.insert(
            child_segments(parent, name.into()),
            Node::symlink(target_kind, false),
        )
    }

    /// Declare a hidden file at an absolute path with the given size in bytes.
    pub fn hidden_file(self, path: &str, size: u64) -> Self {
        self.insert(
            parse_segments(path),
            Node::file(FileBody::Declared(size), true),
        )
    }

    /// Declare a directory named `name` under `parent`.
    ///
    /// `parent` is a UTF-8 absolute path string (as with [`Self::dir`]); `name`
    /// accepts anything convertible to [`VfsName`] — including a non-UTF-8
    /// `OsString`/`OsStr` built via platform-specific constructors — so fixtures
    /// can exercise exact non-UTF-8 round-trip through
    /// [`quickthorn_vfs::VfsProvider::list`] on any host OS. TOML fixtures cannot
    /// express this (TOML is UTF-8 by definition); use this builder method
    /// instead.
    pub fn dir_named(self, parent: &str, name: impl Into<VfsName>) -> Self {
        self.insert(child_segments(parent, name.into()), Node::dir(false))
    }

    /// Hidden-directory counterpart of [`Self::dir_named`].
    pub fn hidden_dir_named(self, parent: &str, name: impl Into<VfsName>) -> Self {
        self.insert(child_segments(parent, name.into()), Node::dir(true))
    }

    /// File counterpart of [`Self::dir_named`] — see its docs for non-UTF-8 support.
    pub fn file_named(self, parent: &str, name: impl Into<VfsName>, size: u64) -> Self {
        self.insert(
            child_segments(parent, name.into()),
            Node::file(FileBody::Declared(size), false),
        )
    }

    /// Hidden-file counterpart of [`Self::file_named`].
    pub fn hidden_file_named(self, parent: &str, name: impl Into<VfsName>, size: u64) -> Self {
        self.insert(
            child_segments(parent, name.into()),
            Node::file(FileBody::Declared(size), true),
        )
    }

    /// Set the flags reported by listing and metadata for a declared entry.
    /// A flag of `None` is unknown.
    pub fn entry_attributes(
        mut self,
        path: &VPath,
        attributes: EntryAttributes,
    ) -> Result<Self, FakeVfsError> {
        let node = self.nodes.get_mut(path.segments()).ok_or_else(|| {
            FakeVfsError::Other(format!(
                "declare entry `{path}` before setting its attributes"
            ))
        })?;
        node.entry_attributes = attributes;
        Ok(self)
    }

    /// Mark a declared file as one that a read would first download.
    pub fn online_only(mut self, path: &str) -> Self {
        if let Some(node) = self.nodes.get_mut(&parse_segments(path)) {
            node.online_only = true;
        }
        self
    }

    /// Have the built fake report `width` from
    /// [`quickthorn_vfs::VfsProvider::parallel_items`] (default one).
    pub fn parallel_items(mut self, width: usize) -> Self {
        self.parallel_items = width;
        self
    }

    /// Opt in or out of [`quickthorn_vfs::Capabilities::staged_readback`] (default `true`).
    pub fn with_staged_readback(mut self, enabled: bool) -> Self {
        self.staged_readback = enabled;
        self
    }

    /// Opt in or out of [`quickthorn_vfs::Capabilities::set_mtime`] (default `true`).
    pub fn with_set_mtime(mut self, enabled: bool) -> Self {
        self.set_mtime = enabled;
        self
    }

    /// Opt in or out of [`quickthorn_vfs::Capabilities::set_windows_attrs`] (default `true`).
    pub fn with_set_windows_attrs(mut self, enabled: bool) -> Self {
        self.set_windows_attrs = enabled;
        self
    }

    /// Opt in or out of [`quickthorn_vfs::Capabilities::set_posix_mode`] (default `true`).
    pub fn with_set_posix_mode(mut self, enabled: bool) -> Self {
        self.set_posix_mode = enabled;
        self
    }

    fn insert(mut self, key: Key, node: Node) -> Self {
        self.nodes.insert(key, node);
        self
    }

    pub fn build(self) -> FakeVfs {
        FakeVfs::from_nodes(self.nodes)
            .with_read_only(self.read_only)
            .with_parallel_items(self.parallel_items)
            .with_staged_readback(self.staged_readback)
            .with_set_mtime(self.set_mtime)
            .with_set_windows_attrs(self.set_windows_attrs)
            .with_set_posix_mode(self.set_posix_mode)
    }
}

/// Load a tree from the TOML fixture schema documented at the module level.
pub(crate) fn from_toml(toml_src: &str) -> Result<FakeVfs, FakeVfsError> {
    let fixture: FixtureDoc =
        toml::from_str(toml_src).map_err(|e| FakeVfsError::Parse(e.to_string()))?;

    let mut builder = FakeVfsBuilder::new();
    for (path, entry) in fixture.entry {
        let mut node = match entry.kind.as_str() {
            "dir" => Node::dir(entry.hidden),
            "file" => {
                let size = entry.size.ok_or_else(|| {
                    FakeVfsError::Other(format!("file entry `{path}` missing `size`"))
                })?;
                Node::file(FileBody::Declared(size), entry.hidden)
            }
            "symlink" => {
                let target = match entry.target_kind.as_deref() {
                    Some("file") => Some(TargetKind::File),
                    Some("dir") => Some(TargetKind::Dir),
                    None => None,
                    Some(other) => {
                        return Err(FakeVfsError::Other(format!(
                            "unknown target_kind `{other}` for link `{path}`"
                        )))
                    }
                };
                Node::symlink(target, entry.hidden)
            }
            other => {
                return Err(FakeVfsError::Other(format!(
                    "unknown kind `{other}` for entry `{path}`"
                )));
            }
        };
        node.entry_attributes = EntryAttributes {
            readonly: entry.readonly,
            system: entry.system,
            executable: entry.executable,
        };
        builder = builder.insert(parse_segments(&path), node);
    }
    Ok(builder.build())
}

#[derive(Debug, Deserialize)]
struct FixtureDoc {
    #[serde(default)]
    entry: BTreeMap<String, FixtureEntry>,
}

#[derive(Debug, Deserialize)]
struct FixtureEntry {
    kind: String,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    hidden: bool,
    readonly: Option<bool>,
    system: Option<bool>,
    executable: Option<bool>,
    #[serde(default)]
    target_kind: Option<String>,
}
