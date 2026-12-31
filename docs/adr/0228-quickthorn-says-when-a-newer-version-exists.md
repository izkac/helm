# 0228. Quickthorn says when a newer version exists, and never installs it

- **Status**: Accepted
- **Date**: 2026-12-31
- **Area**: quickthorn-core / quickthorn-desktop / quickthorn-cli
- **Related**: ADR-0066

## Context

ADR-0066 left updates for later. Someone who installed Quickthorn from the
releases page never hears about fixes, and only a version that already has a
check can tell them. Quickthorn also promises no account and no usage tracking,
and its installers are not signed.

## Decision

1. **The desktop app asks GitHub for the latest release and shows a note in the
   status bar when it is newer.** The note opens the release page. Nothing is
   downloaded or installed.
2. **On by default, with one switch** (`updates.check`). When it is off, or the
   settings cannot be read, the app never asks by itself. The Check for Updates
   command and `quickthorn-cli updates check` ask because the user did.
3. **At most one automatic request a day.** The time and the answer are kept in
   `updates.json` next to the settings. If that file cannot be written, the app
   does not ask. Being offline does not count, so it is tried again an hour later.
4. **The request says nothing about the user.** It carries the name `Quickthorn`
   and no version, system or identifier. GitHub still sees the internet address.
5. **The answer is only a version number.** The page address is built from that
   number, so a wrong or hostile answer cannot send the user elsewhere.
6. **Core decides, frontends show.** The rules live in `quickthorn_core::updates`.

## Alternatives considered

- **Download and install the update (Tauri's updater).** Without signed
  installers the app would replace itself with a file nobody can vouch for, and
  it does not cover the Debian package. To be looked at again after signing.
- **Ask on first start whether to check.** One more question before the first
  use, for a request that says less than opening the releases page.
- **Our own update server.** It would have to be run and trusted, and it would
  see every user. GitHub already hosts the releases.

## Consequences

- Publishing a release on GitHub announces it to everyone within a day. Drafts
  and pre-releases are not announced. Release tags must stay `v<major>.<minor>.<patch>`.
- winget can offer a version some days later than the note does.
- Versions up to 0.9.3 have no check.
