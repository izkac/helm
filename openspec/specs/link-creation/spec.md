# link-creation Specification

## Purpose
Let users create symbolic links, hard links and Windows junctions in the
opposite pane. Show which kinds the chosen items and destination support,
preserve existing entries on collisions and allow safe Undo.

## Requirements

### Requirement: Create link targets the chosen set and places links in the opposite folder
Quickthorn SHALL provide `file.create_link`, which creates one link per item in the active pane's chosen set (the selection, else the cursor item; the parent entry is never a target). Each link SHALL be placed in the opposite pane's current folder and named after its target's exact name, unless the chosen set has exactly one item and the caller supplies `name`. A `name` with more than one target, or one that is empty, contains a path separator, or is `.` or `..`, SHALL be refused as invalid input before any job is queued. The command SHALL capture the chosen set and destination when it is confirmed, so later selection or navigation does not change what is linked. It SHALL submit one `CreateLinks` job and SHALL NOT block the caller on filesystem work.

#### Scenario: Two selected files get two links in the other pane
- **WHEN** `a.txt` and `b.txt` are selected in the left pane at `/src`, the right pane shows `/dst`, and `file.create_link` runs with `kind = symlink`
- **THEN** one job is queued and completes with symbolic links `/dst/a.txt` and `/dst/b.txt` pointing at `/src/a.txt` and `/src/b.txt`

#### Scenario: A single link can be renamed
- **WHEN** only the cursor item `config.toml` is chosen and `name = "config.local.toml"` is supplied
- **THEN** the link is created as `config.local.toml` in the opposite folder

#### Scenario: A name with several targets is refused
- **WHEN** two items are chosen and `name` is supplied
- **THEN** the command returns a typed invalid-input error and no job is queued

### Requirement: Link kinds have explicit target rules
`file.create_link` SHALL accept `kind` = `symlink` (the default when omitted), `hardlink` or `junction`. A hard link's target MUST be a regular file that is not itself a link. A junction's target MUST be a local directory that is not itself a link, and the link folder MUST be on a provider advertising junction creation. A symbolic link's target may be any existing item. Before mutating anything for an item, Quickthorn SHALL check these rules for that item and SHALL record a typed per-item failure when an item breaks them, without affecting other items in the job.

#### Scenario: Hard link to a folder is refused
- **WHEN** a `hardlink` job's chosen set holds a file and a folder
- **THEN** the file's hard link is created, the folder's item fails with a typed kind-mismatch reason, and the job ends `CompletedWithErrors`

#### Scenario: Junction to a file is refused
- **WHEN** a `junction` job targets a regular file on Windows
- **THEN** the item fails with a typed kind-mismatch reason and nothing is created

### Requirement: Symbolic links store an absolute or a relative target
For `kind = symlink`, `file.create_link` SHALL accept `target_form` = `absolute` (the default) or `relative`. An absolute link SHALL store the target's full provider path. A relative link SHALL store the path from the link's parent folder to the target, computed lexically from the two provider paths, without resolving intermediate links. When no relative path exists (on Windows, different volumes), the item SHALL fail with a typed reason that suggests an absolute target. A `target_form` supplied with `hardlink` or `junction` SHALL be refused as invalid input before any job is queued.

#### Scenario: Relative link survives moving the tree
- **WHEN** a relative symbolic link is created at `/proj/out/data` for target `/proj/shared/data`
- **THEN** the stored target text is `../shared/data`

#### Scenario: Relative target across Windows drives is refused
- **WHEN** a relative symbolic link on `D:\links` targets `C:\work\notes.txt`
- **THEN** the item fails with a typed reason that suggests an absolute target, and nothing is created

#### Scenario: Target form on a hard link is invalid
- **WHEN** `file.create_link` runs with `kind = hardlink` and `target_form = relative`
- **THEN** the command returns a typed invalid-input error and no job is queued

### Requirement: Link target and link folder share one provider
Quickthorn SHALL create a link only when the target and the link folder resolve to the same provider instance. Otherwise the request SHALL be refused as invalid input, saying that the link and its target must be on the same computer or connection, and nothing SHALL be created. Quickthorn SHALL NOT store a path that belongs to another provider.

#### Scenario: Local target with an SFTP destination is refused
- **WHEN** the active pane is local, the opposite pane is an SFTP folder, and `file.create_link` runs
- **THEN** the command returns the typed cross-provider refusal and no link is created on either side

