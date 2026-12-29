//! Fire-and-forget handoff to the operating system's own properties dialog.
//!
//! Quickthorn asks the desktop to show *its* Properties window and learns only
//! whether the request was accepted. It never owns, tracks, positions or waits
//! on the resulting window, and it never reads, stats or mutates the files —
//! the paths cross as exact structured values and nothing else happens here.
//!
//! Production injects [`OsSystemProperties`]; tests inject
//! [`FakeSystemProperties`]. Targets with no route get
//! [`UnsupportedSystemProperties`], which reports unavailable with a reason and
//! never reports success.

use std::{
    path::{Component, Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

#[cfg(target_os = "linux")]
use glib::variant::ToVariant;

/// Maximum items in one properties request.
///
/// Deliberately far below the clipboard's 16,384-path bound: several file
/// managers open *one window per item*, so the blast radius of a mis-click is
/// measured in windows a person has to close by hand, not in bytes. Thirty-two
/// comfortably covers a deliberate multi-select while keeping the worst case
/// recoverable without force-quitting the desktop.
pub const MAX_ITEMS: usize = 32;

/// Why a properties handoff did not happen.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PropertiesError {
    /// The request was refused by Quickthorn before anything was asked of the
    /// platform: too many items, an empty set, or a path that is not an exact
    /// absolute OS path.
    #[error("{0}")]
    Refused(String),
    /// The platform route is absent, unreachable, refused the call, or did not
    /// answer in time. The caller falls back to Quickthorn's own dialog.
    #[error("The system properties dialog is unavailable: {0}")]
    Unavailable(String),
}

/// Whether the system properties route can actually be reached right now.
///
/// This is a runtime answer, never a compile-time guess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Support {
    /// The route was found on this running system.
    Available,
    /// The route is not usable here; the string is a caller-showable reason.
    Unavailable(String),
}

impl Support {
    /// True only when the route was actually found.
    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available)
    }

    /// The reason the route is unusable, if it is unusable.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Available => None,
            Self::Unavailable(reason) => Some(reason),
        }
    }
}

/// A desktop activation token, minted by the **caller** and carried through.
///
/// Desktops refuse to let a newly opened window take focus unless the request
/// carries a token proving a person asked for it — a startup-notification id on
/// X11, an `xdg-activation-v1` token on Wayland. Without one the Properties
/// window opens *behind* Quickthorn and never focuses, which is indistinguishable
/// from the feature not working.
///
/// This crate deliberately has no toolkit, no window and no user event, so it
/// cannot mint a token and never tries: it only carries what its caller
/// supplies. The shell that owns the window (and therefore the display
/// connection and the timestamp of the user's keystroke) is the only layer that
/// can produce an honest one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationToken(String);

impl ActivationToken {
    /// Accept a token the caller's toolkit minted, or `None` when the string is
    /// not one that can be carried.
    ///
    /// An unusable token is the *absence* of a token, not an error: the handoff
    /// still happens, the desktop simply applies its own focus policy as it did
    /// before. Blank strings and NUL are rejected because neither can mean
    /// anything on the far side — an empty `StartupId` is precisely the "no
    /// token" case, and a NUL cannot cross a D-Bus string at all.
    pub fn new(token: impl Into<String>) -> Option<Self> {
        let token = token.into();
        if token.trim().is_empty() || token.contains('\0') {
            None
        } else {
            Some(Self(token))
        }
    }

    /// The token exactly as its caller minted it.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A bounded, validated set of exact OS paths to show properties for.
///
/// Construction is the only way to reach [`SystemProperties::show`], so an
/// oversized or malformed set can never be partially handed to the platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertiesRequest {
    paths: Vec<PathBuf>,
}

impl PropertiesRequest {
    /// Check the item count *before* collecting paths.
    ///
    /// Callers that know the size of the chosen set up front use this to refuse
    /// without materialising thousands of paths first.
    pub fn check_count(count: usize) -> Result<(), PropertiesError> {
        if count == 0 {
            return Err(PropertiesError::Refused(
                "Choose at least one file to show properties for".into(),
            ));
        }
        if count > MAX_ITEMS {
            return Err(PropertiesError::Refused(format!(
                "Too many items for the system properties dialog; choose at most {MAX_ITEMS}"
            )));
        }
        Ok(())
    }

    /// Validate a set of exact absolute OS paths. Does not touch the
    /// filesystem: no open, no stat, no readlink.
    pub fn new(paths: Vec<PathBuf>) -> Result<Self, PropertiesError> {
        Self::check_count(paths.len())?;
        for path in &paths {
            validate_path(path)?;
        }
        Ok(Self { paths })
    }

    /// The exact paths, in the order they were chosen.
    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }
}

fn validate_path(path: &Path) -> Result<(), PropertiesError> {
    let bytes = path.as_os_str().as_encoded_bytes();
    // `Path::components` folds an interior `.` away, so the raw separators are
    // checked too — the platform must receive what the user chose, not a form
    // Quickthorn re-resolved on their behalf.
    let separators: &[u8] = if cfg!(windows) { b"/\\" } else { b"/" };
    let exact = !bytes.contains(&0)
        && path.is_absolute()
        && !path
            .components()
            .any(|part| matches!(part, Component::CurDir | Component::ParentDir))
        && !bytes
            .split(|byte| separators.contains(byte))
            .any(|part| part == b"." || part == b"..");
    if exact {
        Ok(())
    } else {
        Err(PropertiesError::Refused(
            "Properties needs exact absolute OS paths without NUL or dot segments".into(),
        ))
    }
}

/// The injectable system-properties port.
///
/// `show` is fire-and-forget: `Ok` means the platform accepted the request.
/// Nothing further about the dialog is asserted or awaited.
pub trait SystemProperties: Send + Sync {
    /// Whether the route is reachable on this running system, with a reason
    /// when it is not.
    ///
    /// This asks the platform a real question, so call it **deliberately** —
    /// when the user asks for properties — not eagerly at startup and not on
    /// every keystroke.
    ///
    /// On **macOS** that question is an Apple Event to Finder. The first call
    /// on a machine that has never granted it can raise the system's Automation
    /// permission prompt; a prompt the user does not answer inside the bound is
    /// reported as unavailable, and the caller falls back to Quickthorn's own dialog.
    /// Later calls, once granted, are silent.
    fn support(&self) -> Support;

