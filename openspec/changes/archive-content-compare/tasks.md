## 1. Command

- [ ] 1.1 Test and implement the command for two archives and for archive plus folder, including refused selections.
- [ ] 1.2 Classify encrypted and unsupported members as unverified with a reason; test coverage reporting.

## 2. API and frontends

- [ ] 2.1 Add the command and classification; update snapshots.
- [ ] 2.2 Wire desktop, TUI and `quickthorn-cli`.

## 3. Product loop

- [ ] 3.1 Build two ZIPs of the same tree at different times, with one member changed and one encrypted member. Through `quickthorn-cli`, assert only the changed member differs, the encrypted member is unverified, and timestamps cause no difference. Compare one ZIP with its source folder and assert all members are equal.
- [ ] 3.2 Update the user guide.
