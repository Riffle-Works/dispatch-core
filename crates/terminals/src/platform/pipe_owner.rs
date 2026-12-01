//! Windows: opening a pipe only when this user's own process serves it.
//!
//! A pipe's name is derived from a path anyone can work out, so another
//! local user could create it first and wait for the token a client sends
//! first. Clients therefore open pipes at identification level (the server
//! cannot act as them), then compare the serving process's user with their
//! own before sending a byte. Servers create a pipe's first instance with
//! `first_pipe_instance`, so a name already taken fails their start loudly.

#![allow(unsafe_code)] // Win32 calls that read a process's user.

use std::io;
use std::os::windows::io::AsRawHandle;

use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{
    GetLengthSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
// The CreateFile flag (0x10000), not the impersonation-level enum of the
// same name in `Win32::Security`.
use windows_sys::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;
use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// Open the pipe `name` as a client, and only keep it when the process
/// serving it runs as this user. `PermissionDenied` otherwise. Registered
/// with the tokio runtime of the caller's context.
pub fn open_client(name: &str) -> io::Result<NamedPipeClient> {
    let client = ClientOptions::new()
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(name)?;
    let server = server_user(&client)?;
    let me = process_user(current_process())?;
    if super::same_user(&server, &me) {
        Ok(client)
    } else {
        // Dropping `client` closes it: nothing was sent.
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{name} is served by another user's process; nothing was sent to it"),
        ))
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

fn current_process() -> HANDLE {
    // SAFETY: returns a pseudo handle that needs no closing.
    unsafe { GetCurrentProcess() }
}

/// The user SID of the process serving `client`.
fn server_user(client: &NamedPipeClient) -> io::Result<Vec<u8>> {
    let mut pid = 0u32;
    // SAFETY: the handle is the open pipe `client` owns; `pid` is a valid
    // place to write.
    let ok = unsafe { GetNamedPipeServerProcessId(client.as_raw_handle().cast(), &raw mut pid) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: plain call; a null handle is checked below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    let process = Owned(process);
    process_user(process.0)
}

/// The SID of the user `process` runs as, copied out as bytes.
fn process_user(process: HANDLE) -> io::Result<Vec<u8>> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: `process` is a valid process handle; `token` receives a
    // handle closed by `Owned`.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token) } == 0 {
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
    // into `buf`, which lives until the copy below is made.
    let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    // SAFETY: `sid` is the valid SID just read.
    let sid_len = unsafe { GetLengthSid(sid) } as usize;
    // SAFETY: `sid` points at `sid_len` readable bytes inside `buf`.
    Ok(unsafe { std::slice::from_raw_parts(sid.cast::<u8>(), sid_len) }.to_vec())
}