    /// Hand the exact paths to the platform. `Ok` means accepted, nothing more.
    ///
    /// `activation` is the caller's [`ActivationToken`]. It is the only reason
    /// the desktop is *able* to focus the window it opens; passing `None` still
    /// works, but the desktop's focus-stealing prevention then has nothing to
    /// honour and the dialog usually appears behind Quickthorn. Quickthorn supplies the
    /// token and stops there — where the window goes and whether it ends up
    /// focused remain the desktop's decision.
    ///
    /// Batch behaviour belongs to the platform, not to Quickthorn, and it is not
    /// uniform. Linux and Windows are best-effort per item. **macOS is
    /// all-or-nothing**: Finder resolves each path to an alias, so a single
    /// path that no longer exists fails the whole batch rather than showing
    /// properties for the rest. `Ok` means the platform accepted the request —
    /// never read it as "every item got a window".
    fn show(
        &self,
        request: &PropertiesRequest,
        activation: Option<&ActivationToken>,
    ) -> Result<(), PropertiesError>;

    /// Validate and hand off in one step.
    fn show_paths(
        &self,
        paths: Vec<PathBuf>,
        activation: Option<ActivationToken>,
    ) -> Result<(), PropertiesError> {
        self.show(&PropertiesRequest::new(paths)?, activation.as_ref())
    }
}

/// The portable no-support default: no route, and never a false success.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedSystemProperties;

const NO_ROUTE: &str = "this system has no properties dialog Quickthorn can ask for";

impl SystemProperties for UnsupportedSystemProperties {
    fn support(&self) -> Support {
        Support::Unavailable(NO_ROUTE.into())
    }

    fn show(
        &self,
        _request: &PropertiesRequest,
        _activation: Option<&ActivationToken>,
    ) -> Result<(), PropertiesError> {
        Err(PropertiesError::Unavailable(NO_ROUTE.into()))
    }
}

/// Test double that records exactly what a caller handed over.
#[derive(Debug)]
pub struct FakeSystemProperties {
    support: Support,
    requested: Mutex<Vec<(Vec<PathBuf>, Option<ActivationToken>)>>,
}

impl FakeSystemProperties {
    /// A route that is present and accepts every valid request.
    pub fn available() -> Self {
        Self {
            support: Support::Available,
            requested: Mutex::new(Vec::new()),
        }
    }

