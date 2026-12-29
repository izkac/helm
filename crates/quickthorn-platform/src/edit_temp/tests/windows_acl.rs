use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{addr_of_mut, null_mut};

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::{
    Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT},
    EqualSid, GetAce, GetSecurityDescriptorControl, ACCESS_ALLOWED_ACE, DACL_SECURITY_INFORMATION,
    INHERITED_ACE, PSECURITY_DESCRIPTOR, SE_DACL_PRESENT, SE_DACL_PROTECTED,
};
use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;

struct Descriptor(PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: the descriptor came from GetNamedSecurityInfoW and is freed once.
        unsafe { LocalFree(self.0) };
    }
}

pub(super) fn assert_private(path: &Path) {
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut acl = null_mut();
    let mut descriptor = Descriptor(null_mut());
    // SAFETY: path is NUL-terminated; requested outputs point to valid storage.
    let result = unsafe {
        GetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor.0,
        )
    };
    assert_eq!(result, 0);
    let (mut control, mut revision) = (0, 0);
    // SAFETY: descriptor owns the live descriptor and ACL returned above.
    let result = unsafe { GetSecurityDescriptorControl(descriptor.0, &mut control, &mut revision) };
    assert_ne!(result, 0);
    let required = SE_DACL_PRESENT | SE_DACL_PROTECTED;
    assert_eq!(control & required, required);
    assert!(!acl.is_null());
    // SAFETY: a successful query returned a non-null DACL within the descriptor.
    assert_eq!(unsafe { (*acl).AceCount }, 1);
    let mut ace = null_mut();
    // SAFETY: ACL is live, has one entry and ace is a valid out pointer.
    assert_ne!(unsafe { GetAce(acl, 0, &mut ace) }, 0);
    // SAFETY: every ACE has a header, and type zero is ACCESS_ALLOWED_ACE.
    let ace = unsafe {
        let header = &*ace.cast::<windows_sys::Win32::Security::ACE_HEADER>();
        assert_eq!(header.AceType, 0);
        &mut *ace.cast::<ACCESS_ALLOWED_ACE>()
    };
    assert_eq!(u32::from(ace.Header.AceFlags) & INHERITED_ACE, 0);
    assert_eq!(ace.Mask, FILE_ALL_ACCESS);
    super::super::platform::with_user_sid(|sid| {
        // SAFETY: SidStart begins the SID embedded in the live ACE.
        assert_ne!(
            unsafe { EqualSid(addr_of_mut!(ace.SidStart).cast(), sid) },
            0
        );
        Ok(())
    })
    .unwrap();
}