### Requirement: Link refusals are typed and explain the fix
Every link refusal SHALL be a typed error whose primary message says what happened and how to fix it in plain words, without internal paths or error codes. At minimum these SHALL be distinguished: the provider cannot create this kind (unsupported); Windows refused a symbolic link for lack of Developer Mode or the create-symbolic-link privilege (privilege required, suggesting Developer Mode, a junction for folders or a hard link for files); a hard link across volumes (cross-device); the file system does not support links; a kind mismatch; and a cross-provider request. Quickthorn SHALL NOT request elevation or retry with other credentials.

#### Scenario: Symbolic link without Developer Mode on Windows
- **WHEN** a Windows user without Developer Mode or the privilege creates a symbolic link
- **THEN** the item fails with the typed privilege-required reason, the message names Developer Mode and the junction and hard-link alternatives, and no elevation prompt appears

#### Scenario: Hard link to another volume
- **WHEN** a hard link is requested from a file on one volume into a folder on another
- **THEN** the item fails with the typed cross-device reason, and Quickthorn does not copy the file instead

### Requirement: Link options are a bounded side-effect-free query
Quickthorn SHALL provide a `LinkOptions` query for a chosen set and a destination folder. For each kind it returns `available`, `unavailable` with a plain reason, or `partial` with the count of incompatible items. The query SHALL inspect at most 1,024 chosen items with no-follow metadata and SHALL report how many it checked. It SHALL run outside the workspace and listing locks, SHALL create, modify or delete nothing, and SHALL answer the same way when repeated on unchanged state. Its answer is advisory: the job SHALL still check each item when it runs.

#### Scenario: Windows without symbolic-link privilege
- **WHEN** `LinkOptions` runs on Windows for one local folder, and the process lacks Developer Mode and the privilege
- **THEN** `symlink` is `unavailable` with the privilege reason, `junction` is `available`, and `hardlink` is `partial` or `unavailable` because the item is a folder

#### Scenario: Asking twice changes nothing
- **WHEN** `LinkOptions` runs twice for the same set and folder
- **THEN** both answers are equal and the filesystem is unchanged

### Requirement: Desktop and TUI present one Create link dialog
The desktop and the TUI SHALL open a Create link dialog from `file.create_link` without arguments (the default binding, the command palette and, on the desktop, the file context menu). The dialog SHALL show the kinds from `LinkOptions`, with unavailable kinds disabled and their reasons shown, the target form for symbolic links, the destination folder, and either an editable link name (one item) or the item count (several items). For a symbolic link it SHALL show the exact target text that will be stored. It SHALL preselect a kind as `design.md` decision 11 describes. It SHALL submit through `file.create_link` with the desktop's conflict policy for file jobs. Product logic SHALL stay in core.

#### Scenario: Dialog shows the stored relative target
- **WHEN** the user picks Symbolic link and Relative for one item
- **THEN** the dialog shows the relative target text before the user confirms

#### Scenario: Unavailable kind is explained, not hidden
- **WHEN** `LinkOptions` reports `junction` unavailable on Linux
- **THEN** the junction choice is disabled with its reason, and symbolic and hard link remain selectable

### Requirement: quickthorn-cli creates and checks links headlessly
`quickthorn-cli link [--queue DIR] [--wait] [--kind symlink|hardlink|junction] [--relative] [--name NAME] [--on-conflict ask|skip|rename|fail] [--json] <TARGET>... <DEST-DIR>` SHALL submit the same `CreateLinks` job as `file.create_link`. `--check` SHALL instead run `LinkOptions` and create nothing. With `--json`, both forms SHALL print one machine-readable object: the job id, terminal state, per-item created path, stored target text, kind and typed failures for creation, or the per-kind availability for `--check`. The workspace session SHALL accept `file.create_link` with the same arguments. Exit status SHALL be non-zero when a waited job does not end `Completed`.

#### Scenario: Scripted symbolic link with JSON output
- **WHEN** `quickthorn-cli link --wait --relative --json /proj/shared/data /proj/out` runs
- **THEN** it exits 0 and prints JSON with state `Completed`, the created path `/proj/out/data`, kind `symlink` and target text `../shared/data`

#### Scenario: Check creates nothing
- **WHEN** `quickthorn-cli link --check --json --kind hardlink /src/dir /dst` runs
- **THEN** it prints the kind availability with `hardlink` incompatible for the folder, and `/dst` is unchanged
