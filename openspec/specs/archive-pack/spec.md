# archive-pack Specification

## Purpose
Define the archive formats, encryption options and publication guarantees for packing files and directories.

## Requirements

### Requirement: Pack job creates an archive from sources
The operation engine SHALL accept a pack job that takes one or more source paths and a single destination archive path. The destination filename’s extension SHALL select the archive format among `.zip`, `.tar`, `.tar.gz`, `.tgz`, `.tar.xz`, `.txz`, `.tar.zst`, `.tzst`, `.tar.bz2`, `.tbz2`, and `.7z`. An unsupported destination extension (including `.iso` and `.rar`) MUST fail the job before mutating the destination. Directory sources SHALL be included recursively as archive members. Tar-family destinations SHALL be encoded as a stream from the tar builder through the compressor into the staged destination, without holding the whole archive in memory. Progress SHALL be reportable in member bytes; cancellation or failure before publish MUST leave no half-written archive observable at the destination path.

#### Scenario: Pack zip from two files
- **WHEN** a pack job runs with sources `a.txt` and `b.txt` and destination `out/backup.zip`
- **THEN** after completion `backup.zip` exists and listing/reading it yields members for `a.txt` and `b.txt` with matching bytes

#### Scenario: Pack a mixed ZIP for standard readers
- **WHEN** a plain ZIP contains compressible text, tiny files and compressed media
- **THEN** Quickthorn uses Deflate for text and Stored for tiny files and recognized compressed media, preserving selection order and complete local headers
- **AND** members that would exceed Quickthorn's expansion ratio limit use Stored without weakening the reader's limit
- **AND** duplicate member names fail before publication

#### Scenario: Pack 7z from files and directories
- **WHEN** a pack job runs with sources `a.txt` and `docs/` and destination `out/backup.7z`
- **THEN** after completion `backup.7z` exists and listing/reading it through the 7z provider yields `a.txt` and `docs/` members with matching bytes

#### Scenario: Pack compressed tar variants round-trip
- **WHEN** pack jobs run with sources `a.txt` and `docs/` and destinations `out/b.tar.xz`, `out/b.tar.zst`, and `out/b.tar.bz2`
- **THEN** each archive sniffs as its own kind and listing/reading it yields `a.txt` and `docs/` members with matching bytes

#### Scenario: Unknown extension refuses before write
- **WHEN** a pack job is submitted with destination `out/backup.rar` or `out/image.iso`
- **THEN** the job fails without creating or replacing the destination

#### Scenario: Cancel before publish leaves dest untouched
- **WHEN** a pack job is cancelled after scan but before the destination is published
- **THEN** the destination path either does not exist or still has its pre-job bytes

#### Scenario: Cancel during 7z compression
- **WHEN** a user cancels while a large member or a batch of small members is being compressed
- **THEN** the packer checks for interruption between chunks and stops without publishing or reporting an encoding failure
- **AND** progress counts member bytes consumed by the encoder, excluding read-ahead
- **AND** the desktop shows archive finalization without a transfer ETA once all member bytes have been consumed

### Requirement: Pack can store files without compression
A pack job SHALL accept `no_compression`, false by default. For a `.zip` destination every member SHALL then use the Stored method. A `.tar` destination accepts it unchanged. Any other format MUST be refused before any write, naming the formats that can be used. The choice SHALL be kept in the queue journal so a resumed job packs the same way, and SHALL be available from `quickthorn-cli pack --no-compression`, the desktop dialog and the terminal dialog.

#### Scenario: Stored ZIP
- **WHEN** compressible files are packed into `out/b.zip` with `no_compression = true`
- **THEN** every member uses the Stored method and reads back with its original bytes

#### Scenario: Compressing format is refused
- **WHEN** a pack job targets `out/b.tar.gz` or `out/b.7z` with `no_compression = true`
- **THEN** the job is refused before any write and the message names `.zip` and `.tar`

### Requirement: Pack conflicts use ConflictPolicy
When the destination archive path already exists, the pack job SHALL honour the job’s `ConflictPolicy` the same way copy does for an existing dest file (ask / overwrite / skip / fail as configured). Overwrite MUST replace the entire archive atomically only after a successful pack of the new content.

#### Scenario: Overwrite replaces whole archive
- **WHEN** destination `backup.zip` already exists and pack runs with overwrite
- **THEN** after completion the archive contains the new sources’ members, not a mix of old and new members from a torn write

#### Scenario: Fail policy leaves existing archive
- **WHEN** destination exists and conflict policy is fail
- **THEN** the job fails and the existing archive bytes are unchanged

### Requirement: file.pack submits pack with NameArgs
The command registry and workspace SHALL expose `file.pack` taking a non-empty name. Sources SHALL be the current selection, or the cursor entry when the selection is empty (same rule as `file.copy`). The destination SHALL be the other pane’s current directory joined with the supplied name. Keystroke submission SHALL use `ConflictPolicy::Ask` unless a later explicit policy override exists.

#### Scenario: Pack with selection and name
- **WHEN** two files are selected, the other pane is `/out`, and `file.pack` runs with name `bundle.zip`
- **THEN** a pack job is submitted with those sources and destination `/out/bundle.zip`

#### Scenario: Missing name is rejected
- **WHEN** `file.pack` is dispatched without a name
- **THEN** argument validation returns a typed error and no job is submitted

### Requirement: Pack can encrypt zip and 7z archives with a password
A pack job SHALL accept an optional encryption request `{ method: aes256, encrypt_names: bool }` with a password supplied through a write-only field. For `.zip` destinations every file member SHALL be encrypted with WinZip AES-256; ZipCrypto MUST NOT be offered for creation. For `.7z` destinations members SHALL be encrypted with AES-256, and `encrypt_names = true` SHALL also encrypt the archive headers, provided the 7z implementation passes a round-trip test against a 7-Zip-created reference fixture; otherwise encrypted `.7z` pack SHALL be refused with a typed `ArchiveEncryptionUnsupported` before any write. Encryption with a tar-family destination, `encrypt_names = true` with `.zip`, or an empty password SHALL be refused before any write. The password MUST NOT be stored in the job journal, job events, history, or API snapshots.

#### Scenario: AES zip round-trips with the password
- **WHEN** a pack job creates `out/secret.zip` from `a.txt` with method `aes256` and password `fixture-pw`
- **THEN** reading `a.txt` from the archive with an empty password source returns `ArchivePasswordRequired`, and with `fixture-pw` returns the original bytes

#### Scenario: Encrypted names are refused for zip
- **WHEN** a pack job targets `out/secret.zip` with `encrypt_names = true`
- **THEN** the job is refused with a typed error and no destination file is created

#### Scenario: Encryption with tar is refused
- **WHEN** a pack job targets `out/b.tar.xz` with an encryption request
- **THEN** the job is refused with a typed error before any write

#### Scenario: Pack password never reaches the journal
- **WHEN** an encrypted pack job with password `fixture-pw` completes
- **THEN** the queue journal, emitted job events, and job history contain no occurrence of `fixture-pw`
