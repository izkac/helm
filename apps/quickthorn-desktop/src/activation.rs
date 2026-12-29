//! The activation token Quickthorn hands to a *different* application it asks to open
//! a window — today, the desktop's own Properties dialog.
//!
//! Desktops refuse to let a new window take focus unless the request carries a
//! token proving a person asked for it: a startup-notification id on X11, an
//! `xdg-activation-v1` token on Wayland. Handing over an empty one is not
//! neutral — it says "nobody asked", so the window manager deliberately opens
//! the window *behind* Quickthorn and leaves it unfocused.
//!
//! `quickthorn-platform` cannot mint one: it has no toolkit, no window and no display
//! connection, and it stays that way on purpose. This module is the layer that
//! does own them, so minting lives here and the platform port only carries what
//! it is given.
//!
//! Quickthorn still does not own the resulting window. It supplies the token and
//! stops; where the window is placed, and whether the desktop finally focuses
//! it, remain the desktop's policy.

use std::{sync::mpsc, time::Duration};

use quickthorn_platform::file_properties::ActivationToken;
use tauri::WebviewWindow;

/// How long a native handoff may wait for the token.
///
/// Minting is a couple of X round trips on the GTK thread, so this is slack for
/// a busy main loop, not a budget anyone should reach. A token that misses it is
/// dropped rather than waited for: the handoff still happens, unfocused, which
/// is strictly better than not showing properties at all.
const MINT_TIMEOUT: Duration = Duration::from_secs(2);

/// A token being minted on the UI thread, collected later off it.
///
/// Splitting the request from the wait is what keeps this off the UI thread:
/// the caller asks before it hands off, then blocks for the answer on the same
/// worker that makes the native call.
pub(crate) struct PendingActivation(Option<mpsc::Receiver<Option<ActivationToken>>>);

impl PendingActivation {
    /// Nothing was ever asked for — used where no token can exist.
    fn none() -> Self {
        Self(None)
    }

    /// Collect the token, or `None` if the UI thread did not answer in time.
    ///
    /// **Blocks**, so it belongs on a worker thread, never on the UI thread.
    pub(crate) fn wait(self) -> Option<ActivationToken> {
        self.0?.recv_timeout(MINT_TIMEOUT).ok().flatten()
    }
}

