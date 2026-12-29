use objc2::{
    runtime::{AnyClass, AnyObject, Bool, ClassBuilder, ProtocolObject, Sel},
    sel,
};
use objc2_app_kit::{NSDragOperation, NSDraggingInfo, NSEvent, NSEventModifierFlags, NSView};
use objc2_foundation::{NSArray, NSString, NSURL};
use quickthorn_platform::clipboard::{validate_file_uri, Files, MAX_BYTES, MAX_FILES};
use std::{cell::RefCell, sync::Arc};
use tauri::WebviewWindow;
type Receiver = Arc<
    dyn Fn(&str, f64, f64, Option<Result<Vec<String>, String>>, bool, bool, bool) + Send + Sync,
>;
thread_local! { static RECEIVER: RefCell<Option<Receiver>> = const {RefCell::new(None)}; }
// drag 2.1.1 keeps its source/session private. This adapter is the only caller
// and portable.rs admits one native source. Pin the actual Cocoa class, then
// remember its object identity for that session. A crate class change refuses
// retained/internal-Move authority instead of trusting paths or window flags.
// https://github.com/crabnebula-dev/drag-rs/blob/drag-v2.1.1/crates/drag/src/platform_impl/macos/mod.rs
thread_local! { static SOURCE: RefCell<Option<Option<usize>>> = const {RefCell::new(None)}; }
fn own_source(info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
    let Some(source) = info.draggingSource() else {
        return false;
    };
    if source.class().name() != c"DragRsSource" {
        return false;
    }
    let pointer = &*source as *const AnyObject as usize;
    SOURCE.with(|source| {
        let mut source = source.borrow_mut();
        source
            .as_mut()
            .is_some_and(|observed| *observed.get_or_insert(pointer) == pointer)
    })
}
pub(super) fn modifiers() -> (bool, bool) {
    let flags = NSEvent::modifierFlags_class();
    (
        flags.contains(NSEventModifierFlags::Shift),
        flags.contains(NSEventModifierFlags::Control),
    )
}
pub(super) fn start(
    window: &WebviewWindow,
    paths: &[String],
    finished: impl Fn() + Send + 'static,
) -> Result<(), String> {
    if NSEvent::pressedMouseButtons() & 1 == 0 {
        return Err("The pointer was released before the drag started; drag again".into());
    }
    SOURCE.with(|source| *source.borrow_mut() = Some(None));
    let result = drag::start_drag(
        window,
        drag::DragItem::Files(paths.iter().map(std::path::PathBuf::from).collect()),
        drag::Image::Raw(include_bytes!("../../icons/32x32.png").to_vec()),
        move |_, _| {
            SOURCE.with(|source| *source.borrow_mut() = None);
            finished();
        },
        drag::Options {
            mode: drag::DragMode::Copy,
            ..drag::Options::default()
        },
    )
    .map_err(|error| error.to_string());
    if result.is_err() {
        SOURCE.with(|source| *source.borrow_mut() = None);
    }
    result
}

