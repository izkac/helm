# 0226. Automatic clipboard clearing touches only Quickthorn's own copies

- **Status**: Accepted
- **Date**: 2026-12-31
- **Area**: desktop clipboard / privacy settings
- **Related**: ADR-0096

## Context

ADR-0096 lets Quickthorn clear its own Cut after a complete move, and only when
the system can check the owner and clear in one step. macOS cannot, so nothing
is cleared there. People who care about privacy want more: empty the clipboard
on request, and not leave copied paths, addresses and text lying around.

## Decision

There are three separate rights to clear, and each keeps its own rule:

- **Clear Clipboard** (`clipboard.clear`) is an explicit request. It empties the
  clipboard whichever application filled it.
- **Clear copies after** (`clipboard.clear_after`, off by default) clears only a
  copy Quickthorn made that nothing has replaced. On macOS it checks and then
  clears in two steps. The user opted in to clearing, so the instant in which a
  newer copy could be lost is accepted.
- Tidying up after a finished move stays as ADR-0096 decided. macOS still keeps
  that offer, because nobody asked for the clipboard to be cleared.

Every copy Quickthorn makes goes through the desktop's native clipboard code,
never `navigator.clipboard`, so both settings cover all of them. The timer runs
in the desktop process, because webview timers slow down in the background.
Closing the app clears a copy that is still waiting.

`clipboard.skip_history` marks copies as private with each system's own
convention. Quickthorn does not edit or wipe clipboard history.

## Alternatives considered

- **Wipe Windows clipboard history on Clear Clipboard**: would delete other
  applications' items the user did not mention; rejected.
- **Clear any clipboard content when the timer ends**: would remove something
  copied elsewhere in the meantime; rejected.
- **Leave macOS out of timed clearing**: the setting would silently do nothing
  there; rejected.

## Consequences

- New code that copies text must use `writeClipboardText`; a test enforces it.
- A clipboard manager can keep or restore a copy. The settings and the guide say so.
- An unpasted Cut also ends when its time is up. No file is touched.
