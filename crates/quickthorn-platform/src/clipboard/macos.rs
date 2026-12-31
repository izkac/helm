//! AppKit file URLs; Cut is private Quickthorn intent, not a claimed Finder protocol.
pub const CAN_CLEAR: bool = false;

use super::*;
use std::sync::Mutex;
static OWNED: Mutex<Option<(u64, String)>> = Mutex::new(None);
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardWriting};
use objc2_foundation::{NSArray, NSString, NSURL};
fn board() -> objc2::rc::Retained<NSPasteboard> {
    NSPasteboard::generalPasteboard()
}
pub fn identity() -> (u64, Option<String>) {
    let epoch = board().changeCount() as u64;
    let token = OWNED.lock().ok().and_then(|owned| {
        owned
            .as_ref()
            .filter(|(written, _)| *written == epoch)
            .map(|(_, token)| token.clone())
    });
    (epoch, token)
}
fn exact_string(text: &NSString) -> Result<String> {
    if text.length() > MAX_BYTES {
        return Err("Clipboard data is too large; choose a smaller batch".into());
    }
    let value = text.to_string();
    if value.len() > MAX_BYTES || !text.isEqualToString(&NSString::from_str(&value)) {
        return Err("Clipboard text is oversized or cannot be represented exactly".into());
    }
    Ok(value)
}
/// `skip_history` asks clipboard managers not to keep this copy
/// (the nspasteboard.org convention; macOS itself has no such mark).
pub fn write(payload: Write, skip_history: bool) -> Result<Publication> {
    let payload = payload.validate()?;
    let token = format!(
        "quickthorn:{}:{}",
        std::process::id(),
        rand::random::<u64>()
    );
    let pasteboard = board();
    let cut = matches!(&payload,Write::Files(files) if files.cut);
    // Build every item and its private marker before publishing. Adding the
    // marker after writeObjects would race a replacement clipboard owner.
    let mut items = Vec::new();
    let mut bytes = token.len() + 16;
    match payload {
        Write::Files(files) => {
            for path in &files.paths {
                let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(path), false);
                let encoded = url.absoluteString().ok_or("Cannot encode file URL")?;
                bytes += exact_string(&encoded)?.len();
                if bytes > MAX_BYTES {
                    return Err(
                        "Encoded clipboard data is too large; choose a smaller batch".into(),
                    );
                }
                let item = NSPasteboardItem::new();
                if !item.setString_forType(&encoded, &NSString::from_str("public.file-url")) {
                    return Err("Cannot prepare native file URL".into());
                }
                items.push(item);
            }
        }
        Write::Text(text) => {
            let item = NSPasteboardItem::new();
            if !item.setString_forType(
                &NSString::from_str(&text),
                &NSString::from_str("public.utf8-plain-text"),
            ) {
                return Err("Cannot prepare clipboard text".into());
            }
            items.push(item);
        }
    }
    let marker = format!("{}:{token}", if cut { "cut" } else { "copy" });
    let first = items.first().ok_or("No clipboard data")?;
    if !first.setString_forType(
        &NSString::from_str(&marker),
        &NSString::from_str(PRIVATE_TARGET),
    ) {
        return Err("Cannot prepare clipboard ownership marker".into());
    }
    if skip_history
        && !first.setString_forType(
            &NSString::from_str(""),
            &NSString::from_str("org.nspasteboard.ConcealedType"),
        )
    {
        return Err("Cannot mark the copy as private".into());
    }
    let objects: Vec<&ProtocolObject<dyn NSPasteboardWriting>> = items
        .iter()
        .map(|item| ProtocolObject::from_ref(&**item))
        .collect();
    pasteboard.clearContents();
    if !pasteboard.writeObjects(&NSArray::from_slice(&objects)) {
        return Err("The system refused clipboard publication".into());
    }
    let before = pasteboard.changeCount() as u64;
    let observed = pasteboard
        .stringForType(&NSString::from_str(PRIVATE_TARGET))
        .map(|value| exact_string(&value))
        .transpose()?;
    let after = pasteboard.changeCount() as u64;
    let publication = Publication::verified(&marker, before, observed.as_deref(), after)?;
    *OWNED
        .lock()
        .map_err(|_| "Clipboard ownership is unavailable")? =
        Some((publication.epoch, publication.token.clone()));
    Ok(publication)
}
pub fn read(callback: ReadCallback) {
    callback((|| {
        let pasteboard = board();
        let (epoch, owned) = identity();
        let items = pasteboard
            .pasteboardItems()
            .ok_or("The clipboard contains no file URLs")?;
        if items.count() > MAX_FILES {
            return Err("Too many clipboard files; choose a smaller batch".into());
        }
        let mut paths = Vec::new();
        let mut bytes = 0;
        for index in 0..items.count() {
            let item = items.objectAtIndex(index);
            let text = item
                .stringForType(&NSString::from_str("public.file-url"))
                .ok_or("Clipboard contains a non-file item")?;
            let encoded = exact_string(&text)?;
            validate_file_uri(&encoded)?;
            bytes += encoded.len();
            if bytes > MAX_BYTES {
                return Err("Clipboard data is too large; choose a smaller batch".into());
            }
            let url = NSURL::URLWithString(&text).ok_or("Malformed clipboard URL")?;
            if !url.isFileURL()
                || url.query().is_some()
                || url.fragment().is_some()
                || url
                    .host()
                    .is_some_and(|host| !host.is_empty() && host.to_string() != "localhost")
            {
                return Err("Clipboard contains a non-local file URL".into());
            }
            let path = url.path().ok_or("Clipboard URL has no OS path")?;
            paths.push(exact_string(&path)?);
        }
        let marker = pasteboard
            .stringForType(&NSString::from_str(PRIVATE_TARGET))
            .map(|s| exact_string(&s))
            .transpose()?;
        let cut = marker.is_some_and(|m| m.starts_with("cut:"));
        if pasteboard.changeCount() as u64 != epoch {
            return Err("Clipboard changed while reading; Paste again".into());
        }
        Ok(NativeRead {
            files: Files::new(paths, cut)?,
            epoch,
            owned,
        })
    })());
}
pub fn clear(_epoch: u64, _token: &str) -> Result<bool> {
    // Checking changeCount then clearContents can erase another application's
    // intervening offer. Retain the consumed payload instead of risking that.
    Ok(false)
}
/// Clear this app's own copy once its time is up.
///
/// AppKit has no lock, so a copy made by another application between the check
/// and the clear would be lost. The user asked for copies not to linger, so
/// here that instant is accepted; [`clear`] keeps refusing it for housekeeping
/// nobody asked for (ADR-0226).
pub fn clear_expired(epoch: u64, token: &str) -> Result<bool> {
    if identity() != (epoch, Some(token.to_owned())) {
        return Ok(false);
    }
    board().clearContents();
    Ok(true)
}
/// Empty the clipboard, whichever application filled it.
pub fn clear_any() -> Result<()> {
    board().clearContents();
    Ok(())
}

/// Construct and release AppKit pasteboard objects on this worker only.
pub fn run<T>(work: impl FnOnce() -> T) -> T {
    objc2::rc::autoreleasepool(|_| work())
}
