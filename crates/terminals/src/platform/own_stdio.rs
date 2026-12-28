//! Windows: keep this process's own input and output out of the programs it
//! starts to outlive it.
//!
//! A started program gets every handle marked inheritable, even one whose
//! own streams are null. A core started by `dispatch-core … | cat` would so
//! hold the pipe open, and `cat` would wait until the core stopped.

#![allow(unsafe_code)] // One Win32 call on this process's own handles.

use std::os::windows::io::AsRawHandle;

use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};

/// Stop programs started from now on from getting this process's own stdio
/// handles. One told to share them still does: `Command` hands it a copy.
pub fn keep() {
    for handle in [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ] {
        // SAFETY: the handle is this process's own, or null when it has no
        // such stream; the call then fails, and there is nothing to keep.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
}
