//! Windows: private files and folders by an access list of their own.
//!
//! A private file or folder gets a protected DACL allowing only this user
//! and SYSTEM (`acl::private_sddl`), so it stays private wherever it sits
//! and whatever its folder allows. A folder's entries pass to what is made
//! in it. Only the DACL is set: the owner is left as created, since naming
//! one needs `WRITE_OWNER`, which a file's creator may not hold.

#![allow(unsafe_code)] // Win32 calls that read and write access lists.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1,
    SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
    DACL_SECURITY_INFORMATION, GetAce, GetAclInformation, GetSecurityDescriptorDacl,
    OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSID,
};

use super::acl::{self, Ace};
use super::pipe_owner::{Local, copy_sid, sid_string, this_user};

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn win32(status: u32) -> io::Error {
    io::Error::from_raw_os_error(i32::try_from(status).unwrap_or(i32::MAX))
}

/// Replace `path`'s DACL with the one in `sddl`, protected from its folder.
fn set_dacl(path: &Path, sddl: &str) -> io::Result<()> {
    let text: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: `text` is NUL-terminated UTF-16 alive for the call;
    // `descriptor` receives a LocalAlloc'd buffer freed by `Local`.
    let made = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            SDDL_REVISION_1,
            &raw mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if made == 0 {
        return Err(io::Error::last_os_error());
    }
    let descriptor = Local(descriptor);
    let (mut present, mut defaulted) = (0, 0);
    let mut dacl: *mut ACL = std::ptr::null_mut();
    // SAFETY: `descriptor.0` is the valid descriptor made above; the DACL
    // pointer points into it and is used only while it lives.
    let ok = unsafe {
        GetSecurityDescriptorDacl(
            descriptor.0,
            &raw mut present,
            &raw mut dacl,
            &raw mut defaulted,
        )
    };
    if ok == 0 || present == 0 || dacl.is_null() {
        return Err(io::Error::other(format!("no access list in {sddl}")));
    }
    let name = wide(path);
    // SAFETY: `name` is a NUL-terminated path; `dacl` is valid while
    // `descriptor` lives, which is past this call. Owner, group and SACL
    // are not changed (null).
    let status = unsafe {
        SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            dacl,
            std::ptr::null(),
        )
    };
    drop(descriptor);
    if status == 0 {
        Ok(())
    } else {
        Err(win32(status))
    }
}

/// Close `path` to everyone but this user and SYSTEM.
pub fn make_private(path: &Path) -> io::Result<()> {
    let me = sid_string(&this_user()?)?;
    set_dacl(path, &acl::private_sddl(&me, path.is_dir()))
}

/// Let everyone read `path` as well: for tests that a private write never
/// reuses such a file.
pub fn make_readable_by_all(path: &Path) -> io::Result<()> {
    let me = sid_string(&this_user()?)?;
    set_dacl(path, &format!("D:P(A;;GA;;;{me})(A;;GR;;;WD)"))
}

/// Who owns `path`, as bytes to compare: its owner SID.
pub fn owner(path: &Path) -> io::Result<Vec<u8>> {
    let name = wide(path);
    let mut sid: PSID = std::ptr::null_mut();
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: `name` is a NUL-terminated path; `sid` and `descriptor`
    // receive pointers into one LocalAlloc'd buffer freed by `Local`.
    let status = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &raw mut sid,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    if status != 0 {
        return Err(win32(status));
    }
    let descriptor = Local(descriptor);
    // SAFETY: `sid` is null or points into `descriptor`, alive until the
    // end of this function; `copy_sid` refuses a null or invalid one.
    let owner = unsafe { copy_sid(sid) };
    drop(descriptor);
    owner
}

/// Whether only this user and SYSTEM may reach `path`, by its own DACL.
pub fn is_private(path: &Path) -> io::Result<bool> {
    let name = wide(path);
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: `name` is a NUL-terminated path; `dacl` and `descriptor`
    // receive pointers into one LocalAlloc'd buffer freed by `Local`.
    let status = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut dacl,
            std::ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    if status != 0 {
        return Err(win32(status));
    }
    let descriptor = Local(descriptor);
    // SAFETY: `dacl` is null or points into `descriptor`, alive until the
    // end of this function.
    let aces = if dacl.is_null() {
        None
    } else {
        Some(unsafe { read_aces(dacl) }?)
    };
    let private = acl::private_to(aces.as_deref(), &this_user()?);
    drop(descriptor);
    Ok(private)
}

/// Every entry of `dacl`, as values.
///
/// # Safety
/// `dacl` must point at a valid ACL that stays alive during the call.
unsafe fn read_aces(dacl: *const ACL) -> io::Result<Vec<Ace>> {
    // SAFETY: an all-zero ACL_SIZE_INFORMATION is a valid value.
    let mut size: ACL_SIZE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `dacl` is valid (the caller's promise); `size` is a valid
    // place for an ACL_SIZE_INFORMATION of the size given.
    let ok = unsafe {
        GetAclInformation(
            dacl,
            (&raw mut size).cast(),
            u32::try_from(std::mem::size_of::<ACL_SIZE_INFORMATION>()).unwrap_or(0),
            AclSizeInformation,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut aces = Vec::new();
    for index in 0..size.AceCount {
        let mut raw = std::ptr::null_mut();
        // SAFETY: `index` is below the ACL's entry count; `raw` receives a
        // pointer into the ACL.
        if unsafe { GetAce(dacl, index, &raw mut raw) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: every ACE starts with an ACE_HEADER.
        let header = unsafe { *raw.cast::<ACE_HEADER>() };
        let (mask, sid) = if header.AceType == acl::ALLOW || header.AceType == acl::DENY {
            let entry = raw.cast::<ACCESS_ALLOWED_ACE>();
            // SAFETY: allow and deny ACEs share ACCESS_ALLOWED_ACE's
            // layout; the SID starts at `SidStart` inside the ACE.
            let mask = unsafe { (*entry).Mask };
            // SAFETY: as above; the SID is valid while the ACL lives.
            let sid = unsafe { copy_sid((&raw const (*entry).SidStart).cast_mut().cast()) }?;
            (mask, sid)
        } else {
            // Not read: `private_to` does not trust an allowing entry it
            // cannot read, so any access here counts against privacy.
            (u32::MAX, Vec::new())
        };
        aces.push(Ace {
            kind: header.AceType,
            flags: header.AceFlags,
            mask,
            sid,
        });
    }
    Ok(aces)
}
