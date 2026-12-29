//! Strict legacy text conversion; source formats stay in core.
pub const MAX_CODEPAGE_VALUE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LegacyTextError {
    #[error("Windows ANSI conversion is unavailable on this platform")]
    UnsupportedPlatform,
    #[error("The selected Windows code page is unavailable")]
    InvalidCodePage,
    #[error("The value cannot be decoded without replacement")]
    InvalidBytes,
}

/// None selects the system ANSI code page. There is no replacement/best-fit fallback.
pub fn decode_windows_ansi(bytes: &[u8], codepage: Option<u32>) -> Result<String, LegacyTextError> {
    #[cfg(windows)]
    {
        decode_windows(bytes, codepage)
    }
    #[cfg(not(windows))]
    {
        let _ = (bytes, codepage);
        Err(LegacyTextError::UnsupportedPlatform)
    }
}

#[cfg(windows)]
fn decode_windows(bytes: &[u8], codepage: Option<u32>) -> Result<String, LegacyTextError> {
    use windows::Win32::Foundation::{GetLastError, ERROR_INVALID_FLAGS};
    use windows::Win32::Globalization::{
        GetACP, IsValidCodePage, MultiByteToWideChar, WideCharToMultiByte, MB_ERR_INVALID_CHARS,
        MULTI_BYTE_TO_WIDE_CHAR_FLAGS,
    };
    if bytes.len() > MAX_CODEPAGE_VALUE_BYTES {
        return Err(LegacyTextError::InvalidBytes);
    }
    // SAFETY: these support questions accept scalar values, not user pointers.
    let page = codepage
        .filter(|page| *page != 0)
        .unwrap_or_else(|| unsafe { GetACP() });
    if !unsafe { IsValidCodePage(page) }.as_bool() {
        return Err(LegacyTextError::InvalidCodePage);
    }
    if bytes.is_empty() {
        return Ok(String::new());
    }
    let mut flags = MB_ERR_INVALID_CHARS;
    // SAFETY: input is bounded below i32::MAX; None requests the output length.
    let mut required = unsafe { MultiByteToWideChar(page, flags, bytes, None) };
    let mut roundtrip = false;
    // Stateful code pages reject the strict flag. Exact byte round trip is required instead.
    if required == 0 && unsafe { GetLastError() } == ERROR_INVALID_FLAGS {
        flags = MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0);
        roundtrip = true;
        // SAFETY: same bounded live input as the length request above.
        required = unsafe { MultiByteToWideChar(page, flags, bytes, None) };
    }
    let required = usize::try_from(required)
        .ok()
        .filter(|n| *n != 0 && *n <= MAX_CODEPAGE_VALUE_BYTES * 2)
        .ok_or(LegacyTextError::InvalidBytes)?;
    let mut units = vec![0u16; required];
    // SAFETY: the output owns exactly the length Windows requested; both slices stay live.
    if unsafe { MultiByteToWideChar(page, flags, bytes, Some(&mut units)) } as usize != required {
        return Err(LegacyTextError::InvalidBytes);
    }
    if roundtrip {
        // SAFETY: bounded UTF-16 and a null default-character pointer; length request only.
        let count = unsafe {
            WideCharToMultiByte(page, 0, &units, None, windows_core::PCSTR::null(), None)
        };
        if usize::try_from(count).ok() != Some(bytes.len()) {
            return Err(LegacyTextError::InvalidBytes);
        }
        let mut encoded = vec![0u8; bytes.len()];
        // SAFETY: exact requested output size, bounded input/output lengths, live buffers.
        let written = unsafe {
            WideCharToMultiByte(
                page,
                0,
                &units,
                Some(&mut encoded),
                windows_core::PCSTR::null(),
                None,
            )
        };
        if written != count || encoded != bytes {
            return Err(LegacyTextError::InvalidBytes);
        }
    }
    String::from_utf16(&units).map_err(|_| LegacyTextError::InvalidBytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn system_ansi_and_explicit_codepages_are_strict() {
        assert_eq!(
            decode_windows_ansi(b"ASCII", None).expect("system ANSI"),
            "ASCII"
        );
        assert_eq!(
            decode_windows_ansi(&[0xcf, 0xf0, 0xe8, 0xe2, 0xe5, 0xf2], Some(1251))
                .expect("Cyrillic"),
            "Привет"
        );
        assert_eq!(
            decode_windows_ansi(&[0xff], Some(65001)),
            Err(LegacyTextError::InvalidBytes)
        );
        assert_eq!(
            decode_windows_ansi(b"x", Some(u32::MAX)),
            Err(LegacyTextError::InvalidCodePage)
        );
    }
    #[cfg(not(windows))]
    #[test]
    fn legacy_conversion_is_explicitly_unavailable_elsewhere() {
        assert_eq!(
            decode_windows_ansi(b"x", None),
            Err(LegacyTextError::UnsupportedPlatform)
        );
    }
}
