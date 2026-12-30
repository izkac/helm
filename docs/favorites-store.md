# Favorites storage

Favorites remain in `data_dir()/hotlist.toml`. Desktop/TUI `QUICKTHORN_HOTLIST_FILE`
and CLI `--hotlist-store` select the same typed store; the override is an
explicit file path, with the existing frontend path-resolution rules. A missing
file means an empty collection. Reading it creates neither a file nor a parent
directory. A configured malformed or inaccessible file reports its path and
cause. Desktop keeps the last valid cached page and disables writes until a
successful refresh; CLI startup reports the typed error.

The checked [example](../crates/quickthorn-core/hotlist.toml.example) is a valid
version 2 document followed by commented, valid version 3 and version 4 documents
(see [Pairs and view presets](#pairs-and-view-presets-version-3) and
[Dynamic targets](#dynamic-targets-version-4)). Tests load all three through the
store's own validation.
`version` and nonnegative numeric `revision` are required. Ordered `group` and
`favorite` arrays default empty. Unknown document/record/target fields are
rejected. Records carry opaque stable `id`, display `name`, typed `target`, and
optional `group_id`, `alias` and `quick_key`. Labels may repeat. Aliases and group
names are unique after Unicode lowercase comparison. Quick keys are unique
slots 1–9; assigning one identifies the saved record across sorting/filtering.
Group deletion leaves its favorites ungrouped. Every mutation changes shortcut
metadata only, never a destination folder's name or contents.

| Field | Bound |
| --- | --- |
| File | 16 MiB |
| Favorites / groups | 10,000 / 256 |
| Name / group name | 256 UTF-8 bytes, nonblank, no control characters |
| Alias | 64 UTF-8 bytes, nonblank, no control characters |
| ID | 128 ASCII bytes, letters/digits/hyphen/underscore |
| Encoded target | 64 KiB of JSON target encoding |
| Page | 50 by default, 200 maximum; excessive requests fail |

`local` targets hold exact VPath components, preserving case. Text components
use `kind = "text", value = "…"`. Non-UTF-8 Unix names use `kind = "native",
encoding = "unix-bytes", hex = "…"`; unpaired Windows UTF-16 uses
`encoding = "windows-utf16le"` and hexadecimal little-endian bytes. Such native
encodings are accepted on their own OS, and never recovered by parsing a lossy
display path. Empty, separator, NUL and traversal components are refused.

`saved_connection` targets hold `connection_id` and a slash-separated
`relative_path` within that connection's provider root, without leading slash,
empty internal components, backslash or traversal. They contain neither
credentials nor transient mount identity. Copied SFTP/SMB addresses encode
URI-sensitive names and path components, so pasting them into explicit folder
navigation preserves the exact typed target. `unresolved_legacy` retains an old
path and repair reason when migration cannot recover a durable identity; it
also retains potentially mounted archive paths for repair rather than guessing
that their displayed path is a physical folder. It
cannot be added as a new shortcut. Repair edits its target while retaining its
record ID.

## Folded groups

Which groups are folded in the pickers is kept in its own small file next to the
favorites file, named after it: `hotlist-view.toml` for `hotlist.toml`. It holds a
version and at most 256 group IDs, and never any favorite, name or path. Import,
export and backups leave it out, and folding does not change the favorites
revision.

A missing file means nothing is folded. A damaged one is set aside as
`hotlist-view.toml.corrupt` when you next fold a group, and the pickers say so. A
file from a newer Quickthorn is left alone: folding still works until you close
Quickthorn, but is not saved. Deleting the file only unfolds every group. Another
running window sees a fold after **Refresh Favorites** or a restart. Older versions
ignore the file.

## Pairs and view presets (version 3)

A favorite is a single folder (no `kind`, one `target`) or a pair
(`kind = "pair"` with `left` and `right` target tables and no `target`; the only
accepted `kind` value is `"pair"`). Each folder target and each pair side may
carry an optional `view` preset. Every preset field is optional, so a partial
preset sets only what it names; an empty `view` table means no preset.

| Preset field | Bound |
| --- | --- |
| `sort` | `key` = `name`, `ext`, `size` or `mtime`, and `direction` = `asc` or `desc`; both required |
| `filter` | 1-256 UTF-8 bytes, no control characters |
| `hidden` | `show` or `hide` |
| `landing` | exactly `newest-file` (a hyphen, not an underscore) |

Pair sides are local or saved-connection targets with the same bounds as a
folder; an unresolved legacy target is kept only on migrated single-folder
records and is refused on a pair side. Unknown keys are
rejected at record, target, `view` and `sort` level, and a v2 file holding
`kind = "pair"` or a `view` table is refused with a syntax error and never
replaced.

**The lowest required version is written.** Dynamic targets require version 4,
including either side of a pair. Without dynamic targets, a pair or non-empty
`view` requires version 3; otherwise Quickthorn writes version 2. Quickthorn reads versions
1 through 4 and refuses anything newer. Removing the last dynamic target permits
v3 again; removing every pair and preset as well permits v2 on the next write.

**v2 backup.** Before the first version 3 write over a version 2 file, Quickthorn
creates `<file>.v2.bak` (for example `hotlist.toml.v2.bak`) holding the version 2
bytes, and only then replaces the file. If the backup cannot be created, nothing
is written. An existing `.v2.bak` is left untouched and the write goes ahead:
after a downgrade, every later re-upgrade would otherwise fail on the stale
backup. The backup therefore holds the file as it was before the first upgrade,
not before the latest one. The `.v1.bak` migration backup described below is
unchanged and keeps its identical-or-fail rule.

**Downgrade to an older Quickthorn build (v2 only).** Older builds reject version 3.
Either:

1. Replace or remove every dynamic target, pair and preset in a current Quickthorn.
   The next write is version 2, so the older build can read the remaining
   favorites; or
2. Close every writer and explicitly restore `hotlist.toml.v2.bak` over
   `hotlist.toml`. This loses every edit made since the backup was taken,
   including favorites added after the upgrade. Keep the version 3 file
   elsewhere if you may want it back.

Destination folders are unaffected either way.

## Dynamic targets (version 4)

Version 4 retains the v3 pair and view-preset schema. A folder or either pair
side can additionally hold one of these targets:

```toml
version = 4
revision = 0

[[favorite]]
id = "daily-reports"
name = "Daily reports"
[favorite.target]
kind = "template"
template = "{documents}/Reports/{yyyy}/{mm}"

[[favorite]]
id = "server-reports"
name = "Server reports"
[favorite.target]
kind = "remote_template"
connection_id = "reports-server"
template = "Reports/{yyyy}/{mm}"
```

The connection identity is stable; loading a document does not connect or require
that connection to be available. Remote templates are relative to its provider
root and accept date tokens and brace escapes only. Local-only tokens are
refused on either remote pair side. The canonical stored template has at most
4,096 UTF-8 bytes and 32 tokens. Loaded invalid templates report the record ID
and byte offset, including a remote local-only-token cause. See the
[token and input rules](user-guide.md#dynamic-favorites) for all placement,
escape, native-input and resolved-path limits.

Loading preserves canonical text. It never converts `%NAME%`, `$NAME` or
`${NAME}`, expands environment variables, resolves tokens, checks a destination
or creates folders. Native-variable conversion belongs to explicit Dynamic
add/edit/draft input. Literal `local` and `saved_connection` records retain their
existing meaning. Template identity is its saved kind and canonical text (and
connection for remote targets), not today's concrete result; distinct templates
that resolve to the same folder remain distinct records.

**Backup before a version raise.** Before replacing an existing v2 or v3 file
with a higher version, Quickthorn exclusively creates `<file>.v2.bak` or
`<file>.v3.bak`, respectively, containing the prior bytes. A direct v2-to-v4
raise therefore creates a v2 backup. Backup failure prevents publication. An
existing regular backup is kept unchanged on a later re-upgrade; a directory at
the backup path is an error. Failed publication does not adopt the proposed
entries or revision. The v1 migration's byte-identical-or-fail backup rule below
is unchanged.

**Use an older build.** A v3-only reader rejects v4 without changing the file;
the API version is separate from this store version. To keep pairs and presets,
replace every dynamic target with a literal target or remove it in a current
Quickthorn. The next write uses v3 (or v2 when no pair or preset remains). To restore
an earlier document instead, close every writer, preserve the current file, and
explicitly restore the appropriate existing `.v3.bak` or `.v2.bak`. That backup
may predate the latest upgrade and loses later metadata edits. This does not
modify destination folders. Invalid-file refresh retains the previous valid
entries and revision and disables mutation until the file is repaired; it does
not partially adopt an earlier valid record from the corrupt document.

## Legacy migration and transactions

Versionless files are explicitly treated as version 1. Migration rechecks the
complete document under an OS writer lock, validates all entries, then writes
an exclusive `<file>.v1.bak` containing the original bytes before atomically
publishing v2. Legacy name/path/order and separate same-target aliases survive;
new IDs are persisted once. Duplicate legacy names and unsupported future
versions are refused without modifying the original. If replacement fails,
the original and rollback backup remain. A retry reuses a byte-identical
backup; a different pre-existing backup is preserved and causes an error.

To roll back, close every writer, keep the v2 file elsewhere, then restore the
`.v1.bak` to the original path before opening an older Quickthorn build. Older v1
builds reject v2. Metadata added after migration is absent from the v1 backup;
keep the v2 copy if it will be needed again. Destination folders are unaffected.

Transactions reload under a persistent `<file>.lock` OS lock. The wait is
bounded to 500 ms and desktop performs it outside the workspace mutex. The OS
releases locks after process exit; Quickthorn does not steal locks by age or unlink a
live lock inode. Each writer creates its own exclusive PID/sequence temporary
sibling, writes and synchronizes it, closes it, then atomically replaces the
destination. Failed writes remove only their own temporary file. Unrelated
stale temporaries are ignored as data and left intact.

API revision tokens include the numeric counter and a hash of validated typed
content, so manual edits that omit a counter increment still invalidate an
editor. Explicit edit/remove/reorder/group/Undo operations require the token
the caller read. A same-target Add returns the existing ID without renaming or
reordering it. Undo retains one metadata snapshot in workspace memory and
requires its resulting revision, refusing intervening external writes.

Cached queries never reopen storage. Hosts can perform a cheap metadata
invalidation check outside their workspace lock and reload when it changes;
explicit Refresh rereads contents to support repairs and unusual external
tools that preserve file timestamps. A refresh pairs contents with metadata
from the same opened file. Delayed write/refresh responses cannot rewind newer
live state. API crate 0.2.0 changes Hotlist from a complete name/path array to a
bounded ID/target/revision page; bundled consumers and schema are updated
together, with no separate transport-version negotiation added.

The desktop observes metadata once per second through the bridge, outside the
workspace mutex, and emits `quickthorn://favorites` with no store payload. Consumers
re-query bounded windows; a dirty editor retains its original revision and
draft until an explicit reload/compare. CLI and other hosts can call
`hotlist.refresh`. `Favorite` reads one ID and Hotlist's optional text filter
keeps distinct legacy records even when the combined navigation search merges
their typed destination. Search action hints come from `FolderSearch.bindings`;
the global Favorites entrance continues to use the user's live keymap.
