//! GTK's line format; URI parsing is lexical and never opens a destination.
use std::{ffi::OsString, sync::Arc};

use quickthorn_api::{
    ConnectionKind, FavoritesImportBound, FavoritesImportSource, FavoritesImportStatus,
    FavoritesImportSyntaxProblem, FavoritesImportUnsupportedReason as Reason,
    FavoritesInterchangeError, FAVORITES_IMPORT_MAX_CANDIDATES,
};

use super::{
    check_line_bounds, sanitize_label, ImportConnectionDescriptor, ImportTarget,
    ParsedFavoriteEntry, ParsedFavoritesSource, SafeImportText, MAX_FOREIGN_SOURCE_BYTES,
};

/// Parse bounded GTK bookmarks, preserving source-line identity and native file bytes.
pub fn parse_gtk_bookmarks(
    bytes: &[u8],
) -> Result<ParsedFavoritesSource, FavoritesInterchangeError> {
    if bytes.len() as u64 > MAX_FOREIGN_SOURCE_BYTES {
        return Err(limit(
            FavoritesImportBound::SourceBytes,
            MAX_FOREIGN_SOURCE_BYTES,
        ));
    }
    check_line_bounds(bytes)?;
    let text = std::str::from_utf8(bytes).map_err(|_| FavoritesInterchangeError::Syntax {
        source: FavoritesImportSource::Gtk,
        problem: FavoritesImportSyntaxProblem::InvalidUtf8,
    })?;
    let mut parsed = ParsedFavoritesSource {
        source: FavoritesImportSource::Gtk,
        groups: Vec::new(),
        entries: Vec::new(),
        reports: Vec::new(),
    };
    for (position, line) in text.lines().enumerate() {
        if line.is_empty() {
            continue;
        }
        if parsed.entries.len() == FAVORITES_IMPORT_MAX_CANDIDATES {
            return Err(limit(
                FavoritesImportBound::Candidates,
                FAVORITES_IMPORT_MAX_CANDIDATES as u64,
            ));
        }
        let (uri, label) = line.split_once(' ').unwrap_or((line, ""));
        let credentials = SafeImportText::new(uri).had_credentials();
        let result = if credentials {
            Err(Reason::Credentials)
        } else {
            parse_uri(uri)
        };
        // A password may also be repeated in a label or final path component.
        // Drop the entire row's source text when its URI contains credentials.
        let credential_label = SafeImportText::new(label).had_credentials();
        let fallback = if credentials {
            "Imported folder".into()
        } else {
            fallback_label(uri)
        };
        let (mut label, notes) = sanitize_label(label, &fallback, &[]);
        if credentials {
            label = "Imported folder".into();
        } else if credential_label {
            label = "[credentials removed]".into();
        }
        let (primary, status, reason) = match result {
            Ok(target) => (Some(target), None, None),
            Err(reason) => (None, Some(FavoritesImportStatus::Unsupported), Some(reason)),
        };
        parsed.entries.push(ParsedFavoriteEntry {
            id: format!("line{}", position + 1),
            label,
            menus: Arc::from([]),
            primary,
            secondary: None,
            alias: None,
            quick_key: None,
            accelerators: Vec::new(),
            notes,
            status,
            reason,
        });
    }
    Ok(parsed)
}

fn limit(bound: FavoritesImportBound, limit: u64) -> FavoritesInterchangeError {
    FavoritesInterchangeError::LimitExceeded { bound, limit }
}

fn fallback_label(uri: &str) -> String {
    uri.trim_end_matches('/')
        .rsplit('/')
        .next()
        .and_then(|part| percent_decode(part).ok())
        .and_then(|part| String::from_utf8(part).ok())
        .filter(|part| !part.is_empty())
        .unwrap_or_else(|| "Imported folder".into())
}

