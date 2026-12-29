# archive-encryption Specification

## Purpose
Define how Quickthorn requests, verifies, retains and forgets archive passwords when users browse archives or run file operations.

## Requirements

### Requirement: Missing archive passwords are typed refusals answered by a command
When an archive operation needs a password that the session password store does not hold, core SHALL return a typed `ArchivePasswordRequired` refusal that names the archive path, the scope (`Headers` or `Members`), and the encryption method (`ZipCrypto`, `ZipAes`, or `SevenZAes`). A frontend SHALL answer by dispatching `archive.unlock { archive, password }` and then repeating the original request; core MUST NOT call back into a frontend to ask. `archive.unlock` SHALL verify the password eagerly where the format allows it (zip AES verifier, 7z header decryption) and SHALL return `ArchivePasswordRejected` without storing a password that fails verification. Where eager verification is impossible, the password SHALL be stored, and a later failed verification SHALL remove it and return `ArchivePasswordRejected`.

#### Scenario: Enter header-encrypted 7z, unlock, and retry
- **WHEN** a pane enters a header-encrypted `.7z` fixture with an empty store, then `archive.unlock` runs with the correct password, then the enter is repeated
- **THEN** the first enter returns `ArchivePasswordRequired` with scope `Headers` and no mount is left behind, the unlock succeeds, and the repeated enter lists the members

#### Scenario: Wrong password is rejected and not stored
- **WHEN** `archive.unlock` runs for an AES zip fixture with a wrong password
- **THEN** it returns `ArchivePasswordRejected` and a following member read still returns `ArchivePasswordRequired`

#### Scenario: One unlock serves view and copy
- **WHEN** an encrypted zip member is opened with F3 after `archive.unlock`, and the same member is then copied out
- **THEN** neither request returns a password refusal

### Requirement: Zip and 7z encrypted members are readable with a password
With a correct password in the store, the zip provider SHALL read ZipCrypto and WinZip AES-128, AES-192, and AES-256 members, and the 7z provider SHALL read AES-256 members and AES-256-encrypted headers. Passwords SHALL be applied as UTF-8 bytes for zip and as the 7z format's UTF-16LE encoding for 7z. A ZipCrypto member whose 1-byte check passes but whose CRC fails at the end SHALL yield `ArchivePasswordRejected` (or a typed CRC error when the method cannot distinguish the cause), and staged destinations of that read MUST NOT be published.

#### Scenario: Each zip method reads with its password
- **WHEN** fixtures encrypted with ZipCrypto, AES-128, AES-192, and AES-256 are read with their passwords
- **THEN** every member returns its original bytes

#### Scenario: ZipCrypto false accept never publishes wrong bytes
- **WHEN** a copy job reads a ZipCrypto member with a wrong password that passes the 1-byte check
- **THEN** the item fails with a typed password or CRC error and the destination file does not exist

### Requirement: Archive passwords are kept only in bounded session memory
`quickthorn-core` SHALL keep archive passwords in an in-memory store keyed by the archive's absolute `VPath` (including any outer archive), size, and modification time. The store SHALL hold at most 64 entries with least-recently-used eviction. Stored and evicted values SHALL be zeroized on removal, and the password type's `Debug` and `Display` SHALL be redacted. With `archive.remember_passwords = while_open` an archive's password SHALL be removed when its last mount is unmounted and no job holds it; with `until_exit` it SHALL remain until Quickthorn exits or `archive.forget_passwords` runs. A change of the archive's size or modification time SHALL make the stored password inapplicable.

#### Scenario: Leaving the archive forgets the password by default
- **WHEN** an encrypted zip is unlocked, entered, and then left so its mount is removed, with the default setting
- **THEN** entering it again and reading a member returns `ArchivePasswordRequired`

#### Scenario: Until-exit mode keeps the password across mounts
- **WHEN** the same steps run with `archive.remember_passwords = until_exit`
- **THEN** the second read succeeds without a password refusal

#### Scenario: Forget clears every password
- **WHEN** `archive.forget_passwords` runs after two archives were unlocked
- **THEN** reads from both return `ArchivePasswordRequired`

#### Scenario: Store is bounded
- **WHEN** 65 distinct archives are unlocked in turn
- **THEN** the store holds 64 entries and the least recently used archive's password is gone

### Requirement: Archive passwords are never persisted or logged
Archive passwords MUST NOT be written to `settings.toml`, `session.toml`, the queue journal, job history, emitted events, API responses, error text, crash reports, or `tracing` output, and MUST NOT be stored in the OS keychain by this capability. Wire fields that carry a password SHALL be write-only: they deserialize but are never serialized.

