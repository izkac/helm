## ADDED Requirements

### Requirement: Quick View never downloads online-only files
When the cursor rests on a file whose availability is online-only, Quick View SHALL NOT open or read it. It SHALL show a notice that the file is online-only, with its size, and say that F3 can download it. The notice SHALL replace any previous preview immediately, with no stale content shown. Moving the cursor to an ordinary file SHALL preview it as before.

#### Scenario: Cursor on an online-only file
- **WHEN** Quick View is open and the cursor moves onto an online-only FakeVfs file
- **THEN** Quick View reports the online-only notice with the file size and the fake records no open or read for that path

#### Scenario: quickthorn-cli proves the notice
- **WHEN** the CLI e2e opens Quick View on a fixture folder and moves onto an online-only file
- **THEN** the quick-view query returns the online-only state rather than content