/// Ask the UI thread to mint an activation token for `window`.
///
/// Returns immediately; the answer is collected with
/// [`PendingActivation::wait`]. GDK may only be touched on the GTK thread, so
/// the minting itself is scheduled there.
pub(crate) fn request(window: &WebviewWindow) -> PendingActivation {
    #[cfg(target_os = "linux")]
    {
        let (tx, rx) = mpsc::channel();
        let target = window.clone();
        match window.run_on_main_thread(move || {
            let _ = tx.send(linux::mint(&target));
        }) {
            Ok(()) => PendingActivation(Some(rx)),
            Err(_) => PendingActivation::none(),
        }
    }
    // Windows' property sheet and Finder's information window are focused by
    // the shell that owns them; neither call takes a token to pass on.
    #[cfg(not(target_os = "linux"))]
    {
        let _ = window;
        PendingActivation::none()
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::ActivationToken;
    use gtk::{gdk, prelude::*};
    use tauri::WebviewWindow;

    /// Mint a token for Quickthorn's own toplevel. Must run on the GTK thread.
    pub(super) fn mint(window: &WebviewWindow) -> Option<ActivationToken> {
        mint_for(&window.gtk_window().ok()?.window()?)
    }

    /// Mint a token from the GDK window that is asking.
    ///
    /// GDK's own launch context is what produces it, which is what makes this
    /// correct on both display servers: on X11 it broadcasts a startup
    /// notification and returns its id, and on Wayland (GTK 3.24.30+) it asks
    /// the compositor for an `xdg-activation-v1` token using the seat's last
    /// input serial. A compositor without that protocol returns nothing, and
    /// Quickthorn hands over no token rather than a made-up one.
    ///
    /// The timestamp is the **X server's** own clock, read live
    /// (`gdk_x11_get_server_time`), because that is the clock the window
    /// manager compares against when it decides whether a window may take
    /// focus. A wall-clock value would also "work" — Unix milliseconds are
    /// larger than any server time, so they always win — but winning that way
    /// is focus stealing, and it would still win minutes later after the person
    /// had moved on to another window. Ideally this would be the timestamp of
    /// the keystroke that asked for Properties; that event is consumed inside
    /// the webview and never reaches GDK, so the server clock read at the
    /// moment of the request is the closest honest source available.
    pub(super) fn mint_for(gdk_window: &gdk::Window) -> Option<ActivationToken> {
        let context = gdk_window.display().app_launch_context()?;
        if let Ok(x11) = gdk_window.clone().downcast::<gdkx11::X11Window>() {
            context.set_timestamp(gdkx11::functions::x11_get_server_time(&x11));
        }
        // The launch context describes *who* is asking. Quickthorn is not launching a
        // program here, so this identifies Quickthorn itself rather than the file
        // manager the desktop will start.
        let asking = gio::AppInfo::create_from_commandline(
            "quickthorn",
            Some("Quickthorn"),
            gio::AppInfoCreateFlags::NONE,
        )
        .ok()?;
        ActivationToken::new(context.startup_notify_id(&asking, &[])?.as_str())
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests {
    use super::linux::mint_for;
    use gtk::{gdk, prelude::*};
    use quickthorn_platform::file_properties::{OsSystemProperties, Support, SystemProperties};
    use std::{
        process::Command,
        time::{Duration, Instant, SystemTime},
    };

    /// Run the GTK main loop for `duration`, so windows actually map.
    fn settle(duration: Duration) {
        let until = Instant::now() + duration;
        while Instant::now() < until {
            while glib::MainContext::default().pending() {
                glib::MainContext::default().iteration(false);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A shown toplevel standing in for Quickthorn's own window.
    fn quickthorn_window() -> (gtk::Window, gdk::Window) {
        gtk::init().expect("GTK display");
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_title("Quickthorn activation probe");
        window.set_default_size(320, 200);
        window.show_all();
        window.present();
        settle(Duration::from_millis(600));
        let gdk_window = window.window().expect("the probe window is realized");
        (window, gdk_window)
    }

    fn as_x11(gdk_window: &gdk::Window) -> gdkx11::X11Window {
        gdk_window
            .clone()
            .downcast::<gdkx11::X11Window>()
            .expect("an X11 window")
    }

    /// Put the probe window where Quickthorn is when a person presses Properties:
    /// focused, and carrying a *just now* user time.
    ///
    /// That user time is what the window manager weighs an incoming window
    /// against, so without it there would be nothing for the dialog to take
    /// focus from and the measurement would mean nothing.
    fn focus_as_if_just_used(window: &gtk::Window, gdk_window: &gdk::Window) {
        let x11 = as_x11(gdk_window);
        let now = gdkx11::functions::x11_get_server_time(&x11);
        // Raised with a live server timestamp, which is how any window legally
        // takes focus here — the probe gets no special treatment.
        window.present_with_time(now);
        x11.set_user_time(now);
        settle(Duration::from_secs(1));
        let focused = active_window_title();
        assert!(
            focused.contains("Quickthorn activation probe"),
            "the probe window must hold focus or the measurement means nothing; \
             the active window was {focused}"
        );
    }

    /// The title of whatever `_NET_ACTIVE_WINDOW` currently names.
    fn active_window_title() -> String {
        let root = Command::new("xprop")
            .args(["-root", "-notype", "_NET_ACTIVE_WINDOW"])
            .output()
            .expect("xprop reads the root window");
        let stdout = String::from_utf8_lossy(&root.stdout);
        let id = stdout
            .split_whitespace()
            .last()
            .expect("_NET_ACTIVE_WINDOW names a window")
            .to_owned();
        let name = Command::new("xprop")
            .args(["-id", &id, "-notype", "WM_NAME"])
            .output()
            .expect("xprop reads the active window");
        String::from_utf8_lossy(&name.stdout).trim().to_owned()
    }

    /// Close a window Quickthorn does not own, so a failed run leaves no litter.
    fn close_window_named(title: &str) {
        let _ = Command::new("wmctrl").args(["-c", title]).output();
    }

    /// The X id of the managed window whose title contains `title`.
    fn window_named(title: &str) -> String {
        let listed = Command::new("wmctrl")
            .arg("-l")
            .output()
            .expect("wmctrl lists managed windows");
        String::from_utf8_lossy(&listed.stdout)
            .lines()
            .find(|line| line.contains(title))
            .unwrap_or_else(|| panic!("no managed window is titled {title}"))
            .split_whitespace()
            .next()
            .expect("wmctrl names the window id first")
            .to_owned()
    }

    /// One X property of `id`, as `xprop` prints its value.
    fn property(id: &str, name: &str) -> String {
        let read = Command::new("xprop")
            .args(["-id", id, "-notype", name])
            .output()
            .expect("xprop reads a window property");
        let text = String::from_utf8_lossy(&read.stdout);
        text.split_once('=')
            .or_else(|| text.split_once('#'))
            .map(|(_, value)| value.trim().trim_matches('"').to_owned())
            .unwrap_or_default()
    }

    /// X server times are a wrapping 32-bit millisecond clock, so "older" is a
    /// signed difference, never `<`.
    fn server_time_is_before(time: u32, other: u32) -> bool {
        (time.wrapping_sub(other) as i32) < 0
    }

    /// A window's `_NET_WM_USER_TIME`, which EWMH allows it to keep on a
    /// separate window. This is the value the window manager compares when it
    /// decides whether a new window may take focus.
    fn user_time(id: &str) -> u32 {
        let holder = property(id, "_NET_WM_USER_TIME_WINDOW");
        let holder = holder.split_whitespace().last().unwrap_or(id);
        property(holder, "_NET_WM_USER_TIME")
            .parse()
            .unwrap_or_else(|_| {
                property(id, "_NET_WM_USER_TIME")
                    .parse()
                    .expect("a mapped window carries a user time")
            })
    }

    /// The token's timestamp must be the X server's clock, not a wall clock.
    ///
    /// A Unix-epoch millisecond value beats every server time by construction,
    /// so it always wins the focus race — including long after the person
    /// stopped asking. That is focus stealing dressed up as a fix.
    #[test]
    #[ignore = "Explicit GTK test: requires DISPLAY and runs alone"]
    fn a_minted_token_carries_the_x_server_clock_and_not_a_wall_clock() {
        let (window, gdk_window) = quickthorn_window();
        let server_time = gdkx11::functions::x11_get_server_time(&as_x11(&gdk_window));

        let token = mint_for(&gdk_window).expect("the display mints a token");

        let stamp: u64 = token
            .as_str()
            .rsplit("_TIME")
            .next()
            .expect("a startup id names its timestamp")
            .parse()
            .expect("the timestamp is a number");
        assert!(
            stamp.abs_diff(u64::from(server_time)) < 5_000,
            "the token's timestamp {stamp} must be the server clock (~{server_time}), \
             not some other clock"
        );
        let wall_clock_ms = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("after 1970")
            .as_millis();
        assert!(
            u128::from(stamp) < wall_clock_ms / 1_000,
            "the timestamp {stamp} looks like a wall clock, which always wins the focus race"
        );
        window.close();
    }

    /// The defect this fixes, measured on the running desktop.
    ///
    /// What the token actually does is set the Properties window's
    /// `_NET_WM_USER_TIME` — the value the window manager weighs against the
    /// focused window before allowing focus. With Quickthorn's token the desktop
    /// stamps its window with *Quickthorn's* timestamp and focuses it; with the empty
    /// StartupId that shipped, the window carries no startup id at all and
    /// whatever clock the file manager last touched, which is exactly why the
    /// dialog kept coming up behind Quickthorn.
    #[test]
    #[ignore = "opens real Properties windows and reads X11 window properties; runs alone"]
    fn the_token_becomes_the_properties_windows_activation_timestamp() {
        assert_eq!(
            OsSystemProperties.support(),
            Support::Available,
            "this test needs a real file manager on the session bus"
        );
        let root = tempfile::tempdir().expect("tempdir");
        let untokened = root.path().join("quickthorn-activation-untokened.txt");
        let tokened = root.path().join("quickthorn-activation-tokened.txt");
        for file in [&untokened, &tokened] {
            std::fs::write(file, b"activation fixture").expect("write fixture");
        }
        // A dialog left behind by an earlier failed run would decide the
        // measurement instead of this one.
        for name in ["untokened", "tokened"] {
            close_window_named(&format!("quickthorn-activation-{name}.txt Properties"));
        }
        let (window, gdk_window) = quickthorn_window();

        // Shipped behaviour: no token, so Quickthorn hands the desktop nothing to
        // stamp the window with.
        focus_as_if_just_used(&window, &gdk_window);
        OsSystemProperties
            .show_paths(vec![untokened], None)
            .expect("the desktop accepted the request");
        settle(Duration::from_secs(4));
        let without = window_named("quickthorn-activation-untokened.txt Properties");
        let untokened_startup_id = property(&without, "_NET_STARTUP_ID");
        let untokened_user_time = user_time(&without);
        close_window_named("quickthorn-activation-untokened.txt Properties");
        settle(Duration::from_secs(1));

        // Fixed behaviour: Quickthorn's own token, minted from Quickthorn's window.
        focus_as_if_just_used(&window, &gdk_window);
        let token = mint_for(&gdk_window).expect("the display mints a token");
        let minted = token.as_str().to_owned();
        let stamp: u32 = minted
            .rsplit("_TIME")
            .next()
            .and_then(|time| time.parse().ok())
            .expect("the token names its timestamp");
        OsSystemProperties
            .show_paths(vec![tokened], Some(token))
            .expect("the desktop accepted the request");
        settle(Duration::from_secs(4));
        let with = window_named("quickthorn-activation-tokened.txt Properties");
        let tokened_startup_id = property(&with, "_NET_STARTUP_ID");
        let tokened_user_time = user_time(&with);
        let active = active_window_title();

        close_window_named("quickthorn-activation-tokened.txt Properties");
        window.close();
        settle(Duration::from_millis(500));

        assert_eq!(
            tokened_startup_id, minted,
            "the desktop's own window must carry the exact token Quickthorn passed"
        );
        assert!(
            !server_time_is_before(tokened_user_time, stamp),
            "the dialog's activation time {tokened_user_time} must not sit behind the \
             token's {stamp} — Quickthorn's request is never what holds the window back"
        );
        assert!(
            active.contains("quickthorn-activation-tokened.txt Properties"),
            "with a token the desktop must be able to focus the dialog, but the active \
             window was {active}"
        );

        // Discriminating half: with the empty StartupId that shipped, none of
        // that is true — the desktop's window carries no id of Quickthorn's and a
        // timestamp Quickthorn never chose. Whether it *also* ends up focused is then
        // down to whatever clock the file manager last touched, which is
        // exactly the point: without a token it is not Quickthorn's to influence.
        assert!(
            untokened_startup_id.is_empty(),
            "without a token there is no startup id to carry, got {untokened_startup_id}"
        );
        assert_ne!(
            untokened_startup_id, minted,
            "the untokened half must not accidentally carry the token"
        );
        assert_ne!(
            untokened_user_time, stamp,
            "without a token the window's activation time cannot be Quickthorn's"
        );
    }
}
