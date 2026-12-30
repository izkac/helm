//! Type icons from an application's own registration, for extensions the
//! Windows shell answers with a blank page.
//!
//! `SHGetFileInfoW` follows the user's default-app choice and stops there. When
//! that choice names an app that is gone (an uninstalled Store app is the usual
//! case), it reports the blank page even though another installed program, such
//! as Calibre for `.epub`, still registers an icon for the type. Explorer
//! replacements read that older registration, so Quickthorn does too.
//!
//! Only the extension is used. The file the icon depicts is never touched, and
//! icon resources are read from local drives only.

#[cfg(target_os = "windows")]
use super::IconSize;

/// Split a `DefaultIcon` value (`"C:\App\app.exe",-3`) into path and index.
///
/// `None` for values that name no resource of their own, such as `%1`.
fn parse_icon_location(value: &str) -> Option<(&str, i32)> {
    let value = value.trim();
    let (path, index) = match value.rsplit_once(',') {
        Some((path, index)) => match index.trim().parse() {
            Ok(index) => (path, index),
            Err(_) => (value, 0),
        },
        None => (value, 0),
    };
    let path = path.trim().trim_matches('"').trim();
    (!path.is_empty() && !path.starts_with('%')).then_some((path, index))
}

/// The icon registered for `extension` by any installed program.
///
/// Tries the extension's own class first, then its "open with" list.
#[cfg(target_os = "windows")]
pub(super) fn icon_for_extension(extension: &str, size: IconSize) -> Option<(u32, u32, Vec<u8>)> {
    let class_key = format!(".{extension}");
    let open_with = registry::value_names(&format!("{class_key}\\OpenWithProgids"));
    registry::default_value(&class_key)
        .into_iter()
        .chain(open_with)
        .filter(|class| !class.is_empty())
        .find_map(|class| {
            let location = registry::default_value(&format!("{class}\\DefaultIcon"))?;
            let (path, index) = parse_icon_location(&location)?;
            super::embedded::windows_extract_local_resource_icon(path, index, size)
        })
}

#[cfg(target_os = "windows")]
mod registry {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegEnumValueW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CLASSES_ROOT, KEY_READ,
        RRF_RT_REG_SZ,
    };
    use windows_core::{PCWSTR, PWSTR};

    /// Most "open with" entries read for one extension.
    const MAX_VALUES: u32 = 32;
    /// Longest value or value name read, in UTF-16 units. Longer ones are skipped.
    const MAX_UNITS: usize = 1024;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// The default string value of a class key, with variables expanded.
    pub(super) fn default_value(key: &str) -> Option<String> {
        let key = wide(key);
        let mut buffer = [0u16; MAX_UNITS];
        let mut bytes = u32::try_from(std::mem::size_of_val(&buffer)).ok()?;
        // SAFETY: `key` is NUL-terminated and `bytes` is the buffer's real size.
        let status = unsafe {
            RegGetValueW(
                HKEY_CLASSES_ROOT,
                PCWSTR(key.as_ptr()),
                PCWSTR::null(),
                RRF_RT_REG_SZ,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        if status != ERROR_SUCCESS {
            return None;
        }
        let units = buffer.iter().position(|&unit| unit == 0)?;
        Some(String::from_utf16_lossy(&buffer[..units]))
    }

    /// The value names under a class key, in a stable order.
    pub(super) fn value_names(key: &str) -> Vec<String> {
        let key = wide(key);
        let mut handle = HKEY::default();
        // SAFETY: `key` is NUL-terminated; the handle is closed below.
        let opened = unsafe {
            RegOpenKeyExW(
                HKEY_CLASSES_ROOT,
                PCWSTR(key.as_ptr()),
                None,
                KEY_READ,
                &mut handle,
            )
        };
        if opened != ERROR_SUCCESS {
            return Vec::new();
        }
        let mut names = Vec::new();
        for index in 0..MAX_VALUES {
            let mut buffer = [0u16; MAX_UNITS];
            let mut units = u32::try_from(MAX_UNITS).unwrap_or(0);
            // SAFETY: `units` is the buffer's real length in UTF-16 units.
            let status = unsafe {
                RegEnumValueW(
                    handle,
                    index,
                    Some(PWSTR(buffer.as_mut_ptr())),
                    &mut units,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if status != ERROR_SUCCESS {
                break;
            }
            if let Some(name) = usize::try_from(units).ok().and_then(|n| buffer.get(..n)) {
                names.push(String::from_utf16_lossy(name));
            }
        }
        // SAFETY: closes the handle opened above.
        unsafe {
            let _ = RegCloseKey(handle);
        }
        names.sort();
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_locations_split_into_path_and_index() {
        for (value, expected) in [
            (r#""C:\App\app.exe",-3"#, Some((r"C:\App\app.exe", -3))),
            (r"C:\App\app.exe,0", Some((r"C:\App\app.exe", 0))),
            (r"C:\App\type.ico", Some((r"C:\App\type.ico", 0))),
            (r"C:\App, Inc\type.ico", Some((r"C:\App, Inc\type.ico", 0))),
            ("%1", None),
            (r#""%1""#, None),
            ("", None),
        ] {
            assert_eq!(parse_icon_location(value), expected, "{value}");
        }
    }

    /// A user's default-app choice can name an app that is gone. The type's
    /// other registrations must still supply an icon (`.epub` with Calibre).
    #[cfg(target_os = "windows")]
    #[test]
    fn a_registered_program_supplies_the_icon_the_shell_does_not() {
        use windows::Win32::System::Registry::{
            RegDeleteTreeW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ,
        };

        fn wide(text: &str) -> Vec<u16> {
            text.encode_utf16().chain([0]).collect()
        }
        fn set(key: &str, name: &str, value: &str) {
            let (key, name, value) = (wide(key), wide(name), wide(value));
            let status = unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    windows_core::PCWSTR(key.as_ptr()),
                    windows_core::PCWSTR(name.as_ptr()),
                    REG_SZ.0,
                    Some(value.as_ptr().cast()),
                    u32::try_from(value.len() * 2).unwrap(),
                )
            };
            assert!(status.is_ok(), "{status:?}");
        }
        /// Removes only the two keys this test names.
        struct Registration(String, String);
        impl Drop for Registration {
            fn drop(&mut self) {
                for key in [&self.0, &self.1] {
                    let key = wide(key);
                    unsafe {
                        let _ =
                            RegDeleteTreeW(HKEY_CURRENT_USER, windows_core::PCWSTR(key.as_ptr()));
                    }
                }
            }
        }

        let extension = format!("quickthorntest{}", std::process::id());
        let class = format!("Quickthorn.Test.{}", std::process::id());
        let keys = Registration(
            format!("Software\\Classes\\.{extension}"),
            format!("Software\\Classes\\{class}"),
        );
        set(&format!("{}\\OpenWithProgids", keys.0), &class, "");
        assert_eq!(
            icon_for_extension(&extension, IconSize::clamped(16)),
            None,
            "a class without an icon supplies none"
        );
        let system = std::env::var("SystemRoot").unwrap();
        set(
            &format!("{}\\DefaultIcon", keys.1),
            "",
            &format!("\"{system}\\System32\\shell32.dll\",3"),
        );

        for px in [16, 20, 32] {
            let (width, height, _) = icon_for_extension(&extension, IconSize::clamped(px))
                .expect("the open-with program registers an icon");
            assert_eq!((width, height), (px, px), "extracted at the size shown");
        }
    }
}