pub(super) fn parse_uri(uri: &str) -> Result<ImportTarget, Reason> {
    let (scheme, rest) = uri.split_once(':').ok_or(Reason::InvalidTarget)?;
    let scheme = scheme.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "file" | "sftp" | "smb") {
        return Err(Reason::UnsupportedScheme);
    }
    // RFC 3986 component boundaries are recognized before percent decoding.
    // Query/fragment, malformed escapes, raw non-ASCII and backslashes fail closed.
    if uri.contains(['?', '#', '\\'])
        || !uri.is_ascii()
        || uri.bytes().any(|b| b.is_ascii_control())
    {
        return Err(Reason::InvalidTarget);
    }
    let rest = rest.strip_prefix("//").ok_or(Reason::InvalidTarget)?;
    let (authority, path) = rest
        .find('/')
        .map_or((rest, ""), |split| rest.split_at(split));
    if scheme == "file" {
        let (host, port) = if authority.is_empty() {
            (String::new(), None)
        } else {
            host(authority)?
        };
        // file-auth has no userinfo or port (RFC 8089 section 2).
        if authority.contains('@') || port.is_some() {
            return Err(Reason::InvalidTarget);
        }
        let components = path_components(path, true)?;
        if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
            if components.is_empty() || components.iter().any(|part| part.contains(&b'\\')) {
                return Err(Reason::InvalidTarget);
            }
            // Shared classification owns UNC policy. Keep the validated URI,
            // including percent-encoded native bytes, until that decision.
            return Ok(ImportTarget::Text(SafeImportText::new(uri)));
        }
        local_target(components)
    } else {
        remote_target(&scheme, authority, path)
    }
}

fn remote_target(scheme: &str, authority: &str, path: &str) -> Result<ImportTarget, Reason> {
    let (user, address) = match authority.split_once('@') {
        Some((user, address)) => {
            // SFTP connection parameters require trust semantics this importer
            // does not implement; never silently treat them as a username.
            if user.is_empty() || user.contains(';') || address.contains('@') {
                return Err(Reason::InvalidTarget);
            }
            let user = decoded_text(user)?;
            if user.contains([':', '@', '/', '\\']) {
                return Err(Reason::InvalidTarget);
            }
            (user, address)
        }
        None => (String::new(), authority),
    };
    let (host, port) = host(address)?;
    let kind = if scheme == "sftp" {
        ConnectionKind::Sftp
    } else {
        ConnectionKind::Smb
    };
    let components = if path.is_empty() {
        Vec::new()
    } else {
        path_components(path, false)?
    };
    let mut components = components
        .into_iter()
        .map(|part| {
            let value = String::from_utf8(part).map_err(|_| Reason::InvalidTarget)?;
            if value.contains('\\') || value.chars().any(char::is_control) {
                return Err(Reason::InvalidTarget);
            }
            Ok(value)
        })
        .collect::<Result<Vec<_>, _>>()?;
    if scheme == "sftp"
        && (components.first().is_some_and(|part| part == "~") || path.contains(';'))
    {
        // Home-relative and transfer-parameter forms cannot be represented by
        // Quickthorn's literal provider-relative target without changing meaning.
        return Err(Reason::InvalidTarget);
    }
    let share = if scheme == "smb" {
        if components.is_empty() {
            return Err(Reason::InvalidTarget);
        }
        Some(components.remove(0))
    } else {
        None
    };
    Ok(ImportTarget::Remote {
        descriptor: Box::new(ImportConnectionDescriptor {
            kind,
            host,
            port: port.unwrap_or(if scheme == "sftp" { 22 } else { 445 }),
            user,
            share,
            nickname: None,
        }),
        relative_path: components.join("/"),
        template: None,
        view: None,
    })
}

fn host(authority: &str) -> Result<(String, Option<u16>), Reason> {
    let (name, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (name, suffix) = rest.split_once(']').ok_or(Reason::InvalidTarget)?;
        name.parse::<std::net::Ipv6Addr>()
            .map_err(|_| Reason::InvalidTarget)?;
        (
            name.to_owned(),
            if suffix.is_empty() {
                None
            } else {
                Some(suffix.strip_prefix(':').ok_or(Reason::InvalidTarget)?)
            },
        )
    } else {
        let (name, port) = authority
            .split_once(':')
            .map_or((authority, None), |(name, port)| (name, Some(port)));
        let name = decoded_text(name)?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return Err(Reason::InvalidTarget);
        }
        (name, port)
    };
    let port = port
        .map(|port| {
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Reason::InvalidTarget);
            }
            port.parse::<u16>()
                .ok()
                .filter(|port| *port != 0)
                .ok_or(Reason::InvalidTarget)
        })
        .transpose()?;
    Ok((name, port))
}

