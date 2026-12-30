## ADDED Requirements

### Requirement: Folded favorite groups are remembered on this machine
Core SHALL keep the IDs of folded favorite groups in a versioned TOML file beside the resolved favorites file, named after its stem with a `-view.toml` suffix (default `data_dir()/hotlist-view.toml`). It SHALL hold at most 256 group IDs. Groups SHALL be unfolded unless recorded there, and core SHALL NOT fold or unfold a group on its own. Folding SHALL NOT change the favorites file, its revision, its version or the favorite-state sidecar, and SHALL be excluded from favorites export and import. Writes SHALL reload, merge the requested change, drop IDs of groups absent from the currently loaded valid favorites and replace the file atomically under a lock. When the favorites store failed to load, no ID SHALL be dropped. The core crate SHALL ship a checked example.

A missing file SHALL mean nothing is folded and SHALL NOT create one. A malformed or oversized file SHALL be preserved under a `.corrupt` sibling name and treated as empty with a diagnostic. A file with a newer version SHALL be left untouched, and folding SHALL then last for the session only. A failed write SHALL keep the fold for the session and report a diagnostic. None of these SHALL affect favorites or navigation.

#### Scenario: Fold survives a restart
- **WHEN** group `Media` is folded and a new process opens the same favorites file
- **THEN** `Media` is folded and every other group is unfolded

#### Scenario: Folding does not disturb an open edit
- **WHEN** a group is folded while a manager draft holds the current favorites revision
- **THEN** the favorites file bytes and revision are unchanged and saving the draft raises no conflict

#### Scenario: Saving more favorites never folds anything
- **WHEN** the collection grows from 40 to 200 favorites with no fold command
- **THEN** every group is still unfolded

#### Scenario: Two processes fold different groups
- **WHEN** two processes that loaded the same file each fold a different group
- **THEN** a fresh load has both groups folded
