use super::*;
use ::windows::core::{w, PWSTR};
use ::windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use ::windows::Win32::System::SystemServices::{SFGAO_FILESYSTEM, SFGAO_FOLDER, SFGAO_STREAM};
use ::windows::Win32::UI::Shell::{
    BHID_EnumItems, IEnumShellItems, IShellItem, SHCreateItemFromParsingName, SIGDN,
    SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY,
};
use std::os::windows::ffi::OsStringExt;
use std::sync::OnceLock;

const MAX_STRING_UNITS: usize = 32_768;
static WORKER_GATE: OnceLock<Arc<AtomicBool>> = OnceLock::new();

impl QuickAccessProbe for OsQuickAccess {
    fn enumerate(
        &self,
        request: &QuickAccessRequest,
    ) -> Result<QuickAccessSnapshot, QuickAccessError> {
        bounded(
            WORKER_GATE
                .get_or_init(|| Arc::new(AtomicBool::new(false)))
                .clone(),
            request,
            enumerate_native,
        )
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: guard exists only after successful initialization on this thread,
        // and is dropped after its Shell interfaces (including on error paths).
        unsafe { CoUninitialize() };
    }
}

struct TaskMemString(PWSTR);
impl Drop for TaskMemString {
    fn drop(&mut self) {
        // SAFETY: this is the original Shell-owned CoTaskMem pointer, freed once.
        unsafe { CoTaskMemFree(Some(self.0 .0.cast())) };
    }
}
impl TaskMemString {
    fn copy(&self) -> Result<OsString, QuickAccessError> {
        if self.0.is_null() {
            return Err(QuickAccessError::InvalidData);
        }
        let mut units = Vec::new();
        for index in 0..MAX_STRING_UNITS {
            // SAFETY: successful GetDisplayName supplies a valid terminated UTF-16
            // allocation. Read only through its terminator, bounded to 64 KiB.
            let unit = unsafe { *self.0 .0.add(index) };
            units.push(unit);
            if unit == 0 {
                return native_string(&units);
            }
        }
        Err(QuickAccessError::InvalidData)
    }
}

fn checked<T>(
    request: &QuickAccessRequest,
    start: Instant,
    work: impl FnOnce() -> T,
) -> Result<T, QuickAccessError> {
    request.check(start)?;
    let result = work();
    request.check(start)?;
    Ok(result)
}

fn shell_name(
    item: &IShellItem,
    kind: SIGDN,
    request: &QuickAccessRequest,
    start: Instant,
) -> Result<OsString, QuickAccessError> {
    let owned = checked(request, start, || {
        // SAFETY: the interface belongs to this apartment and kind is documented.
        // Wrap ownership before the post-call cancellation check can discard it.
        unsafe { item.GetDisplayName(kind) }.map(TaskMemString)
    })?
    .map_err(|_| QuickAccessError::Failed)?;
    let value = owned.copy()?;
    request.check(start)?;
    Ok(value)
}

fn optional_name(
    result: Result<OsString, QuickAccessError>,
) -> Result<Option<OsString>, QuickAccessError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error @ (QuickAccessError::Cancelled | QuickAccessError::TimedOut)) => Err(error),
        Err(_) => Ok(None),
    }
}

