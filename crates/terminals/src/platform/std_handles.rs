//! Keep this process's standard input, output and error to itself when it
//! starts a program that outlives it. Windows hands every inheritable
//! handle to every program started, whatever that program's own stdio is,
//! and this process's standard handles are inheritable: a core started by
//! `dispatch-core call … | more` held `more`'s pipe open until the core
//! stopped, so the caller never saw the end of what the command printed.
//! A program started with `Stdio::inherit` still gets them: the standard
//! library hands it its own copies.

#![allow(unsafe_code)] // Win32 calls on this process's own standard handles.

use windows_sys::Win32::Foundation::{
    HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
};
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};

/// Make this process's standard handles not inheritable. A handle it has
/// not got (none, or an invalid one) is left alone.
pub fn keep_std_handles() {
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: reads one entry of this process's standard handle table.
        let handle = unsafe { GetStdHandle(which) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            continue;
        }
        // SAFETY: `handle` is one this process holds; only its inherit
        // flag changes. A failure leaves it as it was, which is no worse.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
}