    /// A route that is absent for the given reason.
    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            support: Support::Unavailable(reason.into()),
            requested: Mutex::new(Vec::new()),
        }
    }

    /// Every path set that actually reached the platform, in call order.
    pub fn requested(&self) -> Vec<Vec<PathBuf>> {
        self.handoffs()
            .into_iter()
            .map(|(paths, _)| paths)
            .collect()
    }

    /// Every activation token that reached the platform, in the same call
    /// order as [`Self::requested`]. `None` is a handoff whose caller had no
    /// token to give.
    pub fn activations(&self) -> Vec<Option<ActivationToken>> {
        self.handoffs()
            .into_iter()
            .map(|(_, activation)| activation)
            .collect()
    }

    fn handoffs(&self) -> Vec<(Vec<PathBuf>, Option<ActivationToken>)> {
        match self.requested.lock() {
            Ok(seen) => seen.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

impl SystemProperties for FakeSystemProperties {
    fn support(&self) -> Support {
        self.support.clone()
    }

    fn show(
        &self,
        request: &PropertiesRequest,
        activation: Option<&ActivationToken>,
    ) -> Result<(), PropertiesError> {
        if let Support::Unavailable(reason) = &self.support {
            return Err(PropertiesError::Unavailable(reason.clone()));
        }
        let handoff = (request.paths().to_vec(), activation.cloned());
        match self.requested.lock() {
            Ok(mut seen) => seen.push(handoff),
            Err(poisoned) => poisoned.into_inner().push(handoff),
        }
        Ok(())
    }
}

// ---- bounded, off-thread native calls --------------------------------------

/// How long the availability probe may take. It only asks the bus daemon (or
/// the local shell) a question it already knows the answer to.
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// How long the handoff itself may take. The desktop's file manager may have
/// to be started on demand, so this is longer than the probe.
pub(crate) const SHOW_TIMEOUT: Duration = Duration::from_secs(8);

/// Slack on top of a native call's own deadline, so the native side reports
/// its specific error instead of always racing the outer guard.
///
/// Only meaningful where the inner call actually has a deadline of its own —
/// GIO's D-Bus `timeout_msec`, which today is Linux alone. `SHObjectProperties`
/// and `osascript` have none, so there the outer guard *is* the deadline and no
/// slack applies. The `test` arm keeps the arithmetic tests compiling on every
/// host, since Windows and macOS cannot be run here.
#[cfg(any(target_os = "linux", test))]
const GRACE: Duration = Duration::from_secs(1);

/// Outer guard for native work whose inner calls carry deadlines of their own.
///
/// The guard must outlive the worst case — every inner call timing out in turn
/// — or it fires first and replaces the specific reason ("the session bus did
/// not list activatable names") with a generic "did not answer". Callers pass
/// how many sequential inner calls the work makes, so the relationship is
/// readable at the call site instead of arithmetic each reader has to redo.
///
/// Linux-only in a shipped build, for the reason on [`GRACE`]; compiled under
/// `test` everywhere so its arithmetic stays pinned on every host.
#[cfg(any(target_os = "linux", test))]
fn guard_for(inner_deadline: Duration, sequential_calls: u32) -> Duration {
    inner_deadline
        .checked_mul(sequential_calls)
        .and_then(|worst_case| worst_case.checked_add(GRACE))
        .unwrap_or(Duration::MAX)
}

/// Run synchronous native work on a worker thread and wait at most `timeout`.
///
/// The calling thread — the UI thread in the desktop shell — is always released
/// at the deadline, so a wedged desktop cannot wedge Quickthorn. A timed-out call is
/// reported as unavailable, never as success.
///
/// Accepted consequence, stated rather than left to be discovered: the worker
/// is **not** cancelled at the deadline, and neither is the native call inside
/// it. `SHObjectProperties` takes no timeout and the `osascript` child is not
/// killed, so a truly wedged shell or Finder leaves an orphaned thread behind
/// (and on macOS an orphaned process). That is the price of fire-and-forget —
/// Quickthorn stays responsive, the count is bounded by how often a person can ask
/// for properties, and tearing down a thread mid-call into a native UI routine
/// would be worse than leaking it.
fn bounded_call<T: Send + 'static>(
    timeout: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, PropertiesError> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    match rx.recv_timeout(timeout) {
        Ok(value) => Ok(value),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(PropertiesError::Unavailable(
            format!("the desktop did not answer within {:.0?}", timeout),
        )),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(PropertiesError::Unavailable(
            "the system properties request ended without an answer".into(),
        )),
    }
}

fn unavailable_support(error: PropertiesError) -> Support {
    match error {
        PropertiesError::Unavailable(reason) | PropertiesError::Refused(reason) => {
            Support::Unavailable(reason)
        }
    }
}

/// The real operating-system route for this build target.
///
/// Linux asks `org.freedesktop.FileManager1.ShowItemProperties` over the
/// session bus; Windows calls `SHObjectProperties`; macOS asks Finder to open
/// its information window. Targets with no route behave like
/// [`UnsupportedSystemProperties`].
///
/// Two macOS-only behaviours a cross-platform caller cannot see from the type
/// alone, repeated here so they are not buried in `cfg`-gated internals:
///
/// - [`SystemProperties::support`] sends an Apple Event, so the first call can
///   raise the system's Automation permission prompt. Call it when the user
///   asks for properties, not at startup. An unanswered prompt reports
///   unavailable.
/// - [`SystemProperties::show`] is all-or-nothing: Finder resolves every path
///   to an alias first, so one missing path fails the whole batch. Linux and
///   Windows are best-effort per item.
///
/// Only the Linux route has been verified against a real desktop. The Windows
/// and macOS routes have unit tests and cross-compilation only.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsSystemProperties;

impl SystemProperties for OsSystemProperties {
    fn support(&self) -> Support {
        #[cfg(target_os = "linux")]
        {
            linux_support()
        }
        #[cfg(target_os = "windows")]
        {
            windows_support()
        }
        #[cfg(target_os = "macos")]
        {
            macos_support()
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        {
            UnsupportedSystemProperties.support()
        }
    }

    fn show(
        &self,
        request: &PropertiesRequest,
        activation: Option<&ActivationToken>,
    ) -> Result<(), PropertiesError> {
        #[cfg(target_os = "linux")]
        {
            linux_show(request, activation)
        }
        #[cfg(target_os = "windows")]
        {
            // `SHObjectProperties` has no parameter for an activation token:
            // the shell shows the property sheet on the calling thread's
            // desktop and focuses it itself. The token is accepted and unused
            // here rather than refused, so one caller works on every target.
            let _ = activation;
            windows_show(request)
        }
        #[cfg(target_os = "macos")]
        {
            // Finder is asked to `activate` inside the script, which is macOS's
            // own equivalent of handing over activation; there is no separate
            // token to pass.
            let _ = activation;
            macos_show(request)
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        {
            UnsupportedSystemProperties.show(request, activation)
        }
    }
}

// ---- Linux: org.freedesktop.FileManager1 -----------------------------------

/// The freedesktop file-manager bus name, object path and interface all share
/// this string.
#[cfg(target_os = "linux")]
pub(crate) const FILE_MANAGER1_NAME: &str = "org.freedesktop.FileManager1";
#[cfg(target_os = "linux")]
const FILE_MANAGER1_PATH: &str = "/org/freedesktop/FileManager1";

/// The questions [`probe_file_manager`] asks the bus daemon, in order.
///
/// The probe's outer guard is sized from this list, so adding a question
/// widens the budget instead of silently overrunning it.
#[cfg(target_os = "linux")]
const BUS_QUESTIONS: [&str; 2] = ["ListActivatableNames", "NameHasOwner"];

/// Outer guard for the availability probe: every bus question may spend its
/// own [`PROBE_TIMEOUT`], and they run one after another.
#[cfg(target_os = "linux")]
fn linux_probe_guard() -> Duration {
    guard_for(
        PROBE_TIMEOUT,
        u32::try_from(BUS_QUESTIONS.len()).unwrap_or(u32::MAX),
    )
}

/// The bus's own answer about the file manager. Activatable counts: D-Bus
/// starts the implementation on demand.
#[cfg(target_os = "linux")]
fn support_from_bus(activatable: &[String], has_owner: bool) -> Support {
    if has_owner || activatable.iter().any(|name| name == FILE_MANAGER1_NAME) {
        Support::Available
    } else {
        Support::Unavailable(format!(
            "no {FILE_MANAGER1_NAME} implementation is running or activatable on the session bus"
        ))
    }
}

/// GIO owns the path-to-URI conversion. Never concatenate `file://` onto a
/// name: spaces, `&`, quotes and non-ASCII all need percent-encoding.
#[cfg(target_os = "linux")]
fn file_uris(request: &PropertiesRequest) -> Vec<String> {
    use gio::prelude::FileExt;
    request
        .paths()
        .iter()
        .map(|path| gio::File::for_path(path).uri().to_string())
        .collect()
}

#[cfg(target_os = "linux")]
fn linux_support() -> Support {
    match bounded_call(linux_probe_guard(), probe_file_manager) {
        Ok(support) => support,
        Err(error) => unavailable_support(error),
    }
}

#[cfg(target_os = "linux")]
fn probe_file_manager() -> Support {
    let connection = match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        Ok(connection) => connection,
        Err(error) => {
            return Support::Unavailable(format!("the session bus is unreachable: {error}"))
        }
    };
    let activatable = match call_bus_daemon(&connection, BUS_QUESTIONS[0], None) {
        Ok(reply) => reply
            .try_child_get::<Vec<String>>(0)
            .ok()
            .flatten()
            .unwrap_or_default(),
        Err(error) => {
            return Support::Unavailable(format!(
                "the session bus did not list activatable names: {error}"
            ))
        }
    };
    let has_owner = call_bus_daemon(
        &connection,
        BUS_QUESTIONS[1],
        Some((FILE_MANAGER1_NAME.to_string(),).to_variant()),
    )
    .ok()
    .and_then(|reply| reply.try_child_get::<bool>(0).ok().flatten())
    .unwrap_or(false);
    support_from_bus(&activatable, has_owner)
}

#[cfg(target_os = "linux")]
fn call_bus_daemon(
    connection: &gio::DBusConnection,
    method: &str,
    parameters: Option<glib::Variant>,
) -> Result<glib::Variant, glib::Error> {
    let timeout = i32::try_from(PROBE_TIMEOUT.as_millis()).unwrap_or(i32::MAX);
    connection.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        method,
        parameters.as_ref(),
        None,
        gio::DBusCallFlags::NONE,
        timeout,
        gio::Cancellable::NONE,
    )
}

/// Build the `ShowItemProperties(URIs: as, StartupId: s)` arguments.
///
/// The StartupId is the desktop's focus-stealing-prevention token. An empty one
/// means "no person asked for this", which is why the window manager used to
/// leave the Properties window unfocused behind Quickthorn. Quickthorn passes the token its
/// caller minted; it still does not own, place or raise the window.
#[cfg(target_os = "linux")]
fn show_item_properties_arguments(
    uris: &[String],
    activation: Option<&ActivationToken>,
) -> glib::Variant {
    let startup_id = activation.map(ActivationToken::as_str).unwrap_or_default();
    (uris.to_vec(), startup_id.to_owned()).to_variant()
}

#[cfg(target_os = "linux")]
fn linux_show(
    request: &PropertiesRequest,
    activation: Option<&ActivationToken>,
) -> Result<(), PropertiesError> {
    let arguments = show_item_properties_arguments(&file_uris(request), activation);
    // One inner call — `ShowItemProperties` — carrying its own GIO deadline.
    bounded_call(guard_for(SHOW_TIMEOUT, 1), move || {
        let connection =
            gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).map_err(|error| {
                PropertiesError::Unavailable(format!("the session bus is unreachable: {error}"))
            })?;
        let timeout = i32::try_from(SHOW_TIMEOUT.as_millis()).unwrap_or(i32::MAX);
        connection
            .call_sync(
                Some(FILE_MANAGER1_NAME),
                FILE_MANAGER1_PATH,
                FILE_MANAGER1_NAME,
                "ShowItemProperties",
                Some(&arguments),
                None,
                gio::DBusCallFlags::NONE,
                timeout,
                gio::Cancellable::NONE,
            )
            .map(|_| ())
            .map_err(|error| {
                PropertiesError::Unavailable(format!(
                    "{FILE_MANAGER1_NAME} did not show properties: {error}"
                ))
            })
    })?
}