fn path_components(path: &str, local: bool) -> Result<Vec<Vec<u8>>, Reason> {
    if path.starts_with("//") {
        return Err(Reason::InvalidTarget);
    }
    let path = path.strip_prefix('/').ok_or(Reason::InvalidTarget)?;
    let path = path.strip_suffix('/').unwrap_or(path);
    if path.is_empty() {
        return Ok(Vec::new());
    }
    path.split('/')
        .map(|part| {
            if !part
                .bytes()
                .all(|b| unreserved(b) || sub_delimiter(b) || matches!(b, b'%' | b':' | b'@'))
            {
                return Err(Reason::InvalidTarget);
            }
            let part = percent_decode(part)?;
            if part.is_empty()
                || part == b"."
                || part == b".."
                || part.iter().any(|b| {
                    b.is_ascii_control() || *b == b'/' || ((!local || cfg!(windows)) && *b == b'\\')
                })
            {
                return Err(Reason::InvalidTarget);
            }
            Ok(part)
        })
        .collect()
}

fn decoded_text(value: &str) -> Result<String, Reason> {
    if !value
        .bytes()
        .all(|b| unreserved(b) || sub_delimiter(b) || b == b'%')
    {
        return Err(Reason::InvalidTarget);
    }
    let text = String::from_utf8(percent_decode(value)?).map_err(|_| Reason::InvalidTarget)?;
    if text.chars().any(char::is_control) {
        return Err(Reason::InvalidTarget);
    }
    Ok(text)
}

fn unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
}

fn sub_delimiter(byte: u8) -> bool {
    matches!(
        byte,
        b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'='
    )
}

fn percent_decode(value: &str) -> Result<Vec<u8>, Reason> {
    let mut decoded = Vec::with_capacity(value.len());
    let mut bytes = value.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = bytes
                .next()
                .and_then(|b| (b as char).to_digit(16))
                .ok_or(Reason::InvalidTarget)?;
            let low = bytes
                .next()
                .and_then(|b| (b as char).to_digit(16))
                .ok_or(Reason::InvalidTarget)?;
            decoded.push((high * 16 + low) as u8);
        } else {
            decoded.push(byte);
        }
    }
    Ok(decoded)
}

fn local_target(components: Vec<Vec<u8>>) -> Result<ImportTarget, Reason> {
    let drive = components
        .first()
        .is_some_and(|part| part.len() == 2 && part[0].is_ascii_alphabetic() && part[1] == b':');
    if drive != cfg!(windows) {
        return Err(Reason::ForeignPlatform);
    }
    let mut bytes = vec![b'/'];
    for (position, part) in components.iter().enumerate() {
        if position != 0 {
            bytes.push(b'/');
        }
        bytes.extend(part);
    }
    #[cfg(unix)]
    let native = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(bytes)
    };
    #[cfg(windows)]
    let native = {
        // File URI octets are UTF-8 on Windows; invalid octets have no known
        // UTF-16 identity and must never become replacement characters.
        let mut text = String::from_utf8(bytes).map_err(|_| Reason::Encoding)?;
        if components.len() == 1 {
            text.push('/');
        }
        OsString::from(&text[1..])
    };
    crate::explicit_paths::validate_native_fragment(&native, true)
        .map_err(|_| Reason::InvalidTarget)?;
    let path = crate::explicit_paths::parse_explicit_native_path(&native)
        .map_err(|_| Reason::InvalidTarget)?;
    Ok(ImportTarget::Typed(
        crate::favorite_local_target(&path).into(),
    ))
}
