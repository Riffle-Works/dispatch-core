//! Windows: who may use a pipe. Servers create it owned by this user and
//! open to this user and SYSTEM only; clients use it only when this user
//! owns it.
//!
//! A pipe's name is derived from a path anyone can work out, so another
//! local user could create it first and wait for the token a client sends
//! first. Clients therefore open pipes at identification level (the server
//! cannot act as them), then read the owner of the pipe object they opened
//! and compare it with their own user before sending a byte. The owner is
//! read from the object itself, not from a process id, which could be
//! reused between asking and looking; and without special privileges a
//! creator can only name itself as owner. Servers create a pipe's first
//! instance with `first_pipe_instance`, so a name already taken fails their
//! start loudly.

#![allow(unsafe_code)] // Win32 calls on security descriptors and tokens.

use std::io;
use std::os::windows::io::AsRawHandle;

use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    GetLengthSid, GetTokenInformation, IsValidSid, OWNER_SECURITY_INFORMATION, PSID,
    SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
// The CreateFile flag (0x10000), not the impersonation-level enum of the
// same name in `Win32::Security`.
use windows_sys::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Create one instance of the pipe `name`, owned by this user and open to
/// this user and SYSTEM only. The owner is named outright: an elevated
/// administrator's objects are otherwise owned by the Administrators group,
/// which clients would refuse. `first` refuses to join a pipe someone else
/// already serves. Registered with the tokio runtime of the caller's context.
pub fn pipe_server(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    let me = sid_string(&this_user()?)?;
    // Owner: this user. Protected DACL: full access for this user and SYSTEM.
    let sddl: Vec<u16> = super::acl::private_sddl(&me, false)
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: `sddl` is NUL-terminated UTF-16 that outlives the call, and
    // `descriptor` receives a buffer this function frees below.
    let made = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &raw mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if made == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(std::mem::size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let mut options = ServerOptions::new();
    options
        .first_pipe_instance(first)
        .reject_remote_clients(true);
    // SAFETY: `attributes` points at a valid descriptor for the whole call;
    // the pipe copies what it needs.
    let server =
        unsafe { options.create_with_security_attributes_raw(name, (&raw mut attributes).cast()) };
    // SAFETY: `descriptor` came from the conversion above and is freed once.
    unsafe { LocalFree(descriptor) };
    server
}

/// Open the pipe `name` as a client, and keep it only when this user owns
/// it. `PermissionDenied` otherwise, and when its owner cannot be read.
/// Registered with the tokio runtime of the caller's context.
pub fn open_client(name: &str) -> io::Result<NamedPipeClient> {
    let client = ClientOptions::new()
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(name)?;
    let refuse = |why: String| {
        // Dropping `client` closes it: nothing was sent.
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{name} {why}; nothing was sent to it"),
        )
    };
    let owner =
        pipe_owner(&client).map_err(|err| refuse(format!("has no readable owner ({err})")))?;
    if super::same_user(&owner, &this_user()?) {
        Ok(client)
    } else {
        Err(refuse("is owned by another user".into()))
    }
}

/// Closes a handle when dropped.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a handle this module opened and closes once.
        unsafe { CloseHandle(self.0) };
    }
}

/// Frees a buffer Windows allocated with `LocalAlloc` when dropped.
pub(super) struct Local(pub(super) *mut core::ffi::c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: `self.0` came from a Win32 call that allocates with
        // LocalAlloc, and is freed once.
        unsafe { LocalFree(self.0) };
    }
}

/// Copy the SID at `sid` out as bytes.
///
/// # Safety
/// `sid` must point at a valid SID that stays alive during the call.
pub(super) unsafe fn copy_sid(sid: PSID) -> io::Result<Vec<u8>> {
    // SAFETY: the caller promises `sid` is readable; IsValidSid checks it.
    if sid.is_null() || unsafe { IsValidSid(sid) } == 0 {
        return Err(io::Error::other("not a valid SID"));
    }
    // SAFETY: `sid` is a valid SID.
    let len = unsafe { GetLengthSid(sid) } as usize;
    // SAFETY: a valid SID spans `len` readable bytes.
    Ok(unsafe { std::slice::from_raw_parts(sid.cast::<u8>(), len) }.to_vec())
}

/// The owner SID of the pipe object `client` has open.
fn pipe_owner(client: &NamedPipeClient) -> io::Result<Vec<u8>> {
    let mut owner: PSID = std::ptr::null_mut();
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: the handle is the open pipe `client` owns (opened with
    // GENERIC_READ, which includes READ_CONTROL); `owner` and `descriptor`
    // receive pointers into one buffer freed by `Local` below.
    let status = unsafe {
        GetSecurityInfo(
            client.as_raw_handle().cast(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &raw mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(
            i32::try_from(status).unwrap_or(i32::MAX),
        ));
    }
    let descriptor = Local(descriptor);
    // SAFETY: `owner` points into `descriptor`, alive until after the copy.
    let sid = unsafe { copy_sid(owner) };
    drop(descriptor);
    sid
}

/// The SID of the user this process runs as.
pub(super) fn this_user() -> io::Result<Vec<u8>> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: GetCurrentProcess returns a pseudo handle needing no closing;
    // `token` receives a handle closed by `Owned`.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = Owned(token);
    let mut len = 0u32;
    // SAFETY: asks only for the size needed; this first call fails by design.
    unsafe { GetTokenInformation(token.0, TokenUser, std::ptr::null_mut(), 0, &raw mut len) };
    // u64 words keep the buffer aligned for TOKEN_USER.
    let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
    // SAFETY: `buf` holds at least `len` bytes, aligned for TOKEN_USER.
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            buf.as_mut_ptr().cast(),
            len,
            &raw mut len,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: on success `buf` starts with a TOKEN_USER whose SID points
    // into `buf`, which lives until the copy is made.
    unsafe { copy_sid((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid) }
}

/// A SID string is far shorter than this; reading stops there regardless.
const MAX_SID_UNITS: usize = 256;

/// A SID in its `S-1-5-...` form, for a security descriptor string.
pub(super) fn sid_string(sid: &[u8]) -> io::Result<String> {
    let mut text = std::ptr::null_mut();
    // SAFETY: `sid` holds a SID copied by `copy_sid`; `text` receives a
    // LocalAlloc'd string freed by `Local`.
    if unsafe { ConvertSidToStringSidW(sid.as_ptr().cast_mut().cast(), &raw mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let owned = Local(text.cast());
    // SAFETY: `text` is a NUL-terminated UTF-16 string, read up to its NUL.
    let len = (0..MAX_SID_UNITS)
        .take_while(|&i| unsafe { *text.add(i) } != 0)
        .count();
    // SAFETY: `text` has `len` readable UTF-16 units before its NUL.
    let units = unsafe { std::slice::from_raw_parts(text, len) };
    let string = String::from_utf16_lossy(units);
    drop(owned);
    Ok(string)
}
