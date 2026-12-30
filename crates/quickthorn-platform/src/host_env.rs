//! Clean environment for programs that belong to the host system.
//!
//! An AppImage points `LD_LIBRARY_PATH`, `GIO_MODULE_DIR` and similar variables at
//! its own bundled libraries. A host program such as `gio` that inherits them loads
//! those libraries instead of its own, and stops with "symbol lookup error" when it
//! is newer than they are.

use std::ffi::OsStr;
use std::process::Command;

/// Build a [`Command`] for a program installed on the host. Inside an AppImage it
/// does not inherit the variables that point into the AppImage.
pub fn host_command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(target_os = "linux")]
    if let Some(appdir) = std::env::var_os("APPDIR") {
        for (name, value) in without_appdir(std::path::Path::new(&appdir), std::env::vars_os()) {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
    }
    command
}

/// What to change for a host program: the variables that name a path inside `appdir`, each with what is left of its
/// `:`-separated list. `None` means nothing is left.
#[cfg(target_os = "linux")]
fn without_appdir(
    appdir: &std::path::Path,
    vars: impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> Vec<(std::ffi::OsString, Option<std::ffi::OsString>)> {
    if !appdir.is_absolute() || appdir.parent().is_none() {
        return Vec::new();
    }
    vars.filter_map(|(name, value)| {
        // The starter forces a theme that suits the bundled GTK. Other programs
        // must keep the theme of the desktop.
        if name == "GTK_THEME" {
            return Some((name, None));
        }
        if !std::env::split_paths(&value).any(|path| path.starts_with(appdir)) {
            return None;
        }
        // An empty entry means the current folder in LD_LIBRARY_PATH. The AppImage
        // starter leaves one at the end, so drop those too.
        let kept: Vec<_> = std::env::split_paths(&value)
            .filter(|path| !path.as_os_str().is_empty() && !path.starts_with(appdir))
            .collect();
        let kept = std::env::join_paths(kept)
            .ok()
            .filter(|list| !list.is_empty());
        Some((name, kept))
    })
    .collect()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::without_appdir;
    use std::ffi::OsString;
    use std::path::Path;

    fn changes(appdir: &str, vars: &[(&str, &str)]) -> Vec<(OsString, Option<OsString>)> {
        let vars = vars.iter().map(|(n, v)| (n.into(), v.into()));
        without_appdir(Path::new(appdir), vars)
    }

    /// Values as the 0.9.2 AppImage sets them. `gio mount` stopped with
    /// "undefined symbol: g_string_free_and_steal" when it inherited them.
    #[test]
    fn host_programs_do_not_inherit_appimage_libraries() {
        let got = changes(
            "/tmp/.mount_Quick",
            &[
                (
                    "LD_LIBRARY_PATH",
                    "/tmp/.mount_Quick/usr/lib/:/tmp/.mount_Quick/lib/:",
                ),
                ("GIO_MODULE_DIR", "/tmp/.mount_Quick//usr/lib/gio/modules"),
                ("PATH", "/tmp/.mount_Quick/usr/bin/:/usr/local/bin:/usr/bin"),
                ("GTK_THEME", "Adwaita:light"),
                ("HOME", "/home/me"),
                ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus"),
            ],
        );
        assert_eq!(
            got,
            vec![
                ("LD_LIBRARY_PATH".into(), None),
                ("GIO_MODULE_DIR".into(), None),
                ("PATH".into(), Some("/usr/local/bin:/usr/bin".into())),
                ("GTK_THEME".into(), None),
            ]
        );
    }

    #[test]
    fn the_users_own_library_path_is_kept() {
        let got = changes(
            "/tmp/.mount_Quick",
            &[
                ("LD_LIBRARY_PATH", "/tmp/.mount_Quick/usr/lib:/opt/mine/lib"),
                ("GTK_PATH", "/tmp/.mount_QuickOther/gtk"),
            ],
        );
        assert_eq!(
            got,
            vec![("LD_LIBRARY_PATH".into(), Some("/opt/mine/lib".into()))]
        );
    }

    #[test]
    fn an_unusable_appdir_changes_nothing() {
        for appdir in ["", "/", "relative"] {
            assert_eq!(
                changes(appdir, &[("PATH", "/usr/bin:relative/bin")]),
                vec![]
            );
        }
    }
}
