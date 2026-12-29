# desktop-connections Specification

## Purpose
Define how desktop users add, open and manage remote locations, review connection progress and recognize unencrypted connections.

## Requirements

### Requirement: A palette-reachable connection manager lists saved connections
A registered ui-category command SHALL open the connection manager overlay from the
command palette (no default chord). The overlay SHALL use a searchable saved list and selected-record detail view, showing
nickname, kind, host, and kind-specific fields (SFTP: port, username, remote root;
SMB: share), plus a connected indicator. SFTP detail SHALL show credential-on-file state sourced from the wire query. SMB rows SHALL NOT show a Quickthorn credential badge.
A malformed connections store SHALL surface through the shell's diagnostics pattern,
never as a silently empty list.

#### Scenario: Manager opens from the palette
- **WHEN** the user runs the connection-manager command from the palette
- **THEN** the overlay opens listing saved connections with connected state and selected SFTP details show credential-on-file state

#### Scenario: SMB row lists without a credential badge
- **WHEN** a saved SMB connection is in the list
- **THEN** the row shows nickname, smb kind, host, and share and no Quickthorn password badge

#### Scenario: Malformed store is diagnosed
- **WHEN** the connections file is malformed on disk
- **THEN** the overlay and status surface report the load failure reason instead of showing an empty list

### Requirement: Save, edit, and delete go through core commands
The overlay SHALL provide a form for creating or editing a saved connection dispatching explicit create/update-by-ID commands, and a Forget action with confirmation dispatching delete-by-ID; legacy `connections.save` and `connections.delete` entry points SHALL remain compatible. The form SHALL contain no persisted password field — saved
connections remain secret-free. After every mutation the list SHALL refresh from a
fresh query.

#### Scenario: Save then list round-trip
- **WHEN** the user saves a new connection from the form
- **THEN** the shared create/update command is dispatched and the refreshed list shows the connection with its fields

### Requirement: Connect flows distinguish keychain and first-time credentials
Connecting a saved SFTP connection with a credential on file SHALL dispatch
`connections.connect` (keychain-resolved, no password in the payload). When no
credential is on file, the overlay SHALL prompt for a password and route the connect
through the parameterized attempt command with store-password reflecting an explicit unchecked-by-default Remember password choice, so the secret
goes to the keychain only after successful authentication and explicit consent, and never to the connections store. Connecting a saved SMB
connection SHALL dispatch `connections.connect` with no password prompt. A successful
connect SHALL be confirmed by a fresh query showing the connection as connected.

#### Scenario: Keychain connect
- **WHEN** the user connects a saved connection whose credential badge shows on-file
- **THEN** the keychain-based connect command is dispatched with no password in its arguments and the list refreshes to show it connected

#### Scenario: First-time connect stores to keychain
- **WHEN** the user connects a saved connection with no credential on file and enters a password with Remember password selected
- **THEN** the parameterized attempt is dispatched with store-password enabled only by that consent, the password appears nowhere in persisted configuration, and the credential badge shows on-file afterward

#### Scenario: SMB connect has no password prompt
- **WHEN** the user connects a saved SMB connection
- **THEN** `connections.connect` is dispatched with no password argument or password prompt

### Requirement: Host-key trust is a structural prompt
An untrusted (first-seen) host key SHALL open a TOFU prompt showing the host, port, algorithm and complete actual fingerprint with Copy, offering explicit Trust and connect (re-dispatch with accept-new-host-key) or abort. A host-key
mismatch SHALL render as a refusal explaining that the key changed, with no accept
affordance. Both behaviors SHALL key off the typed error kinds, not error-message text.

#### Scenario: TOFU accept retries the connect
- **WHEN** a connect fails with the untrusted-host-key error
- **THEN** the single modal step shows host, port, algorithm and complete fingerprint, and accepting re-dispatches the connect with accept-new-host-key so it proceeds

#### Scenario: Mismatch cannot be accepted in the dialog
- **WHEN** a connect fails with the host-key-mismatch error
- **THEN** the overlay shows a refusal describing the change and offers no accept action

### Requirement: Disconnect is available for connected locations
The overlay SHALL offer disconnect for connected SFTP locations and eligible SMB shares, dispatching the shared product operation appropriate to the mount and refreshing status from a fresh query. Busy and OS-denied operations SHALL retain truthful status and display an actionable error. Removing a saved location SHALL remain a separate action.

