## 1. Follow

- [ ] 1.1 Test growth, truncation, rotation and pause/resume with a fake provider and the stepped test clock.
- [ ] 1.2 Open local files with full sharing on Windows; test that a writer can append, rename and delete while the viewer is open.

## 2. Filter

- [ ] 2.1 Test and implement the include/exclude line filter with a bounded index that extends during follow; count reads.

## 3. API and frontends

- [ ] 3.1 Add follow and filter commands and state; update snapshots.
- [ ] 3.2 Controls in desktop, TUI and Quick View; `quickthorn-cli view --follow`.

## 4. Product loop

- [ ] 4.1 Through `quickthorn-cli workspace`, open a log, append lines from another process and assert the window end advances; scroll up and assert it pauses; truncate and rotate the file and assert the reported events; apply an `ERROR` filter and assert only matching lines are shown.
- [ ] 4.2 Update running-quickthorn and the user guide.
