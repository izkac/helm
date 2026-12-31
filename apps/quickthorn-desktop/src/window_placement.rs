//! Reopen the window where it was closed: same monitor, position and size.
//!
//! The placement lives beside the session file (`session.toml` →
//! `session.window.json`), so a launch with its own `QUICKTHORN_SESSION_FILE` also
//! has its own window. It is written shortly after the window stops moving, not
//! only on close, so it survives a crash or a logout.
//!
//! # Units
//!
//! Monitors can have different scale factors, so one unit does not fit all.
//! Positions use the units the operating system lays its monitors out in:
//! physical pixels on Windows, scaled ("logical") points on Linux and macOS.
//! Sizes are always logical, so a window keeps its apparent size when it has to
//! open on a monitor with another scale factor.

use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{LogicalSize, Manager, Monitor, WebviewWindow, WindowEvent};

/// How long the window must stay still before its placement is saved.
const SETTLE: Duration = Duration::from_millis(500);

/// Logical height allowed for the title bar, which the inner size leaves out.
const TITLE_BAR: f64 = 40.0;

/// Logical distance a window may stick out of the monitors and still count as
/// on screen. Windows gives every window an invisible border of about 8.
const TOLERANCE: f64 = 16.0;

/// A rectangle in the operating system's monitor layout.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Rect {
    fn overlap(&self, other: &Self) -> f64 {
        let width = (self.x + self.width).min(other.x + other.width) - self.x.max(other.x);
        let height = (self.y + self.height).min(other.y + other.height) - self.y.max(other.y);
        width.max(0.0) * height.max(0.0)
    }

    fn shrunk(&self, by: f64) -> Self {
        Self {
            x: self.x + by,
            y: self.y + by,
            width: (self.width - 2.0 * by).max(0.0),
            height: (self.height - 2.0 * by).max(0.0),
        }
    }
}

/// One monitor, without its taskbar or panels.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Screen {
    area: Rect,
    /// Layout units per logical pixel: the scale factor on Windows, 1 elsewhere.
    units: f64,
}

/// Where the window is when it is not maximized, and whether it is.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Placement {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    maximized: bool,
}

impl Placement {
    /// The whole window, title bar included, as it would be on `screen`.
    fn frame(&self, screen: &Screen) -> Rect {
        Rect {
            x: self.x,
            y: self.y,
            width: self.width * screen.units,
            height: (self.height + TITLE_BAR) * screen.units,
        }
    }

