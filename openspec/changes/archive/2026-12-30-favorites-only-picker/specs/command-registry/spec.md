## ADDED Requirements

### Requirement: Favorite groups fold through a shared command
The registry SHALL expose `hotlist.fold_groups`, taking whether to fold or unfold and either a list of group IDs or all groups. It SHALL be headless, SHALL have no default chord, and its ID and argument schema SHALL be frozen by the catalog snapshot. An unknown group ID SHALL be refused with a typed error and change nothing. Repeating a fold that is already in effect SHALL succeed without writing.

#### Scenario: Fold from the command line
- **WHEN** `quickthorn-cli` executes `hotlist.fold_groups` for one group and then queries the Favorites outline
- **THEN** that group is reported folded and its entries take no position

#### Scenario: Unknown group is refused
- **WHEN** the command names one existing and one unknown group
- **THEN** it returns a typed error naming the unknown ID and neither group's state changes

### Requirement: The picker shortcut moves through the picker's views
While the Favorites picker is open, a single-chord, argument-free binding of `hotlist.go` SHALL switch to the picker's next view instead of closing it or opening another picker. The order SHALL be Favorites, Recent, Open tabs, Project when available, Suggested when available, then Favorites again. Typed text SHALL be kept. The hint SHALL show the live binding and the name of the next view. Escape SHALL remain the keyboard way to close. A binding that carries a favorite ID SHALL NOT switch views.

#### Scenario: Ctrl+D twice reaches recents
- **WHEN** the user presses Ctrl+D twice inside a project folder
- **THEN** the picker shows the Recent view with search focused

#### Scenario: Rebound shortcut works the same way
- **WHEN** the user has rebound the picker to Ctrl+B and presses Ctrl+B while it is open
- **THEN** the picker shows its next view and the hint names Ctrl+B