fn enumerate_native(
    request: &QuickAccessRequest,
    start: Instant,
) -> Result<QuickAccessSnapshot, QuickAccessError> {
    request.check(start)?;
    // SAFETY: a new dedicated thread initializes and tears down its own apartment.
    // Both S_OK and S_FALSE require CoUninitialize; initialization errors do not.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
        .ok()
        .map_err(|_| QuickAccessError::Unavailable)?;
    let _apartment = Apartment;
    request.check(start)?;
    let root: IShellItem = checked(request, start, || {
        // SAFETY: fixed NUL-terminated namespace constant and null bind context.
        unsafe {
            SHCreateItemFromParsingName(w!("shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}"), None)
        }
    })?
    .map_err(|_| QuickAccessError::Unavailable)?;
    let enumeration: IEnumShellItems = checked(request, start, || {
        // SAFETY: only the fixed namespace root is bound, exclusively for child
        // item enumeration. No item contents, verbs or context menus are bound.
        unsafe { root.BindToHandler(None, &BHID_EnumItems) }
    })?
    .map_err(|_| QuickAccessError::Unavailable)?;
    collect_items(request, start, || {
        let mut slot = [None];
        let mut fetched = 0;
        checked(request, start, || {
            // SAFETY: one writable slot and its fetched count live through Next.
            unsafe { enumeration.Next(&mut slot, Some(&mut fetched)) }
        })?
        .map_err(|_| QuickAccessError::Failed)?;
        // Next's Rust wrapper maps S_FALSE to Ok; fetched+slot determines EOF.
        let Some(item) = fetched_item(fetched, slot[0].take())? else {
            return Ok(None);
        };
        let attrs = checked(request, start, || {
            // SAFETY: documented attribute-only mask, with no VALIDATE or target
            // content request. S_FALSE still returns the actual attribute bits.
            unsafe { item.GetAttributes(SFGAO_FOLDER | SFGAO_FILESYSTEM | SFGAO_STREAM) }
        })?
        .ok();
        let mut row = QuickAccessItem {
            display_name: OsString::from("Unsupported Shell item"),
            path: None,
            folder: attrs.is_some_and(|a| a.contains(SFGAO_FOLDER)),
            filesystem: attrs.is_some_and(|a| a.contains(SFGAO_FILESYSTEM)),
            stream: attrs.is_some_and(|a| a.contains(SFGAO_STREAM)),
        };
        if let Some(name) = optional_name(shell_name(&item, SIGDN_NORMALDISPLAY, request, start))? {
            row.display_name = name;
        }
        if row.is_filesystem_folder() {
            row.path = optional_name(shell_name(&item, SIGDN_FILESYSPATH, request, start))?
                .map(PathBuf::from);
        }
        Ok(Some(row))
    })
}

fn fetched_item<T>(fetched: u32, item: Option<T>) -> Result<Option<T>, QuickAccessError> {
    match (fetched, item) {
        (0, None) => Ok(None),
        (1, Some(item)) => Ok(Some(item)),
        _ => Err(QuickAccessError::InvalidData),
    }
}

fn native_string(units: &[u16]) -> Result<OsString, QuickAccessError> {
    let end = units
        .iter()
        .take(MAX_STRING_UNITS)
        .position(|unit| *unit == 0)
        .ok_or(QuickAccessError::InvalidData)?;
    Ok(OsString::from_wide(&units[..end]))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quick_access_post_call_cancellation_drops_owned_native_results() {
        struct Owned(Arc<AtomicUsize>);
        impl Drop for Owned {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::AcqRel);
            }
        }
        let request = QuickAccessRequest::default();
        let released = Arc::new(AtomicUsize::new(0));
        let result = checked(&request, Instant::now(), || {
            request.cancel();
            Owned(released.clone())
        });
        assert!(matches!(result, Err(QuickAccessError::Cancelled)));
        assert_eq!(released.load(Ordering::Acquire), 1);
    }
    #[test]
    fn quick_access_next_uses_fetched_count_and_rejects_inconsistent_slots() {
        assert_eq!(fetched_item(0, None::<u8>), Ok(None));
        assert_eq!(fetched_item(1, Some(9)), Ok(Some(9)));
        for (count, item) in [(0, Some(9)), (1, None), (2, Some(9))] {
            assert_eq!(
                fetched_item(count, item),
                Err(QuickAccessError::InvalidData)
            );
        }
    }
    #[test]
    fn quick_access_native_string_preserves_unpaired_utf16_and_requires_terminator() {
        let units = [b'C' as u16, b':' as u16, b'\\' as u16, 0xd800, 0];
        let value = native_string(&units).unwrap();
        assert_eq!(value, OsString::from_wide(&units[..units.len() - 1]));
        let (encoding, hex) = crate::native_names::encode(&value);
        assert_eq!(crate::native_names::decode(encoding, &hex).unwrap(), value);
        assert_eq!(
            native_string(&units[..units.len() - 1]),
            Err(QuickAccessError::InvalidData)
        );
    }
}