    /// The screen showing most of the window, if any shows a part of it.
    fn home<'a>(&self, screens: &'a [Screen]) -> Option<&'a Screen> {
        screens
            .iter()
            .map(|screen| (screen, self.frame(screen).overlap(&screen.area)))
            .filter(|(_, overlap)| *overlap > 0.0)
            .max_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(screen, _)| screen)
    }

    /// Centered on `screen`, and no larger than it.
    fn centered(self, screen: &Screen) -> Self {
        let fitted = self.inside(screen);
        let frame = fitted.frame(screen);
        Self {
            x: screen.area.x + ((screen.area.width - frame.width) / 2.0).max(0.0),
            y: screen.area.y + ((screen.area.height - frame.height) / 2.0).max(0.0),
            ..fitted
        }
    }

    /// Shrunk and moved just enough to be wholly on `screen`.
    fn inside(self, screen: &Screen) -> Self {
        let area = screen.area;
        let mut fitted = self;
        fitted.width = self.width.min(area.width / screen.units);
        fitted.height = self.height.min(area.height / screen.units - TITLE_BAR);
        let frame = fitted.frame(screen);
        fitted.x = self.x.min(area.x + area.width - frame.width).max(area.x);
        fitted.y = self.y.min(area.y + area.height - frame.height).max(area.y);
        fitted
    }

    /// The placement to open with on the monitors connected now, primary first.
    ///
    /// Unchanged while every part of the window is on some monitor, which
    /// includes a window spread over two. Otherwise it goes onto the monitor
    /// that shows most of it, or the primary one when its monitor is gone.
    fn fitted(self, screens: &[Screen]) -> Self {
        let Some(home) = self.home(screens) else {
            return screens.first().map_or(self, |first| self.centered(first));
        };
        let visible = self.frame(home).shrunk(TOLERANCE * home.units);
        let shown: f64 = screens.iter().map(|s| visible.overlap(&s.area)).sum();
        if shown + 1.0 >= visible.width * visible.height {
            self
        } else {
            self.inside(home)
        }
    }

    /// What to remember after the window was seen at `seen`.
    ///
    /// A maximized window reports the monitor's rectangle, so the size to
    /// restore to is the `previous` one. When it was maximized on another
    /// monitor, that size moves there: maximizing fills the monitor the window
    /// is on.
    fn after(previous: Self, seen: Self, screens: &[Screen]) -> Self {
        if !seen.maximized {
            return seen;
        }
        let kept = Self {
            maximized: true,
            ..previous
        };
        match seen.home(screens) {
            Some(screen) if kept.home(screens) != Some(screen) => kept.centered(screen),
            _ => kept,
        }
    }

    fn load(path: &Path) -> Option<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
            Err(err) => {
                eprintln!("quickthorn-desktop: window placement not read: {err}");
                return None;
            }
        };
        match serde_json::from_str::<Self>(&text) {
            Ok(saved) if saved.width >= 1.0 && saved.height >= 1.0 => Some(saved),
            Ok(_) => None,
            Err(err) => {
                eprintln!("quickthorn-desktop: window placement ignored: {err}");
                None
            }
        }
    }

    fn save(&self, path: &Path) -> std::io::Result<()> {
        let dir = path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut file, self)?;
        file.persist(path)?;
        Ok(())
    }
}

/// The remembered placement and the file that holds it.
struct Memory {
    path: PathBuf,
    current: Placement,
}

impl Memory {
    fn update(&mut self, seen: Placement, screens: &[Screen]) {
        let next = Placement::after(self.current, seen, screens);
        if next == self.current {
            return;
        }
        match next.save(&self.path) {
            Ok(()) => self.current = next,
            Err(err) => eprintln!("quickthorn-desktop: window placement not saved: {err}"),
        }
    }
}

/// Put the main window where it was last time, then keep track of it.
///
/// Expects the window to be hidden still, so it does not visibly jump. The
/// caller shows it, whatever happens here.
pub(crate) fn setup(app: &tauri::App) {
    let path = match crate::session_file::resolve_session_store() {
        Ok(store) => store.path().with_extension("window.json"),
        Err(reason) => {
            eprintln!("quickthorn-desktop: window placement not remembered: {reason}");
            return;
        }
    };
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let restored = match Placement::load(&path) {
        Some(saved) => {
            let placement = saved.fitted(&screens(&window));
            if let Err(err) = apply(&window, placement) {
                eprintln!("quickthorn-desktop: window placement not restored: {err}");
            }
            Some(placement)
        }
        None => None,
    };
    let Some(current) = restored.or_else(|| see(&window)) else {
        return;
    };
    track(window, Memory { path, current });
}

fn apply(window: &WebviewWindow, placement: Placement) -> tauri::Result<()> {
    let position = layout_position(placement.x, placement.y);
    window.set_position(position)?;
    window.set_size(LogicalSize::new(placement.width, placement.height))?;
    // Again: moving first gives the size the right monitor's scale factor, but
    // macOS resizes from the bottom edge and so moves the title bar.
    window.set_position(position)?;
    if placement.maximized {
        window.maximize()?;
    }
    Ok(())
}