// ---- Windows: SHObjectProperties -------------------------------------------

/// `SHObjectProperties` takes one NUL-terminated wide object path per call.
#[cfg(any(target_os = "windows", test))]
fn windows_object(path: &Path) -> Result<Vec<u16>, PropertiesError> {
    let mut wide = encode_wide(path.as_os_str())?;
    if wide.contains(&0) {
        return Err(PropertiesError::Refused(
            "Properties needs exact absolute OS paths without NUL or dot segments".into(),
        ));
    }
    wide.push(0);
    Ok(wide)
}

#[cfg(target_os = "windows")]
fn encode_wide(text: &std::ffi::OsStr) -> Result<Vec<u16>, PropertiesError> {
    use std::os::windows::ffi::OsStrExt;
    Ok(text.encode_wide().collect())
}

/// Host-side stand-in so the Windows conversion can be unit-tested where it
/// cannot be run. Never compiled into a shipped non-Windows build.
#[cfg(all(not(target_os = "windows"), test))]
fn encode_wide(text: &std::ffi::OsStr) -> Result<Vec<u16>, PropertiesError> {
    Ok(text
        .to_str()
        .ok_or_else(|| PropertiesError::Refused("Properties needs a representable path".into()))?
        .encode_utf16()
        .collect())
}

/// Without a running shell there is no property-sheet host to show.
#[cfg(any(target_os = "windows", test))]
fn windows_shell_support(shell_window: bool) -> Support {
    if shell_window {
        Support::Available
    } else {
        Support::Unavailable(
            "the Windows shell is not running, so there is no property sheet to show".into(),
        )
    }
}

#[cfg(target_os = "windows")]
fn windows_support() -> Support {
    // A real runtime question: Explorer's desktop window exists only when the
    // shell is running for this session. `GetShellWindow` has no deadline of
    // its own, so the outer guard is the only bound and no slack applies.
    match bounded_call(PROBE_TIMEOUT, || unsafe {
        !windows::Win32::UI::WindowsAndMessaging::GetShellWindow().is_invalid()
    }) {
        Ok(present) => windows_shell_support(present),
        Err(error) => unavailable_support(error),
    }
}

#[cfg(target_os = "windows")]
fn windows_show(request: &PropertiesRequest) -> Result<(), PropertiesError> {
    let objects = request
        .paths()
        .iter()
        .map(|path| windows_object(path))
        .collect::<Result<Vec<_>, _>>()?;
    // `SHObjectProperties` takes no timeout parameter, so the outer guard is
    // the only bound on the whole batch and no slack applies.
    bounded_call(SHOW_TIMEOUT, move || {
        use windows::Win32::System::Com::{
            CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
        };
        use windows::Win32::UI::Shell::{SHObjectProperties, SHOP_FILEPATH};
        use windows_core::PCWSTR;

        // The property sheet is an apartment-threaded shell UI object, and
        // this is a worker thread, not the UI thread.
        let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let mut refused = 0usize;
        for object in &objects {
            let shown = unsafe {
                SHObjectProperties(None, SHOP_FILEPATH, PCWSTR(object.as_ptr()), PCWSTR::null())
            };
            if !shown.as_bool() {
                refused += 1;
            }
        }
        if initialized.is_ok() {
            unsafe { CoUninitialize() };
        }
        if refused == 0 {
            Ok(())
        } else {
            Err(PropertiesError::Unavailable(format!(
                "the Windows shell refused {refused} of {} properties requests",
                objects.len()
            )))
        }
    })?
}

// ---- macOS: Finder "Get Info" ----------------------------------------------

/// Paths arrive as `argv`, never spliced into the script text — quotes, `&`
/// and non-ASCII would otherwise be reinterpreted by AppleScript.
#[cfg(any(target_os = "macos", test))]
pub(crate) const FINDER_GET_INFO_SCRIPT: &str = concat!(
    "on run argv\n",
    "\ttell application \"Finder\"\n",
    "\t\tactivate\n",
    "\t\trepeat with item_path in argv\n",
    "\t\t\topen information window of (POSIX file (item_path as text) as alias)\n",
    "\t\tend repeat\n",
    "\tend tell\n",
    "end run\n",
);

