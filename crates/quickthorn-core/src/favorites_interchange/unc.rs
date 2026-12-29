//! Lexical UNC conversion only; platform refusal and saved matching belong to callers.
use super::ImportTarget;
use quickthorn_api::FavoritesImportUnsupportedReason as Reason;
use std::ffi::OsStr;

pub(super) fn is_unc_path(text: &str) -> bool {
    if let Some(verbatim) = text.strip_prefix(r"\\?\") {
        return verbatim
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"UNC\"));
    }
    text.starts_with(r"\\") || text.starts_with("//")
}

pub(super) fn is_unc_native(path: &OsStr) -> bool {
    #[cfg(windows)]
    {
        matches!(std::path::Path::new(path).components().next(),
            Some(std::path::Component::Prefix(prefix)) if matches!(prefix.kind(), std::path::Prefix::UNC(..) | std::path::Prefix::VerbatimUNC(..)))
    }
    #[cfg(not(windows))]
    {
        path.to_str().map(is_unc_path).unwrap_or_else(|| {
            path.as_encoded_bytes().starts_with(b"\\\\")
                || path.as_encoded_bytes().starts_with(b"//")
        })
    }
}

pub(super) fn parse_unc_target(text: &str) -> Result<ImportTarget, Reason> {
    let uri = if let Some(rest) = text
        .get(..7)
        .filter(|prefix| prefix.eq_ignore_ascii_case("file://"))
        .map(|_| &text[7..])
    {
        format!("smb://{rest}")
    } else {
        let text = if let Some(rest) = text.strip_prefix(r"\\?\") {
            rest.get(..4)
                .filter(|prefix| prefix.eq_ignore_ascii_case(r"UNC\"))
                .map(|_| &rest[4..])
                .ok_or(Reason::InvalidTarget)?
        } else {
            text.trim_start_matches(['/', '\\'])
        };
        let native = text.replace('\\', "/");
        let (host, path) = native.split_once('/').ok_or(Reason::InvalidTarget)?;
        // Native Unicode/space/percent/braces are literal filename bytes.
        let encoded: String = path
            .bytes()
            .map(|byte| {
                if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~')
                {
                    (byte as char).to_string()
                } else {
                    format!("%{byte:02X}")
                }
            })
            .collect();
        format!("smb://{host}/{encoded}")
    };
    super::gtk::parse_uri(&uri)
}
