//! A CF_HDROP source preserves selected paths, including link references.
use quickthorn_platform::clipboard::encode_dropfiles;
use std::{cell::RefCell, sync::Arc};
use tauri::WebviewWindow;
use windows::Win32::{Graphics::Gdi::ScreenToClient, UI::WindowsAndMessaging::EnumChildWindows};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        System::{Com::*, Memory::*, Ole::*, SystemServices::*},
        UI::{Input::KeyboardAndMouse::*, Shell::SHCreateStdEnumFmtEtc},
    },
};

#[implement(IDataObject)]
struct FileData(Vec<u8>);
fn format() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}
fn supported(request: *const FORMATETC) -> bool {
    // COM owns this request pointer for the duration of the call.
    unsafe { request.as_ref() }.is_some_and(|r| {
        r.cfFormat == CF_HDROP.0
            && r.dwAspect == DVASPECT_CONTENT.0
            && r.lindex == -1
            && r.tymed & TYMED_HGLOBAL.0 as u32 != 0
    })
}
#[allow(non_snake_case)]
impl IDataObject_Impl for FileData_Impl {
    fn GetData(&self, request: *const FORMATETC) -> Result<STGMEDIUM> {
        if !supported(request) {
            return Err(DV_E_FORMATETC.into());
        }
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, self.0.len())?;
            let buffer = GlobalLock(memory);
            if buffer.is_null() {
                let error = Error::from_win32();
                let _ = GlobalFree(Some(memory));
                return Err(error);
            }
            std::ptr::copy_nonoverlapping(self.0.as_ptr(), buffer.cast(), self.0.len());
            // A zero lock count also returns zero; allocation now belongs to
            // STGMEDIUM and the receiving COM caller releases it.
            let _ = GlobalUnlock(memory);
            Ok(STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: STGMEDIUM_0 { hGlobal: memory },
                pUnkForRelease: std::mem::ManuallyDrop::new(None),
            })
        }
    }
    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn QueryGetData(&self, request: *const FORMATETC) -> HRESULT {
        if supported(request) {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }
    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, out: *mut FORMATETC) -> HRESULT {
        if let Some(out) = unsafe { out.as_mut() } {
            out.ptd = std::ptr::null_mut();
        }
        DATA_S_SAMEFORMATETC
    }
    fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn EnumFormatEtc(&self, direction: u32) -> Result<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        unsafe { SHCreateStdEnumFmtEtc(&[format()]) }
    }
    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<'_, IAdviseSink>) -> Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
    fn DUnadvise(&self, _: u32) -> Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}
#[implement(IDropSource)]
struct PointerSource;
#[allow(non_snake_case)]
impl IDropSource_Impl for PointerSource_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape.as_bool() {
            DRAGDROP_S_CANCEL
        } else if keys & MK_LBUTTON == MODIFIERKEYS_FLAGS(0) {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }
    fn GiveFeedback(&self, _: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}
pub(super) fn pressed() -> bool {
    unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) < 0 }
}
pub(super) fn start(paths: &[String]) -> std::result::Result<(), String> {
    let bytes = encode_dropfiles(paths)?;
    if !pressed() {
        return Err("The pointer was released before the drag started; drag again".into());
    }
    unsafe {
        OleInitialize(None).map_err(|e| e.to_string())?;
        let data: IDataObject = FileData(bytes).into();
        let source: IDropSource = PointerSource.into();
        OUTGOING.with(|outgoing| *outgoing.borrow_mut() = Some(data.clone()));
        let mut effect = DROPEFFECT_NONE;
        // DoDragDrop pumps the OS message loop. No workspace lock is held.
        let result = DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect);
        OUTGOING.with(|outgoing| *outgoing.borrow_mut() = None);
        OleUninitialize();
        result.ok().map_err(|e| e.to_string())
    }
}

type Receiver = Arc<
    dyn Fn(&str, f64, f64, Option<std::result::Result<Vec<String>, String>>, bool, bool, bool)
        + Send
        + Sync,