/// The cheapest Apple Event that still proves Quickthorn may drive Finder.
#[cfg(target_os = "macos")]
const FINDER_PROBE_SCRIPT: &str = "tell application \"Finder\" to return name\n";

#[cfg(any(target_os = "macos", test))]
fn finder_get_info_command(paths: &[PathBuf]) -> std::process::Command {
    let mut command = std::process::Command::new("/usr/bin/osascript");
    // "-" reads the script from stdin; everything after it is `argv`.
    command.arg("-").args(paths);
    command
}

/// Map an `osascript` result onto a support answer. `-1743`
/// (`errAEEventNotPermitted`) is the absent Automation permission.
#[cfg(any(target_os = "macos", test))]
fn automation_answer(code: Option<i32>, stderr: &str) -> Support {
    match code {
        Some(0) => Support::Available,
        Some(_) if stderr.contains("-1743") => Support::Unavailable(
            "Quickthorn is not allowed to control Finder; grant Automation permission in System Settings > Privacy & Security > Automation"
                .into(),
        ),
        Some(_) => Support::Unavailable(format!("Finder did not answer: {}", stderr.trim())),
        None => Support::Unavailable(
            "Finder could not be asked; /usr/bin/osascript did not run".into(),
        ),
    }
}

#[cfg(target_os = "macos")]
fn run_osascript(
    mut command: std::process::Command,
    script: &str,
) -> Result<(Option<i32>, String), String> {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    match child.stdin.take() {
        Some(mut stdin) => stdin
            .write_all(script.as_bytes())
            .map_err(|error| error.to_string())?,
        None => return Err("osascript did not accept a script".into()),
    }
    let output = child
        .wait_with_output()
        .map_err(|error| error.to_string())?;
    Ok((
        output.status.code(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    ))
}

/// Asks Finder a harmless question. The first call in a fresh install may
/// raise the system's Automation permission prompt; if the user does not
/// answer inside the bound the route reports unavailable and Quickthorn falls back.
#[cfg(target_os = "macos")]
fn macos_support() -> Support {
    // `osascript` has no deadline of its own, so the outer guard is the only
    // bound and no slack applies.
    match bounded_call(PROBE_TIMEOUT, || {
        let mut command = std::process::Command::new("/usr/bin/osascript");
        command.arg("-");
        run_osascript(command, FINDER_PROBE_SCRIPT)
    }) {
        Ok(Ok((code, stderr))) => automation_answer(code, &stderr),
        Ok(Err(reason)) => Support::Unavailable(format!("Finder could not be asked: {reason}")),
        Err(error) => unavailable_support(error),
    }
}

#[cfg(target_os = "macos")]
fn macos_show(request: &PropertiesRequest) -> Result<(), PropertiesError> {
    let paths = request.paths().to_vec();
    // `osascript` has no deadline of its own, so the outer guard is the only
    // bound and no slack applies.
    bounded_call(SHOW_TIMEOUT, move || {
        match run_osascript(finder_get_info_command(&paths), FINDER_GET_INFO_SCRIPT) {
            Ok((Some(0), _)) => Ok(()),
            Ok((code, stderr)) => Err(PropertiesError::Unavailable(
                match automation_answer(code, &stderr) {
                    Support::Unavailable(reason) => reason,
                    Support::Available => "Finder did not open the information window".into(),
                },
            )),
            Err(reason) => Err(PropertiesError::Unavailable(format!(
                "Finder could not be asked: {reason}"
            ))),
        }
    })?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    /// Absolute fixture root for the running target. Windows unit tests are
    /// compiled (not run) here, so the paths must still be absolute there.
    fn fixture_root() -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(r"C:\quickthorn props")
        } else {
            PathBuf::from("/tmp/quickthorn props")
        }
    }

    /// Names carrying every character class the spec calls out: a space, `&`,
    /// a single quote, a double quote and non-ASCII.
    fn awkward_paths() -> Vec<PathBuf> {
        let root = fixture_root();
        let names = [
            "two words.txt",
            "rock & roll.txt",
            "it's \"quoted\".txt",
            "naïve ü 日本語.txt",
        ];
        let paths: Vec<PathBuf> = names.iter().map(|name| root.join(name)).collect();
        // Self-check: a fixture that lost its awkwardness would silently stop
        // testing anything the requirement cares about.
        let joined: String = names.join("");
        for needle in [' ', '&', '\'', '"'] {
            assert!(joined.contains(needle), "fixture lost {needle:?}");
        }
        assert!(!joined.is_ascii(), "fixture lost its non-ASCII name");
        paths
    }

    fn paths_of(count: usize) -> Vec<PathBuf> {
        let root = fixture_root();
        (0..count)
            .map(|i| root.join(format!("item {i} & ü.txt")))
            .collect()
    }

    /// Requirement: awkward names survive the handoff byte-for-byte.
    #[test]
    fn exact_paths_reach_the_platform_unchanged() {
        let paths = awkward_paths();
        let fake = FakeSystemProperties::available();

        fake.show_paths(paths.clone(), None)
            .expect("handoff accepted");

        let delivered = fake.requested();
        assert_eq!(delivered.len(), 1, "exactly one platform request");
        let got: Vec<&[u8]> = delivered[0]
            .iter()
            .map(|p| p.as_os_str().as_encoded_bytes())
            .collect();
        let want: Vec<&[u8]> = paths
            .iter()
            .map(|p| p.as_os_str().as_encoded_bytes())
            .collect();
        assert_eq!(got, want, "paths must cross byte-for-byte");
    }

    /// Requirement: an oversized set is refused with a message naming the
    /// limit, and no dialog is requested for *any* of them.
    #[test]
    fn an_oversized_set_is_refused_with_the_limit_named_and_nothing_is_requested() {
        let limit = MAX_ITEMS.to_string();

        // The count is checkable before any paths are collected.
        assert!(PropertiesRequest::check_count(MAX_ITEMS).is_ok());
        let counted = PropertiesRequest::check_count(MAX_ITEMS + 1)
            .expect_err("one over the bound must be refused");
        assert!(
            counted.to_string().contains(&limit),
            "refusal must name the limit, got: {counted}"
        );

        // The bound sits exactly at MAX_ITEMS, not near it.
        assert!(PropertiesRequest::new(paths_of(MAX_ITEMS)).is_ok());

        let fake = FakeSystemProperties::available();
        let err = fake
            .show_paths(paths_of(MAX_ITEMS + 1), None)
            .expect_err("oversized handoff must be refused");
        assert!(
            matches!(err, PropertiesError::Refused(_)),
            "refusal is a bound, not an unavailable route: {err:?}"
        );
        assert!(
            err.to_string().contains(&limit),
            "refusal must name the limit, got: {err}"
        );
        assert!(
            fake.requested().is_empty(),
            "no dialog may be requested for any item in a refused set"
        );
    }

    /// Requirement: the service must not read, stat or mutate the files, and a
    /// path that would block on access must still behave predictably.
    #[cfg(unix)]
    #[test]
    fn a_request_neither_reads_nor_mutates_and_never_blocks_on_a_path() {
        let root = tempfile::tempdir().expect("tempdir");

        // Opening a FIFO with no writer blocks forever. If anything on the
        // request path opened it, this test would hang rather than fail.
        let fifo = root.path().join("blocking & pipe ü");
        let raw = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).expect("no NUL");
        assert_eq!(
            unsafe { libc::mkfifo(raw.as_ptr(), 0o600) },
            0,
            "mkfifo failed: {}",
            std::io::Error::last_os_error()
        );

        let kept = root.path().join("kept ' \" & ü.txt");
        std::fs::write(&kept, b"original").expect("write fixture");
        let before = std::fs::metadata(&kept)
            .expect("stat")
            .modified()
            .expect("mtime");
        let missing = root.path().join("never created ü.txt");
        assert!(!missing.exists(), "fixture must start absent");

        let fake = FakeSystemProperties::available();
        let started = Instant::now();
        fake.show_paths(vec![fifo.clone(), kept.clone(), missing.clone()], None)
            .expect("handoff accepted");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the request blocked on a path it should never have opened"
        );

        assert!(!missing.exists(), "the service created a missing path");
        assert_eq!(
            std::fs::read(&kept).expect("read back"),
            b"original",
            "the service mutated file content"
        );
        assert_eq!(
            std::fs::metadata(&kept)
                .expect("stat")
                .modified()
                .expect("mtime"),
            before,
            "the service mutated file modification time"
        );
        let mut entries: Vec<_> = std::fs::read_dir(root.path())
            .expect("read_dir")
            .map(|e| e.expect("entry").file_name())
            .collect();
        entries.sort();
        assert_eq!(
            entries.len(),
            2,
            "the service created or removed directory entries: {entries:?}"
        );

        // The delivered set is still exactly what was asked for — a missing or
        // unreadable path is not silently dropped.
        let delivered = fake.requested();
        assert_eq!(delivered[0], vec![fifo, kept, missing]);
    }

    /// Requirement: platform support is reported, never assumed. The portable
    /// default has no route and must never report success.
    #[test]
    fn the_portable_default_reports_no_support_with_a_reason_and_never_succeeds() {
        let service = UnsupportedSystemProperties;
        let Support::Unavailable(reason) = service.support() else {
            panic!("the portable default must not claim support");
        };
        assert!(
            !reason.trim().is_empty(),
            "unavailable must carry a reason a caller can show"
        );

        let err = service
            .show_paths(awkward_paths(), None)
            .expect_err("the portable default must not report success");
        assert!(
            matches!(err, PropertiesError::Unavailable(_)),
            "an absent route is unavailable, not a bounds refusal: {err:?}"
        );
    }

    /// Requirement: where the facility is unreachable, report it as unavailable
    /// with a reason and ask the platform for nothing.
    #[test]
    fn an_unavailable_route_reports_its_reason_and_asks_the_platform_for_nothing() {
        let reason = "no file manager answered on the session bus";
        let fake = FakeSystemProperties::unavailable(reason);

        assert_eq!(fake.support(), Support::Unavailable(reason.to_string()));
        let err = fake
            .show_paths(awkward_paths(), None)
            .expect_err("an unavailable route must not report success");
        assert!(matches!(err, PropertiesError::Unavailable(_)), "{err:?}");
        assert!(
            err.to_string().contains(reason),
            "the reason must reach the caller, got: {err}"
        );
        assert!(
            fake.requested().is_empty(),
            "an unavailable route must not deliver paths"
        );
    }

    /// The request carries exact absolute OS paths — never a displayed name, a
    /// relative fragment, or something with dot segments to re-resolve.
    #[test]
    fn a_request_must_be_a_non_empty_set_of_exact_absolute_paths() {
        let fake = FakeSystemProperties::available();

        assert!(
            matches!(
                fake.show_paths(vec![], None),
                Err(PropertiesError::Refused(_))
            ),
            "an empty set is not a handoff"
        );

        let root = fixture_root();
        let rejects = [
            PathBuf::from("relative & ü.txt"),
            root.join("..").join("escape ü.txt"),
            root.join(".").join("dot ü.txt"),
        ];
        for bad in rejects {
            let Err(err) = fake.show_paths(vec![bad.clone()], None) else {
                panic!("{bad:?} must not be handed to the platform");
            };
            assert!(
                matches!(err, PropertiesError::Refused(_)),
                "{bad:?} must be refused, got {err:?}"
            );
        }

        assert!(
            fake.requested().is_empty(),
            "a refused request must not reach the platform"
        );
    }

    // ---- Task 2: platform adapters -------------------------------------

    /// Requirement: an unresponsive desktop cannot wedge Quickthorn — native work
    /// runs off the calling thread and the wait is bounded.
    #[test]
    fn native_work_runs_off_the_calling_thread_and_the_wait_is_bounded() {
        let caller = std::thread::current().id();
        let worker = bounded_call(Duration::from_secs(10), move || std::thread::current().id())
            .expect("prompt work must answer");
        assert_ne!(
            worker, caller,
            "synchronous native work must not run on the calling thread"
        );

        let started = Instant::now();
        let err = bounded_call(Duration::from_millis(150), || {
            std::thread::sleep(Duration::from_secs(60));
        })
        .expect_err("a wedged desktop must not be reported as success");
        assert!(
            matches!(err, PropertiesError::Unavailable(_)),
            "a timeout is reported as unavailable, not as a bounds refusal: {err:?}"
        );
        assert!(
            err.to_string().contains("did not answer"),
            "the timeout reason must say what happened, got: {err}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the caller was not released at the timeout"
        );
    }

    /// An outer guard exists to let the *inner* call report its own, specific
    /// reason. That only holds if the guard outlives every inner deadline it
    /// wraps, so the guard has to grow with the number of sequential calls.
    #[test]
    fn a_guard_grows_with_the_number_of_calls_it_has_to_outlive() {
        assert!(guard_for(PROBE_TIMEOUT, 1) > PROBE_TIMEOUT);
        assert!(guard_for(PROBE_TIMEOUT, 3) > PROBE_TIMEOUT * 3);
        assert!(
            guard_for(PROBE_TIMEOUT, 3) > guard_for(PROBE_TIMEOUT, 2),
            "a guard that ignores the call count is not a guard"
        );
    }

    /// The Linux probe asks the bus daemon more than one question, and its
    /// guard must outlive all of them timing out in turn — otherwise the guard
    /// fires first and the caller gets a generic timeout instead of the reason.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_linux_probe_guard_outlives_the_worst_case_of_every_bus_question() {
        let questions = u32::try_from(BUS_QUESTIONS.len()).unwrap_or(u32::MAX);
        let worst_case = PROBE_TIMEOUT * questions;
        let guard = linux_probe_guard();

        assert!(
            guard > worst_case,
            "guard {guard:?} must outlive the worst case {worst_case:?} of {questions} bus questions"
        );
        // Discriminating fixture: a single-call budget — what this used to be —
        // is genuinely too small for this probe, so the assertion above is
        // testing the arithmetic and not just any positive number.
        assert!(
            guard_for(PROBE_TIMEOUT, 1) < worst_case,
            "a one-question budget must not already cover a {questions}-question probe"
        );
    }

    /// Requirement: availability is a real check. On Linux that is the session
    /// bus's own answer about `org.freedesktop.FileManager1`, never a
    /// compile-time guess.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_support_is_decided_by_the_bus_and_not_by_the_build_target() {
        let other = vec![
            "org.freedesktop.Notifications".to_string(),
            "org.gnome.Shell".to_string(),
        ];
        let mut activatable = other.clone();
        activatable.push(FILE_MANAGER1_NAME.to_string());

        assert_eq!(
            support_from_bus(&activatable, false),
            Support::Available,
            "an activatable file manager is a usable route"
        );
        assert_eq!(
            support_from_bus(&other, true),
            Support::Available,
            "a file manager already on the bus is a usable route"
        );

        let Support::Unavailable(reason) = support_from_bus(&other, false) else {
            panic!("a bus with no file manager must not report support");
        };
        assert!(
            reason.contains(FILE_MANAGER1_NAME),
            "the reason must name what was missing, got: {reason}"
        );
    }

    /// Requirement: paths are converted with the platform's own API, never by
    /// concatenating a scheme onto a displayed name.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_uris_come_from_gio_and_round_trip_awkward_names_exactly() {
        use gio::prelude::FileExt;

        let paths = awkward_paths();
        let request = PropertiesRequest::new(paths.clone()).expect("valid request");
        let uris = file_uris(&request);

        assert_eq!(uris.len(), paths.len());
        for (uri, path) in uris.iter().zip(&paths) {
            assert!(uri.starts_with("file:///"), "not a file URI: {uri}");
            // A naive `format!("file://{path}")` leaves these raw. (`&` is a
            // legal URI sub-delimiter, so GIO deliberately keeps it — the
            // round-trip below is what pins that it survived intact.)
            for raw in [' ', '"'] {
                assert!(
                    !uri.contains(raw),
                    "{raw:?} was not percent-encoded in {uri}"
                );
            }
            assert!(
                uri.is_ascii(),
                "a URI must not carry raw non-ASCII bytes: {uri}"
            );
            assert_ne!(
                uri.as_str(),
                format!("file://{}", path.display()),
                "the URI must come from GIO, not from concatenating a scheme"
            );
            let back = gio::File::for_uri(uri)
                .path()
                .expect("URI resolves to a path");
            assert_eq!(
                back.as_os_str().as_encoded_bytes(),
                path.as_os_str().as_encoded_bytes(),
                "the URI must round-trip to the exact original path"
            );
        }
    }

    /// The Linux availability probe talks to the real session bus. It must
    /// answer within its own bound and, when it says no, say why.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_real_session_bus_probe_answers_within_its_bound_with_a_reason() {
        let started = Instant::now();
        let support = OsSystemProperties.support();
        assert!(
            started.elapsed() < linux_probe_guard() * 2,
            "the availability probe is not bounded"
        );
        if let Support::Unavailable(reason) = &support {
            assert!(
                !reason.trim().is_empty(),
                "an unavailable route must say why"
            );
        }
    }

    /// Runtime verification of the real Linux route. Ignored by default: it
    /// opens a real Properties window on the running desktop.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "opens a real Properties window on the session bus"]
    fn linux_route_opens_the_real_desktop_properties_window() {
        let root = tempfile::tempdir().expect("tempdir");
        let file = root.path().join("quickthorn props & naïve ü.txt");
        std::fs::write(&file, b"properties fixture").expect("write fixture");

        assert_eq!(
            OsSystemProperties.support(),
            Support::Available,
            "this host was measured to have an activatable file manager"
        );
        // A hand-made token stands in for a toolkit's here: this crate has no
        // display connection, so it cannot mint an honest one. Whether the
        // window actually *took* focus is proved where a real token can be
        // minted — `quickthorn-desktop`'s activation tests.
        OsSystemProperties
            .show_paths(
                vec![file],
                ActivationToken::new(format!(
                    "quickthorn/testhost/{}-1-0_TIME1",
                    std::process::id()
                )),
            )
            .expect("the real desktop accepted the request");
        // Give the window a moment to appear before the fixture is removed.
        std::thread::sleep(Duration::from_secs(3));
    }

    /// Requirement: the caller's activation token is what crosses as the
    /// freedesktop `StartupId`. An empty StartupId is exactly the defect this
    /// guards: the desktop's focus-stealing prevention has no token to honour,
    /// so the Properties window opens behind Quickthorn and never takes focus.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_linux_startup_id_carries_the_callers_activation_token() {
        let request = PropertiesRequest::new(awkward_paths()).expect("valid request");
        let uris = file_uris(&request);
        let minted = "quickthorn/somehost/4242-1-0_TIME912345";
        let token = ActivationToken::new(minted).expect("a caller-minted token");

        let with_token = show_item_properties_arguments(&uris, Some(&token));
        let carried: String = with_token
            .try_child_get(1)
            .ok()
            .flatten()
            .expect("StartupId is the second argument");
        assert_eq!(
            carried, minted,
            "the caller's token must cross unchanged as the StartupId"
        );

        // Discriminating half: without a token the StartupId is empty, so a
        // test that always saw a token would not be testing the passing.
        let without_token = show_item_properties_arguments(&uris, None);
        let absent: String = without_token
            .try_child_get(1)
            .ok()
            .flatten()
            .expect("StartupId is the second argument");
        assert!(
            absent.is_empty(),
            "no token means no StartupId, got: {absent}"
        );

        // The URIs are untouched either way — the token is added, not swapped in.
        for args in [&with_token, &without_token] {
            let carried_uris: Vec<String> = args
                .try_child_get(0)
                .ok()
                .flatten()
                .expect("URIs are the first argument");
            assert_eq!(carried_uris, uris, "the URIs must cross unchanged");
        }
    }

    /// The platform never invents a token, so it must recognise one it cannot
    /// use: an empty or blank string is the absence of a token, and a NUL
    /// cannot cross a D-Bus string at all.
    #[test]
    fn only_a_usable_activation_token_is_a_token() {
        for unusable in ["", "   ", "\t\n", "quickthorn/host/1\u{0}-1-0_TIME9"] {
            assert!(
                ActivationToken::new(unusable).is_none(),
                "{unusable:?} is not a usable activation token"
            );
        }
        let usable = ActivationToken::new("quickthorn/host/1-1-0_TIME9").expect("a usable token");
        assert_eq!(usable.as_str(), "quickthorn/host/1-1-0_TIME9");
    }

    /// Requirement: the token comes *from the caller*. The port carries it to
    /// the platform beside the paths and never mints one of its own.
    #[test]
    fn the_callers_activation_token_reaches_the_platform_beside_the_paths() {
        let fake = FakeSystemProperties::available();
        let token = ActivationToken::new("quickthorn/host/7-1-0_TIME4242").expect("a token");

        fake.show_paths(awkward_paths(), Some(token.clone()))
            .expect("handoff accepted");
        fake.show_paths(awkward_paths(), None)
            .expect("handoff accepted");

        assert_eq!(
            fake.activations(),
            vec![Some(token), None],
            "each handoff must carry exactly the token its caller supplied"
        );
    }

    /// Requirement: exact paths cross to `SHObjectProperties`, which takes a
    /// NUL-terminated wide string per object.
    #[test]
    fn a_windows_object_path_crosses_as_an_exact_nul_terminated_wide_string() {
        let path = PathBuf::from("C:\\quickthorn props\\it's \"quoted\" & naïve ü 日本語.txt");
        let wide = windows_object(&path).expect("wide object path");

        assert_eq!(
            wide.last(),
            Some(&0),
            "SHObjectProperties needs a NUL terminator"
        );
        assert!(
            !wide[..wide.len() - 1].contains(&0),
            "no interior NUL may be introduced"
        );
        let back = String::from_utf16(&wide[..wide.len() - 1]).expect("valid UTF-16");
        assert_eq!(
            back,
            path.as_os_str().to_str().expect("fixture is UTF-8"),
            "the object path must cross unchanged"
        );
    }

    /// Requirement: Windows support is a runtime answer too — no property
    /// sheet host exists without a running shell.
    #[test]
    fn windows_support_follows_the_running_shell_rather_than_the_build_target() {
        assert_eq!(windows_shell_support(true), Support::Available);
        let Support::Unavailable(reason) = windows_shell_support(false) else {
            panic!("no shell means no property sheet");
        };
        assert!(
            reason.to_lowercase().contains("shell"),
            "the reason must name what was missing, got: {reason}"
        );
    }

    /// Requirement: paths reach Finder as arguments, never spliced into script
    /// text where quotes and `&` would be reinterpreted.
    #[test]
    fn the_macos_route_passes_paths_as_arguments_never_as_script_text() {
        let paths = vec![
            PathBuf::from("/Users/quickthorn/props/two words.txt"),
            PathBuf::from("/Users/quickthorn/props/it's \"quoted\" & naïve ü.txt"),
        ];
        let command = finder_get_info_command(&paths);

        assert_eq!(
            command.get_program(),
            std::ffi::OsStr::new("/usr/bin/osascript")
        );
        let mut want: Vec<&std::ffi::OsStr> = vec![std::ffi::OsStr::new("-")];
        want.extend(paths.iter().map(|p| p.as_os_str()));
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            want,
            "the script comes over stdin and each path is its own argument"
        );

        assert!(
            FINDER_GET_INFO_SCRIPT.contains("on run argv"),
            "the script must take its paths as arguments"
        );
        for path in &paths {
            let text = path.as_os_str().to_str().expect("fixture is UTF-8");
            assert!(
                !FINDER_GET_INFO_SCRIPT.contains(text),
                "a path was spliced into the script text"
            );
        }
    }

    /// Requirement: an absent macOS automation permission is reported as
    /// unavailable with a reason, never as success.
    #[test]
    fn macos_reports_a_missing_automation_permission_rather_than_success() {
        assert_eq!(automation_answer(Some(0), ""), Support::Available);

        let denied = automation_answer(
            Some(1),
            "execution error: Not authorised to send Apple events to Finder. (-1743)",
        );
        let Support::Unavailable(reason) = denied else {
            panic!("a denied Apple Event must not report support");
        };
        assert!(
            reason.contains("Automation"),
            "the reason must name the permission to grant, got: {reason}"
        );

        let broken = automation_answer(Some(1), "Finder got an error: bad things");
        let Support::Unavailable(reason) = broken else {
            panic!("a failing Finder query must not report support");
        };
        assert!(
            reason.contains("bad things"),
            "the reason must carry what Finder said, got: {reason}"
        );

        assert!(
            !automation_answer(None, "").is_available(),
            "a route that could not even be asked is not available"
        );
    }
}