#### Scenario: Disconnect round-trip
- **WHEN** the user disconnects an eligible connected entry
- **THEN** the disconnect command runs and the refreshed list shows it disconnected while retaining its saved record

#### Scenario: Unsupported OS mount
- **WHEN** the mount cannot be disconnected through the current platform facility
- **THEN** the UI explains the limitation instead of dispatching the SFTP-only removal path or reporting success

### Requirement: Auto-reconnect failure reports in product language and can be dismissed
A saved connection flagged for auto-reconnect that fails at startup SHALL be
reported to the user in product language, naming the connection and what went
wrong. Multiple startup issues SHALL produce one count-based status notice with actions to open Saved connections and dismiss for the current launch. The manager SHALL retain each affected record's reason and next action. Dismissal SHALL hide only the summary, not per-record state or diagnostics.

It MUST NOT be presented as a permanent diagnostic line. The current form —
`auto-reconnect failed nickname=<name>: <reason>` — reads as internal logging,
names its own field, offers no action, and cannot be cleared, so a single failed
reconnect leaves a red line in the status bar for the rest of the session.

A failure whose cause the user can act on SHALL say so. A missing credential in
particular is a normal state after a fresh install or a cleared keychain, not a
fault, and SHALL read as an invitation to connect rather than as an error.

#### Scenario: Failure names the connection without internal field syntax
- **WHEN** an auto-reconnect attempt fails for a saved connection
- **THEN** the record's reported message names that connection and the reason in product language, and contains no `nickname=` or equivalent field syntax

#### Scenario: The report can be dismissed
- **WHEN** an auto-reconnect failure is being shown and the user dismisses it
- **THEN** it is removed and does not reappear for that startup

#### Scenario: Connections can be opened from the notice
- **WHEN** an auto-reconnect notice is shown and the user activates Saved connections
- **THEN** the existing Connections surface opens without automatically retrying the failed connection

#### Scenario: Dismissal does not erase diagnostics
- **WHEN** the status-bar notice is dismissed and the user opens Settings General
- **THEN** the startup connection reason remains available there

#### Scenario: A missing credential is not an error
- **WHEN** auto-reconnect fails because no credential is stored for the account
- **THEN** the report describes the connection as needing credentials rather than as a failure

### Requirement: Connect to server has one primary completion rule
The manual/discovered setup dialog SHALL use Connect and open as its primary action for SMB and SFTP, preserving the invoking pane. The dialog header SHALL state that pane ("Opens in the left pane.") rather than showing it as an uneditable field, and the address examples and errors SHALL align with the address input column. Saving SHALL be an explicit unchecked-by-default choice. New saved locations SHALL receive an editable generated name. Editing an existing saved location SHALL address its stable ID, allow a validated unique Name change and restore its startup preference. Connection, navigation, saving and credential-storage outcomes SHALL be reported separately. Startup connection SHALL require saving. Save only SHALL remain available for setup without connecting. SMB credentials SHALL remain OS-owned; SFTP SHALL preserve existing credential/keychain and host-key verification semantics, including mismatch refusal.

#### Scenario: Connect without saving
- **WHEN** the user connects a valid endpoint without selecting Save this location
- **THEN** the connection opens in the invoking pane and no saved shortcut is created

#### Scenario: Save only
- **WHEN** the user chooses Save only
- **THEN** non-secret connection details are saved without connecting or changing the pane, and the dialog remains open with “Saved. Not connected.”

#### Scenario: Startup requires persistence
- **WHEN** Save this location is unchecked
- **THEN** startup connection cannot remain enabled or silently appear to be saved

#### Scenario: SFTP trust refusal
- **WHEN** SFTP reports a changed host key
- **THEN** the dialog refuses the connection without an accept-any-key action and preserves editable non-secret fields

### Requirement: Setup starts with an address and preserves drafts
Manual setup SHALL initially focus Server or address and accept explicit SMB/UNC/SFTP addresses without a separate Fill fields action. Bare hosts SHALL retain an explicit editable protocol choice. SMB SHALL provide share browsing and manual entry. SFTP SHALL show Port and Starting folder directly in the address-first form; an empty Advanced disclosure SHALL be omitted. Switching protocol SHALL retain each protocol's draft; parse or connection errors SHALL not erase entered fields. Cancel and the primary action SHALL share the footer, and OS commands SHALL live in details.

