## 1. JSON Lines

- [ ] 1.1 Test and implement record stepping, bounded parsing, malformed records and field-path copy, including keys that need quoting.

## 2. Link targets

- [ ] 2.1 Test and implement one-level target resolution for symbolic links, junctions and mount points, with broken, looping and non-local targets.
- [ ] 2.2 Open the target in the opposite pane with selection.

## 3. API and frontends

- [ ] 3.1 Add the viewer mode, record window and link command; update snapshots.
- [ ] 3.2 Wire desktop, TUI and `quickthorn-cli`.

## 4. Product loop

- [ ] 4.1 Through `quickthorn-cli`, open a JSON Lines file with a valid, a malformed and an oversized record; step through them and copy a nested field path. Create a junction and a broken symbolic link, run the link command on each, and assert the opposite pane and the reported outcome.
- [ ] 4.2 Update the user guide.