>;
#[implement(IDropTarget)]
struct Target {
    window: HWND,
    receive: Receiver,
    valid: RefCell<bool>,
    own: RefCell<bool>,
}
thread_local! { static OUTGOING: RefCell<Option<IDataObject>> = const {RefCell::new(None)}; }
fn own_source(data: &IDataObject) -> bool {
    OUTGOING.with(|outgoing| {
        outgoing.borrow().as_ref().is_some_and(|source| {
            source
                .cast::<IUnknown>()
                .ok()
                .zip(data.cast::<IUnknown>().ok())
                .is_some_and(|(source, data)| source == data)
        })
    })
}
fn read_files(data: &IDataObject) -> std::result::Result<Vec<String>, String> {
    unsafe {
        let mut medium = data.GetData(&format()).map_err(|error| error.to_string())?;
        let result = (|| {
            if medium.tymed != TYMED_HGLOBAL.0 as u32 {
                return Err("The dropped file list has no native memory payload".into());
            }
            let memory = medium.u.hGlobal;
            let size = GlobalSize(memory);
            if !(24..=quickthorn_platform::clipboard::MAX_BYTES).contains(&size) {
                return Err("The dropped file list is oversized or invalid".into());
            }
            let pointer = GlobalLock(memory);
            if pointer.is_null() {
                return Err("Cannot read the dropped file list".into());
            }
            let decoded = quickthorn_platform::clipboard::decode_dropfiles(
                std::slice::from_raw_parts(pointer.cast(), size),
            );
            let _ = GlobalUnlock(memory);
            let paths = decoded?;
            Ok(quickthorn_platform::clipboard::Files::new(paths, false)?.paths)
        })();
        ReleaseStgMedium(&mut medium);
        result
    }
}
impl Target_Impl {
    fn send(
        &self,
        kind: &str,
        point: &POINTL,
        keys: MODIFIERKEYS_FLAGS,
        paths: Option<std::result::Result<Vec<String>, String>>,
    ) {
        let mut point = POINT {
            x: point.x,
            y: point.y,
        };
        unsafe {
            let _ = ScreenToClient(self.window, &mut point);
        }
        (self.receive)(
            kind,
            f64::from(point.x),
            f64::from(point.y),
            paths,
            keys & MK_SHIFT != MODIFIERKEYS_FLAGS(0),
            keys & MK_CONTROL != MODIFIERKEYS_FLAGS(0),
            *self.own.borrow(),
        );
    }
}
#[allow(non_snake_case)]
impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        data: Ref<'_, IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        let valid = data
            .as_ref()
            .is_some_and(|data| unsafe { data.QueryGetData(&format()).is_ok() });
        *self.valid.borrow_mut() = valid;
        *self.own.borrow_mut() = data.as_ref().is_some_and(own_source);
        if let Some(effect) = unsafe { effect.as_mut() } {
            *effect = if valid {
                *effect & DROPEFFECT_COPY
            } else {
                DROPEFFECT_NONE
            };
        }
        if valid {
            self.send("over", point, keys, None);
        }
        Ok(())
    }
    fn DragOver(
        &self,
        keys: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        if let Some(effect) = unsafe { effect.as_mut() } {
            *effect = if *self.valid.borrow() {
                *effect & DROPEFFECT_COPY
            } else {
                DROPEFFECT_NONE
            };
        }
        if *self.valid.borrow() {
            self.send("over", point, keys, None);
        }
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        if self.valid.replace(false) {
            (self.receive)("leave", 0., 0., None, false, false, *self.own.borrow());
        }
        *self.own.borrow_mut() = false;
        Ok(())
    }
    fn Drop(
        &self,
        data: Ref<'_, IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        *self.own.borrow_mut() = data.as_ref().is_some_and(own_source);
        let paths = data
            .as_ref()
            .ok_or_else(|| "The native drop contains no file data".to_owned())
            .and_then(read_files);
        if let Some(effect) = unsafe { effect.as_mut() } {
            *effect = if paths.is_ok() {
                DROPEFFECT_COPY
            } else {
                DROPEFFECT_NONE
            };
        }
        *self.valid.borrow_mut() = false;
        self.send("drop", point, keys, Some(paths));
        Ok(())
    }
}
thread_local! { static TARGETS: RefCell<Vec<(HWND, IDropTarget)>> = const {RefCell::new(Vec::new())}; }
pub(super) fn install(window: WebviewWindow, receive: Receiver) -> std::result::Result<(), String> {
    let handle = window.hwnd().map_err(|error| error.to_string())?.0 as usize;
    window
        .run_on_main_thread(move || {
            unsafe extern "system" fn attach(handle: HWND, context: LPARAM) -> BOOL {
                let receive = unsafe { &*(context.0 as *const Receiver) };
                let target: IDropTarget = Target {
                    window: handle,
                    receive: receive.clone(),
                    valid: RefCell::new(false),
                    own: RefCell::new(false),
                }
                .into();
                unsafe {
                    let _ = RevokeDragDrop(handle);
                }
                if unsafe { RegisterDragDrop(handle, &target) }.is_ok() {
                    TARGETS.with(|targets| targets.borrow_mut().push((handle, target)));
                }
                true.into()
            }
            unsafe {
                if OleInitialize(None).is_err() {
                    return;
                }
                // WebView2 owns child HWNDs. Install on each just as its own drag
                // handler does, but retain bounded CF_HDROP decoding here.
                let context = LPARAM((&receive as *const Receiver) as isize);
                let _ = attach(HWND(handle as *mut _), context);
                let _ = EnumChildWindows(Some(HWND(handle as *mut _)), Some(attach), context);
            }
        })
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_actual_outgoing_com_object_has_retained_source_authority() {
        let bytes = encode_dropfiles(&["C:\\same-path.txt".into()]).unwrap();
        let source: IDataObject = FileData(bytes.clone()).into();
        let foreign: IDataObject = FileData(bytes).into();
        assert!(!own_source(&source));
        OUTGOING.with(|outgoing| *outgoing.borrow_mut() = Some(source.clone()));
        assert!(own_source(&source));
        assert!(
            !own_source(&foreign),
            "equal native file lists do not prove COM source identity"
        );
        OUTGOING.with(|outgoing| *outgoing.borrow_mut() = None);
        assert!(!own_source(&source));
    }
    #[test]
    fn data_object_returns_exact_unicode_paths_and_refuses_other_formats() {
        let paths = vec!["C:\\a &雪#%\\selected-link.txt".to_owned()];
        let data: IDataObject = FileData(encode_dropfiles(&paths).unwrap()).into();
        unsafe {
            let mut medium = data.GetData(&format()).unwrap();
            let memory = medium.u.hGlobal;
            let pointer = GlobalLock(memory);
            let bytes = std::slice::from_raw_parts(pointer.cast::<u8>(), GlobalSize(memory));
            assert_eq!(
                quickthorn_platform::clipboard::decode_dropfiles(bytes).unwrap(),
                paths
            );
            let _ = GlobalUnlock(memory);
            ReleaseStgMedium(&mut medium);
            let mut other = format();
            other.cfFormat = 1;
            assert_eq!(data.QueryGetData(&other), DV_E_FORMATETC);
        }
    }
}