#### Scenario: Paste a complete address
- **WHEN** the user pastes a supported complete address
- **THEN** the visible editable fields reflect that endpoint without requiring Fill fields

#### Scenario: Switch protocol and return
- **WHEN** the user enters SFTP values, switches to SMB, then returns to SFTP
- **THEN** their SFTP draft is retained

#### Scenario: Discovered server prefill
- **WHEN** setup starts from a discovered server
- **THEN** server/protocol are prefilled and the first missing share or username receives focus

### Requirement: One editor and modal step own network setup
Manual/discovered Add and saved Edit SHALL reuse the same address-first protocol-specific editor, validation and per-protocol non-secret drafts. Explicit schemes SHALL select protocol; a bare host SHALL require explicit choice. Invalid ports/escapes, unsupported schemes and ambiguous shares SHALL preserve entered data and mark the responsible field before dispatch. Modal transitions SHALL use one centered focus trap with Escape/focus return, not stacked dialogs. Saving and startup SHALL default off for new records.

#### Scenario: Invalid port
- **WHEN** SFTP address contains port 99999
- **THEN** Port shows Enter a port from 1 to 65535 and Connect and open is unavailable while input remains

#### Scenario: Trust to sign-in
- **WHEN** an unknown SFTP key is trusted and a password is needed
- **THEN** the same modal changes step and no hidden dialog retains focus

#### Scenario: Switch protocol
- **WHEN** SMB and SFTP fields have been edited and the user switches back
- **THEN** the prior non-secret protocol draft is restored without cross-protocol credentials

### Requirement: Saved management uses explicit editing and addressed safe actions
Saved locations SHALL provide selected-record details, explicit Save changes/Cancel, dirty-edit confirmation, Add through the shared editor and record-ID-addressed Forget. Disconnect SHALL target a concrete eligible mount, report affected tabs and refuse active jobs with View operation/Open queue; it MUST NOT force unmount or cancel jobs. Unsupported mounts SHALL state the platform reason. Forget confirmation SHALL explicitly preserve live connections, files and credentials.

#### Scenario: Unsaved record switch
- **WHEN** an edited name is dirty and another record is selected
- **THEN** discard/continue-editing is resolved before changing the editor record

#### Scenario: Busy mount
- **WHEN** a transfer uses the chosen mount and Disconnect is selected
- **THEN** the operation remains running and its queue link is shown with no false disconnected state

#### Scenario: Forget saved location
- **WHEN** the user confirms Forget Multimedia
- **THEN** only that shortcut/startup preference disappears; files, mount and system sign-in remain

### Requirement: Initial credential storage can be declined
The SFTP password prompt SHALL keep Remember password unchecked by default, allow successful session-only authentication, and clear drafts on dismissal. State SHALL distinguish rejected credentials from keychain persistence failure and retain editable non-secret setup.

#### Scenario: Connect without remembering
- **WHEN** a correct password is entered without Remember password
- **THEN** the mount connects and no keychain entry is written

#### Scenario: Rejected password
- **WHEN** authentication rejects the supplied password
- **THEN** the prompt invites another password and neither keychain nor configuration gains it

### Requirement: The connect form offers the sign-in method
For an SFTP address the desktop connect form and the TUI connect dialog SHALL offer Password, Key file and Agent. Key file SHALL ask for the path; Agent SHALL ask for nothing more. The choice travels with the connect and with the saved shortcut. A credentials-required result for a key connect SHALL ask for the key's passphrase, not a password.

#### Scenario: Agent sign-in asks for no secret
- **WHEN** the user chooses Agent and connects
- **THEN** the begin carries `auth = agent` and no password, and no storage consent

### Requirement: Desktop Connect to Server form supports FTP/FTPS and WebDAV
The unified desktop Connect to Server dialog SHALL recognize `ftp://`, `ftps://`, and `dav://` / `davs://` / `https://` WebDAV addresses and offer protocol selection for SFTP, SMB, FTPS, FTP, and WebDAV, clearly badging unencrypted plain FTP / plain HTTP selections before connecting.

#### Scenario: Address prefix selects FTPS or WebDAV protocol automatically
- **WHEN** a user enters `ftps://files.example.com` or `davs://cloud.example.com/remote.php/dav/files/alice` in Connect to Server
- **THEN** the form selects the matching protocol, populates host/path fields, and keeps the protocol draft intact across edits
