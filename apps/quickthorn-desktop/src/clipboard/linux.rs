//! GTK clipboard objects never leave the GTK main thread.
pub const CAN_CLEAR: bool = true;

use gtk::{gdk, prelude::*};
use quickthorn_platform::clipboard::{
    decode_uris, encode_uris, NativeRead, Publication, ReadCallback, Result, Write, MAX_BYTES,
    PRIVATE_TARGET,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

struct Native {
    clipboard: gtk::Clipboard,
    epoch: Rc<Cell<u64>>,
    owned: Rc<RefCell<Option<String>>>,
    serial: Cell<u64>,
}
thread_local! { static NATIVE: Native = Native::new(); }
impl Native {
    fn new() -> Self {
        let clipboard = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD);
        let epoch = Rc::new(Cell::new(1u64));
        let changed = epoch.clone();
        let owned: Rc<RefCell<Option<String>>> = Rc::default();
        let current = owned.clone();
        clipboard.connect_local("owner-change", false, move |_| {
            // GTK may deliver our own owner-change after write returns. The
            // data closure owns the token until GTK relinquishes the selection.
            if current.borrow().is_none() {
                changed.set(changed.get().wrapping_add(1));
            }
            None
        });
        Self {
            clipboard,
            epoch,
            owned,
            serial: Cell::new(0),
        }
    }
}
struct Ownership {
    token: String,
    current: Rc<RefCell<Option<String>>>,
    epoch: Rc<Cell<u64>>,
}
impl Drop for Ownership {
    fn drop(&mut self) {
        let mut current = self.current.borrow_mut();
        if current.as_deref() == Some(&self.token) {
            *current = None;
            self.epoch.set(self.epoch.get().wrapping_add(1));
        }
    }
}
pub fn identity() -> (u64, Option<String>) {
    NATIVE.with(|n| (n.epoch.get(), n.owned.borrow().clone()))
}
/// `skip_history` asks clipboard managers not to keep this copy.
pub fn write(payload: Write, skip_history: bool) -> Result<Publication> {
    let payload = payload.validate()?;
    NATIVE.with(|n| {
        n.serial.set(n.serial.get().wrapping_add(1));
        let token = format!("quickthorn:{}:{}", std::process::id(), n.serial.get());
        let mut formats: Vec<(&str, Vec<u8>)> = match payload {
            Write::Files(files) => {
                let uris = encode_uris(&files)?;
                let gnome = format!(
                    "{}\n{}",
                    if files.cut { "cut" } else { "copy" },
                    uris.replace("\r\n", "\n")
                );
                vec![
                    ("text/uri-list", uris.into_bytes()),
                    ("x-special/gnome-copied-files", gnome.into_bytes()),
                    (
                        "application/x-kde-cutselection",
                        vec![if files.cut { b'1' } else { b'0' }],
                    ),
                ]
            }
            Write::Text(text) => vec![
                ("UTF8_STRING", text.as_bytes().to_vec()),
                ("text/plain;charset=utf-8", text.into_bytes()),
            ],
        };
        formats.push((PRIVATE_TARGET, token.as_bytes().to_vec()));
        if skip_history {
            formats.push(("x-kde-passwordManagerHint", b"secret".to_vec()));
        }
        if formats.iter().map(|(_, data)| data.len()).sum::<usize>() > MAX_BYTES {
            return Err("Encoded clipboard data is too large; choose a smaller batch".into());
        }
        let entries: Vec<_> = formats
            .iter()
            .enumerate()
            .map(|(i, (target, _))| {
                gtk::TargetEntry::new(target, gtk::TargetFlags::empty(), i as u32)
            })
            .collect();
        let ownership = Ownership {
            token: token.clone(),
            current: n.owned.clone(),
            epoch: n.epoch.clone(),
        };
        if !n
            .clipboard
            .set_with_data(&entries, move |_, selection, info| {
                let _keep_ownership = &ownership;
                if let Some((target, bytes)) = formats.get(info as usize) {
                    selection.set(&gdk::Atom::intern(target), 8, bytes);
                }
            })
        {
            return Err("The system refused clipboard ownership; try Copy again".into());
        }
        *n.owned.borrow_mut() = Some(token.clone());
        n.epoch.set(n.epoch.get().wrapping_add(1));
        Ok(Publication {
            epoch: n.epoch.get(),
            token,
        })
    })
}
pub fn clear(epoch: u64, token: &str) -> Result<bool> {
    NATIVE.with(|n| {
        if n.epoch.get() != epoch || n.owned.borrow().as_deref() != Some(token) {
            return Ok(false);
        }
        n.clipboard.clear();
        Ok(true)
    })
}
/// Clear this app's own copy once its time is up.
pub fn clear_expired(epoch: u64, token: &str) -> Result<bool> {
    clear(epoch, token)
}
/// Empty the clipboard, whichever application filled it.
pub fn clear_any() -> Result<()> {
    NATIVE.with(|n| {
        // GTK only releases a clipboard this app owns, so take it over first.
        let entry = gtk::TargetEntry::new(PRIVATE_TARGET, gtk::TargetFlags::empty(), 0);
        if !n.clipboard.set_with_data(&[entry], |_, _, _| {}) {
            return Err("The system refused to clear the clipboard; try again".into());
        }
        n.clipboard.clear();
        Ok(())
    })
}
fn bytes(data: &gtk::SelectionData) -> Result<Option<Vec<u8>>> {
    if data.length() < 0 {
        return Ok(None);
    }
    if data.length() as usize > MAX_BYTES {
        return Err("Clipboard data is too large; choose a smaller batch".into());
    }
    if data.format() != 8 {
        return Err("Clipboard file list has an unsupported encoding".into());
    }
    Ok(Some(data.data()))
}
fn complete(
    callback: ReadCallback,
    epoch: u64,
    owned: Option<String>,
    files: Result<quickthorn_platform::clipboard::Files>,
) {
    if identity() != (epoch, owned.clone()) {
        callback(Err("Clipboard changed while reading; Paste again".into()));
    } else {
        callback(files.map(|files| NativeRead {
            files,
            epoch,
            owned,
        }));
    }
}
pub fn read(callback: ReadCallback) {
    let (epoch, owned) = identity();
    NATIVE.with(|n| {
        n.clipboard.request_contents(
            &gdk::Atom::intern("x-special/gnome-copied-files"),
            move |clipboard, data| match bytes(data) {
                Err(error) => complete(callback, epoch, owned, Err(error)),
                Ok(Some(data)) => {
                    let parsed = (|| {
                        let newline = data
                            .iter()
                            .position(|b| *b == b'\n')
                            .ok_or("Malformed GNOME clipboard file list")?;
                        let cut = match &data[..newline] {
                            b"cut" => true,
                            b"copy" => false,
                            _ => return Err("Malformed GNOME clipboard intent".into()),
                        };
                        decode_uris(&data[newline + 1..], cut)
                    })();
                    complete(callback, epoch, owned, parsed);
                }
                Ok(None) => clipboard.request_contents(
                    &gdk::Atom::intern("text/uri-list"),
                    move |clipboard, data| match bytes(data)
                        .and_then(|data| {
                            data.ok_or_else(|| "The clipboard contains no native file list".into())
                        })
                        .and_then(|data| decode_uris(&data, false))
                    {
                        Err(error) => complete(callback, epoch, owned, Err(error)),
                        Ok(mut files) => clipboard.request_contents(
                            &gdk::Atom::intern("application/x-kde-cutselection"),
                            move |_, data| {
                                let intent = match bytes(data) {
                                    Ok(None) => Ok(false),
                                    Ok(Some(data)) if data == b"0" => Ok(false),
                                    Ok(Some(data)) if data == b"1" => Ok(true),
                                    Ok(Some(_)) => Err("Malformed KDE clipboard intent".into()),
                                    Err(error) => Err(error),
                                };
                                complete(
                                    callback,
                                    epoch,
                                    owned,
                                    intent.map(|cut| {
                                        files.cut = cut;
                                        files
                                    }),
                                );
                            },
                        ),
                    },
                ),
            },
        )
    });
}
