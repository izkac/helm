//! The WebKitGTK workaround the R9 spike paid to find.
//!
//! On Linux, WebKitGTK rendered **nothing at all** — the process stayed
//! alive, the window was never mapped, and not one error was emitted — until
//! `WEBKIT_DISABLE_DMABUF_RENDERER=1` was set. There is no message to search
//! for and nothing in a log to notice; to a user it reads as "Quickthorn does not
//! start".
//!
//! That is why this lives in the startup path rather than in a
//! troubleshooting page. A workaround a user has to already know about does
//! not help the user who does not.

/// Environment variable that disables WebKitGTK's DMABUF renderer.
pub(crate) const DMABUF_VAR: &str = "WEBKIT_DISABLE_DMABUF_RENDERER";

/// What [`apply_webkit_workarounds`] did, so a test can tell the branches
/// apart without reading process environment back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkaroundOutcome {
    /// The variable was unset and we set it.
    Applied,
    /// The user had already set it; their value stands, whatever it is.
    LeftUserValue,
    /// Not Linux — WebKitGTK is not the webview here.
    NotApplicable,
}

/// Decide what to do about the DMABUF renderer, given the current value of
/// the variable.
///
/// Split from the side-effecting wrapper so the decision is testable without
/// mutating the process environment — which is global, and which a parallel
/// test runner would make flaky.
pub(crate) fn decide(existing: Option<&str>, is_linux: bool) -> WorkaroundOutcome {
    if !is_linux {
        return WorkaroundOutcome::NotApplicable;
    }
    match existing {
        // Deliberately including an empty value: someone who exported it
        // empty has still expressed an intent, and silently overriding it
        // would make their explicit setting a no-op with no way to tell.
        Some(_) => WorkaroundOutcome::LeftUserValue,
        None => WorkaroundOutcome::Applied,
    }
}

/// Apply the workaround before any webview is created.
///
/// Must run before the Tauri builder starts: WebKitGTK reads this when it
/// initialises its compositor, and setting it afterwards has no effect.
pub(crate) fn apply_webkit_workarounds() -> WorkaroundOutcome {
    let existing = std::env::var(DMABUF_VAR).ok();
    let outcome = decide(existing.as_deref(), cfg!(target_os = "linux"));
    if outcome == WorkaroundOutcome::Applied {
        // SAFETY-adjacent note: this runs before any window, thread, or
        // webview exists — single-threaded startup, no reader to race.
        std::env::set_var(DMABUF_VAR, "1");
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The case the spike found: nothing set, so the shell sets it. Without
    /// this the window never maps and there is no error to explain why.
    #[test]
    fn an_unset_variable_is_set_on_linux() {
        assert_eq!(decide(None, true), WorkaroundOutcome::Applied);
    }

    /// A user who set it — to anything — has made a choice, and the shell
    /// does not second-guess it. Overriding would make their setting
    /// unobservable, which is worse than either value.
    #[test]
    fn an_existing_user_value_is_left_alone() {
        assert_eq!(decide(Some("1"), true), WorkaroundOutcome::LeftUserValue);
        assert_eq!(decide(Some("0"), true), WorkaroundOutcome::LeftUserValue);
        assert_eq!(decide(Some(""), true), WorkaroundOutcome::LeftUserValue);
    }

    /// macOS uses WKWebView and Windows uses WebView2; neither has a DMABUF
    /// renderer to disable, so touching the variable there would be cargo
    /// cult.
    #[test]
    fn the_workaround_is_linux_only() {
        assert_eq!(decide(None, false), WorkaroundOutcome::NotApplicable);
        assert_eq!(decide(Some("1"), false), WorkaroundOutcome::NotApplicable);
    }
}
