//! One clipboard lock and one EmptyClipboard for every complete offer.
pub const CAN_CLEAR: bool = true;

use super::*;
use clipboard_win::{formats, raw, Clipboard};
use std::sync::Mutex;
static OWNED: Mutex<Option<(u64, String)>> = Mutex::new(None);
fn format(name: &str) -> Result<u32> {
    raw::register_format(name)
        .map(|n| n.get())
        .ok_or_else(|| "Cannot register native clipboard format".into())
}
fn epoch() -> u64 {
    raw::seq_num().map_or(0, |n| n.get() as u64)
}
pub fn identity() -> (u64, Option<String>) {
    let epoch = epoch();
    (
        epoch,
        OWNED
            .lock()
            .ok()
            .and_then(|o| o.as_ref().filter(|o| o.0 == epoch).map(|o| o.1.clone())),
    )
}
pub fn write(payload: Write) -> Result<Publication> {
    let payload = payload.validate()?;
    let mut formats = match payload {
        Write::Files(files) => vec![
            (formats::CF_HDROP, encode_dropfiles(&files.paths)?),
            (
                format("Preferred DropEffect")?,
                (if files.cut { 2u32 } else { 1u32 }).to_le_bytes().to_vec(),
            ),
        ],
        Write::Text(text) => {
            if text
                .encode_utf16()
                .count()
                .saturating_mul(2)
                .saturating_add(2)
                > MAX_BYTES
            {
                return Err("Encoded clipboard text is too large".into());
            }
            vec![(
                formats::CF_UNICODETEXT,
                text.encode_utf16()
                    .chain(std::iter::once(0))
                    .flat_map(u16::to_le_bytes)
                    .collect(),
            )]
        }
    };
    let token = format!(
        "quickthorn:{}:{}",
        std::process::id(),
        rand::random::<u64>()
    );
    formats.push((format(PRIVATE_TARGET)?, token.as_bytes().to_vec()));
    if formats.iter().map(|f| f.1.len()).sum::<usize>() > MAX_BYTES {
        return Err("Encoded clipboard data is too large; choose a smaller batch".into());
    }
    let _lock = Clipboard::new().map_err(|e| format!("Clipboard is busy; try again ({e})"))?;
    raw::empty().map_err(|e| e.to_string())?;
    for (format, data) in formats {
        if let Err(error) = raw::set_without_clear(format, &data) {
            let _ = raw::empty();
            return Err(error.to_string());
        }
    }
    let epoch = epoch();
    *OWNED
        .lock()
        .map_err(|_| "Clipboard ownership is unavailable")? = Some((epoch, token.clone()));
    Ok(Publication { epoch, token })
}
fn data(format: u32) -> Result<Vec<u8>> {
    let size = raw::size(format)
        .ok_or("The clipboard contains no native file list")?
        .get();
    if size > MAX_BYTES {
        return Err("Clipboard data is too large; choose a smaller batch".into());
    }
    let mut bytes = vec![0; size];
    raw::get(format, &mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes)
}
pub fn read(callback: ReadCallback) {
    callback((|| {
        let _lock = Clipboard::new().map_err(|e| format!("Clipboard is busy; try again ({e})"))?;
        let (epoch, owned) = identity();
        let paths = decode_dropfiles(&data(formats::CF_HDROP)?)?;
        let effect = format("Preferred DropEffect")?;
        let cut = if raw::is_format_avail(effect) {
            decode_drop_effect(&data(effect)?)?
        } else {
            false
        };
        Ok(NativeRead {
            files: Files::new(paths, cut)?,
            epoch,
            owned,
        })
    })());
}
pub fn clear(expected: u64, token: &str) -> Result<bool> {
    let _lock = Clipboard::new().map_err(|e| e.to_string())?;
    if identity() != (expected, Some(token.to_owned())) {
        return Ok(false);
    }
    raw::empty().map_err(|e| e.to_string())?;
    Ok(true)
}

pub fn run<T>(work: impl FnOnce() -> T) -> T {
    work()
}