#### Scenario: A fixture password leaves no trace on disk or in logs
- **WHEN** a test unlocks an archive with a distinctive fixture password, unpacks it, packs a new encrypted archive, saves the session, and captures `tracing` output at trace level
- **THEN** none of the session file, settings file, queue journal, captured events, or captured log text contains the fixture password

#### Scenario: Debug output is redacted
- **WHEN** the password type and an `archive.unlock` argument value are formatted with `Debug`
- **THEN** the output contains a redaction marker and not the password

### Requirement: Unpack, Test archive, and transfers ask through a parked question
When an Unpack, TestArchive, Copy, or Move item needs an archive password that the store does not hold, the job SHALL park with an `ArchivePassword` question naming the archive, the method, and the attempt number, instead of failing the job. The available answers SHALL be `Retry` (after `archive.unlock`), `SkipEncrypted` (encrypted members of that archive become typed per-item skips; TestArchive reports them as encrypted), and `Cancel`. A wrong password on `Retry` SHALL re-park with the attempt number increased. The journal SHALL record the question and the non-secret answer only; a job resumed after restart SHALL park again because the store is empty.

#### Scenario: Unpack parks, unlocks, and completes
- **WHEN** an Unpack job runs on an AES zip fixture with an empty store, the frontend calls `archive.unlock` with the correct password, and answers `Retry`
- **THEN** the job parks once, then completes with every member extracted with matching bytes

#### Scenario: Skip encrypted leaves the rest
- **WHEN** an Unpack job on a zip with one encrypted and two plain members is answered `SkipEncrypted`
- **THEN** the two plain members are extracted and the encrypted member is recorded as a typed skip

#### Scenario: Restart re-asks
- **WHEN** the process exits while an Unpack job of an encrypted archive is parked or running, and a new process resumes the queue
- **THEN** the job parks with an `ArchivePassword` question and the journal holds no password

### Requirement: quickthorn-cli reads archive passwords from stdin only
The `quickthorn-cli` archive one-shots (`unpack`, `archive-test`, `pack`) SHALL accept `--password-stdin`, which reads exactly one line from standard input, strips a trailing line ending, and refuses an empty line or more than 1,024 bytes. `pack` SHALL accept `--encrypt aes256` and `--encrypt-names`. `quickthorn-cli` MUST NOT accept a password as a command-line value or from an environment variable. The workspace session SHALL accept `exec archive.unlock {"archive":…,"password":…}` and `exec archive.forget_passwords` on its stdin. With `--json`, a missing or wrong password SHALL print the typed error kind (`archive_password_required`, `archive_password_rejected`) and exit with a distinct documented exit code, without echoing the password.

#### Scenario: Headless unpack of an encrypted zip
- **WHEN** `printf 'fixture-pw\n' | quickthorn-cli unpack secret.zip --dest out --password-stdin --json` runs on an AES zip fixture
- **THEN** the command exits 0, `out/` holds the members with matching bytes, and the JSON output does not contain `fixture-pw`

#### Scenario: Missing password is typed in JSON
- **WHEN** `quickthorn-cli archive-test secret.7z --json` runs on a header-encrypted fixture without `--password-stdin`
- **THEN** the output carries kind `archive_password_required` with scope `Headers` and the process exits with the documented password-required code

#### Scenario: Workspace session unlock
- **WHEN** a `quickthorn-cli workspace` script runs `exec archive.unlock` with the fixture password, then navigates into the header-encrypted 7z and queries the window
- **THEN** the window lists the archive members

### Requirement: Desktop and TUI prompt for archive passwords
Desktop and TUI SHALL answer `ArchivePasswordRequired` and parked `ArchivePassword` questions with a masked password prompt that names the archive, explains that the password is kept only in memory, offers Cancel (and Skip encrypted files for parked jobs), and shows `ArchivePasswordRejected` as an inline error that keeps the prompt open. The pack dialogs SHALL offer "Encrypt with a password" with password and confirmation fields, and "Also hide file names" enabled only for `.7z`, and SHALL state that Windows Explorer cannot open AES-encrypted zip files. Both frontends SHALL drive these flows only through the shared core commands.

#### Scenario: Desktop retries after unlock
- **WHEN** the desktop enters a header-encrypted 7z and the prompt is answered with the correct password
- **THEN** the pane shows the archive members without a second prompt

#### Scenario: TUI shows a wrong password inline
- **WHEN** the TUI prompt is answered with a wrong password
- **THEN** the prompt stays open with the rejected-password message and the typed characters are not rendered