fn exact(text: &NSString) -> Result<String, String> {
    if text.length() > MAX_BYTES {
        return Err("The dropped file URL is too large".into());
    }
    let value = text.to_string();
    if value.len() > MAX_BYTES || !text.isEqualToString(&NSString::from_str(&value)) {
        return Err("A dropped filename cannot be represented exactly".into());
    }
    Ok(value)
}
fn read_files(info: &ProtocolObject<dyn NSDraggingInfo>) -> Result<Vec<String>, String> {
    let board = info.draggingPasteboard();
    read_board(&board)
}
fn read_board(board: &objc2_app_kit::NSPasteboard) -> Result<Vec<String>, String> {
    let epoch = board.changeCount();
    let items = board
        .pasteboardItems()
        .ok_or("The native drop contains no file URLs")?;
    if items.count() > MAX_FILES {
        return Err("Too many dropped files; choose a smaller batch".into());
    }
    let mut paths = Vec::new();
    let mut bytes = 0usize;
    for index in 0..items.count() {
        let item = items.objectAtIndex(index);
        let text = item
            .stringForType(&NSString::from_str("public.file-url"))
            .ok_or("The drop contains an unsupported non-file item")?;
        let encoded = exact(&text)?;
        bytes = bytes.saturating_add(encoded.len());
        if bytes > MAX_BYTES {
            return Err("The dropped file list is too large; choose a smaller batch".into());
        }
        validate_file_uri(&encoded)?;
        let url =
            NSURL::URLWithString(&text).ok_or("The native drop contains an invalid file URL")?;
        if !url.isFileURL() {
            return Err("Copy remote files locally before dropping them here".into());
        }
        let native_path = url.path().ok_or("The file URL has no OS path")?;
        let path = exact(&native_path)?;
        paths.push(path);
    }
    if board.changeCount() != epoch {
        return Err("The native file offer changed; drag again".into());
    }
    Ok(Files::new(paths, false)?.paths)
}
fn publish(
    view: &AnyObject,
    info: &ProtocolObject<dyn NSDraggingInfo>,
    kind: &str,
    paths: Option<Result<Vec<String>, String>>,
) {
    // The subclass adds no fields; this object is still the same native NSView.
    let view = unsafe { &*(view as *const AnyObject as *const NSView) };
    let position = view.convertPoint_fromView(info.draggingLocation(), None);
    let y = if view.isFlipped() {
        position.y
    } else {
        view.bounds().size.height - position.y
    };
    let (shift, ctrl) = modifiers();
    let receiver = RECEIVER.with(|receiver| receiver.borrow().clone());
    if let Some(receiver) = receiver {
        receiver(kind, position.x, y, paths, shift, ctrl, own_source(info));
    }
}
unsafe extern "C" fn entered(
    view: &AnyObject,
    _: Sel,
    info: &ProtocolObject<dyn NSDraggingInfo>,
) -> NSDragOperation {
    let board = info.draggingPasteboard();
    if board
        .availableTypeFromArray(&NSArray::from_slice(&[&*NSString::from_str(
            "public.file-url",
        )]))
        .is_none()
        || !info
            .draggingSourceOperationMask()
            .contains(NSDragOperation::Copy)
    {
        return NSDragOperation::None;
    }
    publish(view, info, "over", None);
    NSDragOperation::Copy
}
unsafe extern "C" fn dropped(
    view: &AnyObject,
    _: Sel,
    info: &ProtocolObject<dyn NSDraggingInfo>,
) -> Bool {
    let files = read_files(info);
    let accepted = files.is_ok();
    publish(view, info, "drop", Some(files));
    Bool::new(accepted)
}
unsafe extern "C" fn exited(view: &AnyObject, _: Sel, info: &ProtocolObject<dyn NSDraggingInfo>) {
    publish(view, info, "leave", None);
}
unsafe extern "C" fn prepare(
    _: &AnyObject,
    _: Sel,
    _: &ProtocolObject<dyn NSDraggingInfo>,
) -> Bool {
    Bool::YES
}
unsafe extern "C" fn conclude(_: &AnyObject, _: Sel, _: &ProtocolObject<dyn NSDraggingInfo>) {}
pub(super) fn install(window: WebviewWindow, receiver: Receiver) -> Result<(), String> {
    window
        .with_webview(move |webview| {
            let view = unsafe { &*(webview.inner() as *const AnyObject) };
            // A zero-ivar subclass changes only drag destination dispatch. Widget
            // layout, input, ownership and destruction keep their original class.
            let class = AnyClass::get(c"QuickthornNativeFileDropView").or_else(|| {
                let mut class = ClassBuilder::new(c"QuickthornNativeFileDropView", view.class())?;
                unsafe {
                    class.add_method(
                        sel!(draggingEntered:),
                        entered as unsafe extern "C" fn(_, _, _) -> _,
                    );
                    class.add_method(
                        sel!(draggingUpdated:),
                        entered as unsafe extern "C" fn(_, _, _) -> _,
                    );
                    class.add_method(
                        sel!(performDragOperation:),
                        dropped as unsafe extern "C" fn(_, _, _) -> _,
                    );
                    class.add_method(
                        sel!(draggingExited:),
                        exited as unsafe extern "C" fn(_, _, _),
                    );
                    class.add_method(
                        sel!(prepareForDragOperation:),
                        prepare as unsafe extern "C" fn(_, _, _) -> _,
                    );
                    class.add_method(
                        sel!(concludeDragOperation:),
                        conclude as unsafe extern "C" fn(_, _, _),
                    );
                }
                Some(class.register())
            });
            if let Some(class) = class {
                RECEIVER.with(|value| *value.borrow_mut() = Some(receiver));
                unsafe {
                    AnyObject::set_class(view, class);
                }
                let view = unsafe { &*(view as *const AnyObject as *const NSView) };
                view.registerForDraggedTypes(&NSArray::from_slice(&[&*NSString::from_str(
                    "public.file-url",
                )]));
            }
        })
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drag_pasteboard_preserves_exact_urls_and_refuses_non_file_items() {
        let board = objc2_app_kit::NSPasteboard::pasteboardWithUniqueName();
        let format = NSString::from_str("public.file-url");
        assert!(board.setString_forType(
            &NSString::from_str("file:///tmp/a%20%26%E9%9B%AA%23%25.txt"),
            &format
        ));
        assert_eq!(read_board(&board).unwrap(), ["/tmp/a &雪#%.txt"]);
        board.clearContents();
        assert!(board.setString_forType(&NSString::from_str("https://example.test/file"), &format));
        assert!(read_board(&board).is_err());
    }
}