fn track(window: WebviewWindow, memory: Memory) {
    let memory = Arc::new(Mutex::new(memory));
    let (changed, changes) = mpsc::channel::<()>();

    let on_close = Arc::clone(&memory);
    let closing = window.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::Moved(_) | WindowEvent::Resized(_) => {
            let _ = changed.send(());
        }
        WindowEvent::CloseRequested { .. } => {
            if let Some(seen) = see(&closing) {
                remember(&on_close, seen, &screens(&closing));
            }
        }
        _ => {}
    });

    std::thread::spawn(move || {
        while changes.recv().is_ok() {
            while changes.recv_timeout(SETTLE).is_ok() {}
            // Read everything in one go on the UI thread, so the position and
            // the maximized flag belong together. Write from this one.
            let (reply, reading) = mpsc::channel();
            let target = window.clone();
            let asked = window.run_on_main_thread(move || {
                let _ = reply.send(see(&target).map(|seen| (seen, screens(&target))));
            });
            if asked.is_err() {
                return;
            }
            if let Ok(Some((seen, screens))) = reading.recv() {
                remember(&memory, seen, &screens);
            }
        }
    });
}

fn remember(memory: &Mutex<Memory>, seen: Placement, screens: &[Screen]) {
    memory
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .update(seen, screens);
}

/// Where the window is now; `None` while it is minimized or full screen, when
/// its rectangle says nothing about where it belongs.
fn see(window: &WebviewWindow) -> Option<Placement> {
    if window.is_minimized().ok()? || window.is_fullscreen().ok()? {
        return None;
    }
    let scale = window.scale_factor().ok()?;
    let position = window.outer_position().ok()?;
    let size = restorable_size(window, scale)?;
    let units = layout_units(scale);
    Some(Placement {
        x: f64::from(position.x) * units / scale,
        y: f64::from(position.y) * units / scale,
        width: size.width,
        height: size.height,
        maximized: window.is_maximized().ok()?,
    })
}

/// The logical size that `set_size` turns back into this window.
///
/// Not `inner_size` on Linux: under Wayland GTK draws the title bar and the
/// shadow itself and that size includes them, so the window would grow on every
/// start. Call on the UI thread, like everything GTK.
#[cfg(target_os = "linux")]
fn restorable_size(window: &WebviewWindow, _scale: f64) -> Option<LogicalSize<f64>> {
    use gtk::prelude::GtkWindowExt;

    let (width, height) = window.gtk_window().ok()?.size();
    Some(LogicalSize::new(f64::from(width), f64::from(height)))
}

/// The logical size that `set_size` turns back into this window.
#[cfg(not(target_os = "linux"))]
fn restorable_size(window: &WebviewWindow, scale: f64) -> Option<LogicalSize<f64>> {
    Some(window.inner_size().ok()?.to_logical(scale))
}

/// The connected monitors, the primary one first.
fn screens(window: &WebviewWindow) -> Vec<Screen> {
    let primary = window.primary_monitor().ok().flatten();
    let primary = primary.as_ref().map(Monitor::position);
    let mut monitors = window.available_monitors().unwrap_or_default();
    monitors.sort_by_key(|monitor| Some(monitor.position()) != primary);
    let screens: Vec<Screen> = monitors.iter().map(screen).collect();
    if hides_position(window) {
        largest(&screens).into_iter().collect()
    } else {
        screens
    }
}

/// The largest screen, moved to where a window without a known position is
/// reported to be. Such a window is only made smaller if it fits on no monitor.
fn largest(screens: &[Screen]) -> Option<Screen> {
    let mut largest = *screens.iter().max_by(|a, b| {
        let size = |screen: &Screen| screen.area.width * screen.area.height;
        size(a).total_cmp(&size(b))
    })?;
    (largest.area.x, largest.area.y) = (0.0, 0.0);
    Some(largest)
}

/// Whether the system keeps window positions to itself, as Wayland does. Every
/// window then reports 0,0 and stays where the desktop puts it.
#[cfg(target_os = "linux")]
fn hides_position(window: &WebviewWindow) -> bool {
    use gtk::prelude::{DisplayExtManual, WidgetExt};

    window
        .gtk_window()
        .is_ok_and(|window| window.display().backend().is_wayland())
}

