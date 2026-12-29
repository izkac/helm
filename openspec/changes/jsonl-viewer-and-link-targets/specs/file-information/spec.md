## ADDED Requirements

### Requirement: Open a link's target in the opposite pane

For a symbolic link, junction or mount point in a local pane, Quickthorn SHALL resolve one level of its target and open the target's parent folder in the opposite pane with the target selected, leaving the active pane unchanged. Quickthorn SHALL NOT follow further links. Broken, looping and non-local targets SHALL be reported instead.

#### Scenario: Junction to a build folder

- **WHEN** the cursor is on a junction pointing to another local folder
- **THEN** the opposite pane shows that folder's parent with the folder selected

#### Scenario: Broken link

- **WHEN** the link target does not exist
- **THEN** Quickthorn reports the link as broken and no pane changes
