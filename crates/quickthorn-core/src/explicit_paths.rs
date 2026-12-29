//! Native absolute-path parsing shared by explicit input and dynamic resolution.
//! This layer is lexical: it never canonicalizes or probes the target.
use std::ffi::OsStr;
use std::path::Path;

use quickthorn_api::InvalidResolvedPathCause as Cause;
use quickthorn_vfs::VPath;

pub(crate) fn native_byte_len(value: &OsStr) -> usize {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        value.as_bytes().len()
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        value.encode_wide().count() * 2
    }
}

fn native_units(value: &OsStr) -> Vec<u16> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        value
            .as_bytes()
            .iter()
            .map(|byte| u16::from(*byte))
            .collect()
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        value.encode_wide().collect()
    }
}

/// Check raw components before Path::components can erase an interior `.`.
/// An absolute fragment is allowed only at the beginning of the entire result.
pub(crate) fn validate_native_fragment(value: &OsStr, allow_root: bool) -> Result<(), Cause> {
    let units = native_units(value);
    let separator = |unit: &u16| *unit == 47 || (cfg!(windows) && *unit == 92);
    if units
        .split(separator)
        .any(|part| part == [46] || part == [46, 46])
    {
        return Err(Cause::Traversal);
    }
    let path = Path::new(value);
    if !allow_root
        && (path.has_root()
            || path
                .components()
                .any(|part| matches!(part, std::path::Component::Prefix(_))))
    {
        return Err(Cause::UnsupportedForm);
    }
    #[cfg(windows)]
    let units = {
        use std::os::windows::ffi::OsStrExt;
        let prefix_len = match path.components().next() {
            Some(std::path::Component::Prefix(prefix)) => match prefix.kind() {
                std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_) => {
                    prefix.as_os_str().encode_wide().count()
                }
                _ => return Err(Cause::UnsupportedForm),
            },
            _ => 0,
        };
        &units[prefix_len..]
    };
    if units.iter().any(|unit| *unit < 32 || *unit == 127) {
        return Err(Cause::InvalidComponent);
    }
    #[cfg(unix)]
    if units
        .windows(2)
        .any(|pair| pair[0] == 0xc2 && (0x80..=0x9f).contains(&pair[1]))
    {
        return Err(Cause::InvalidComponent);
    }
    #[cfg(windows)]
    for part in units.split(separator).filter(|part| !part.is_empty()) {
        if part.iter().any(|unit| {
            (0x80..=0x9f).contains(unit) || [60, 62, 58, 34, 124, 63, 42].contains(unit)
        }) || part.last().is_some_and(|unit| [32, 46].contains(unit))
        {
            return Err(Cause::InvalidComponent);
        }
        // Win32 device names are not ordinary destination components, even
        // with an extension. Avoid Unicode case folding of native names.
        let stem = part.split(|unit| *unit == 46).next().unwrap_or_default();
        let upper: Vec<u16> = stem
            .iter()
            .map(|unit| {
                if (97..=122).contains(unit) {
                    unit - 32
                } else {
                    *unit
                }
            })
            .collect();
        if ["CON", "PRN", "AUX", "NUL"]
            .iter()
            .any(|name| upper.iter().copied().eq(name.encode_utf16()))
            || (upper.len() == 4
                && (upper[..3] == [67, 79, 77] || upper[..3] == [76, 80, 84])
                && (49..=57).contains(&upper[3]))
        {
            return Err(Cause::InvalidComponent);
        }
    }
    Ok(())
}

pub(crate) fn parse_explicit_native_path(value: &OsStr) -> Result<VPath, Cause> {
    let path = Path::new(value);
    #[cfg(windows)]
    if let Some(std::path::Component::Prefix(prefix)) = path.components().next() {
        if !matches!(
            prefix.kind(),
            std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
        ) {
            return Err(Cause::UnsupportedForm);
        }
    }
    if !path.is_absolute() {
        return Err(Cause::NotAbsolute);
    }
    VPath::from_os_path(path).map_err(|_| Cause::UnsupportedForm)
}