#[cfg(not(target_os = "linux"))]
fn hides_position(_window: &WebviewWindow) -> bool {
    false
}

fn screen(monitor: &Monitor) -> Screen {
    let scale = monitor.scale_factor();
    let units = layout_units(scale);
    let area = monitor.work_area();
    Screen {
        area: Rect {
            x: f64::from(area.position.x) * units / scale,
            y: f64::from(area.position.y) * units / scale,
            width: f64::from(area.size.width) * units / scale,
            height: f64::from(area.size.height) * units / scale,
        },
        units,
    }
}

/// Layout units per logical pixel at `scale`; see the module's "Units".
fn layout_units(scale: f64) -> f64 {
    if cfg!(windows) {
        scale
    } else {
        1.0
    }
}

fn layout_position(x: f64, y: f64) -> tauri::Position {
    if cfg!(windows) {
        tauri::PhysicalPosition::new(x.round() as i32, y.round() as i32).into()
    } else {
        tauri::LogicalPosition::new(x, y).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn screen(x: f64, y: f64, width: f64, height: f64, units: f64) -> Screen {
        Screen {
            area: Rect {
                x,
                y,
                width,
                height,
            },
            units,
        }
    }

    const fn window(x: f64, y: f64, width: f64, height: f64) -> Placement {
        Placement {
            x,
            y,
            width,
            height,
            maximized: false,
        }
    }

    const fn maximized(placement: Placement) -> Placement {
        Placement {
            maximized: true,
            ..placement
        }
    }

    const LAPTOP: Screen = screen(0.0, 0.0, 1366.0, 728.0, 1.0);
    const RIGHT: Screen = screen(1366.0, 0.0, 2560.0, 1400.0, 1.0);
    const LEFT: Screen = screen(-1920.0, -200.0, 1920.0, 1040.0, 1.0);

    #[test]
    fn a_window_on_a_connected_monitor_reopens_exactly_there() {
        for saved in [
            window(100.0, 50.0, 1000.0, 600.0),
            window(2000.0, 300.0, 1280.0, 800.0),
            window(-1800.0, -150.0, 1280.0, 800.0),
        ] {
            assert_eq!(saved.fitted(&[LAPTOP, RIGHT, LEFT]), saved);
        }
    }

    #[test]
    fn a_window_spread_over_two_monitors_stays_spread() {
        let saved = window(900.0, 20.0, 1200.0, 600.0);
        assert_eq!(saved.fitted(&[LAPTOP, RIGHT]), saved);
    }

    #[test]
    fn invisible_window_borders_do_not_count_as_off_screen() {
        // A window snapped to the left half on Windows starts at -7.
        let snapped = window(-7.0, 0.0, 683.0, 690.0);
        assert_eq!(snapped.fitted(&[LAPTOP]), snapped);
    }

    #[test]
    fn a_window_from_a_missing_monitor_opens_centered_on_the_primary_one() {
        let saved = window(2000.0, 300.0, 1000.0, 600.0);
        assert_eq!(
            saved.fitted(&[LAPTOP, LEFT]),
            window(183.0, 44.0, 1000.0, 600.0)
        );
    }

    #[test]
    fn a_window_larger_than_the_remaining_monitor_shrinks_to_it() {
        let saved = window(1400.0, 20.0, 2400.0, 1300.0);
        assert_eq!(saved.fitted(&[LAPTOP]), window(0.0, 0.0, 1366.0, 688.0));
        // Also when it overlaps that monitor, as after a resolution change.
        let saved = window(0.0, 0.0, 2400.0, 1300.0);
        assert_eq!(saved.fitted(&[LAPTOP]), window(0.0, 0.0, 1366.0, 688.0));
    }

    #[test]
    fn a_window_half_off_screen_moves_back_without_changing_size() {
        let saved = window(900.0, 500.0, 1000.0, 600.0);
        assert_eq!(saved.fitted(&[LAPTOP]), window(366.0, 88.0, 1000.0, 600.0));
        let above = window(100.0, -300.0, 1000.0, 600.0);
        assert_eq!(above.fitted(&[LAPTOP]), window(100.0, 0.0, 1000.0, 600.0));
    }

    #[test]
    fn sizes_follow_the_scale_factor_of_the_monitor_they_open_on() {
        // Windows: positions are physical, a 200% monitor is right of a 100% one.
        let plain = screen(0.0, 0.0, 1920.0, 1040.0, 1.0);
        let dense = screen(1920.0, 0.0, 3840.0, 2080.0, 2.0);
        // 1280x800 logical covers 2560x1680 physical there, and fits.
        let saved = window(2400.0, 100.0, 1280.0, 800.0);
        assert_eq!(saved.fitted(&[plain, dense]), saved);
        // On the 100% monitor alone it keeps its logical size.
        assert_eq!(saved.fitted(&[plain]), window(320.0, 100.0, 1280.0, 800.0));
        // Too large for the dense monitor: shrunk in its own units.
        let wide = window(1920.0, 0.0, 2500.0, 900.0);
        assert_eq!(
            wide.fitted(&[plain, dense]),
            window(1920.0, 0.0, 1920.0, 900.0)
        );
    }

    #[test]
    fn a_window_without_a_known_position_is_fitted_to_the_largest_monitor() {
        // Wayland reports 0,0 for a window that may be on the large monitor.
        let screens: Vec<Screen> = largest(&[LAPTOP, RIGHT]).into_iter().collect();
        let saved = window(0.0, 0.0, 2400.0, 1300.0);
        assert_eq!(saved.fitted(&screens), saved);
        let huge = window(0.0, 0.0, 3000.0, 2000.0);
        assert_eq!(huge.fitted(&screens), window(0.0, 0.0, 2560.0, 1360.0));
        assert_eq!(largest(&[]), None);
    }

    #[test]
    fn no_known_monitors_leaves_the_placement_alone() {
        let saved = window(100.0, 50.0, 1000.0, 600.0);
        assert_eq!(saved.fitted(&[]), saved);
    }

    #[test]
    fn maximizing_keeps_the_size_to_go_back_to() {
        let normal = window(100.0, 50.0, 1000.0, 600.0);
        let seen = maximized(window(0.0, 0.0, 1366.0, 688.0));
        assert_eq!(
            Placement::after(normal, seen, &[LAPTOP, RIGHT]),
            maximized(normal)
        );
        let back = window(120.0, 60.0, 1000.0, 600.0);
        assert_eq!(
            Placement::after(maximized(normal), back, &[LAPTOP, RIGHT]),
            back
        );
    }

    #[test]
    fn a_window_maximized_on_another_monitor_is_remembered_there() {
        let normal = window(100.0, 50.0, 1000.0, 600.0);
        let seen = maximized(window(1366.0, 0.0, 2560.0, 1360.0));
        let kept = Placement::after(normal, seen, &[LAPTOP, RIGHT]);
        assert_eq!(kept, maximized(window(2146.0, 380.0, 1000.0, 600.0)));
        assert_eq!(kept.fitted(&[LAPTOP, RIGHT]), kept);
    }

    #[test]
    fn a_saved_placement_loads_back_and_a_bad_file_is_ignored() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("new-folder").join("session.window.json");
        assert_eq!(Placement::load(&path), None);

        let saved = maximized(window(-1800.0, -150.0, 1280.0, 800.0));
        saved.save(&path).expect("save");
        assert_eq!(Placement::load(&path), Some(saved));

        for bad in [
            "",
            "not json",
            r#"{"x":0}"#,
            r#"{"x":0,"y":0,"width":0,"height":0,"maximized":false}"#,
        ] {
            std::fs::write(&path, bad).expect("write");
            assert_eq!(Placement::load(&path), None, "{bad:?}");
        }
    }
}
