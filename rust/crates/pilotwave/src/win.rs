//! Minimal Win32 helpers shared by the Windows code paths.
//!
//! Only compiled on Windows (`#[cfg(windows)] mod win` in `lib.rs`).

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};

/// Owned Win32 handle: closed on drop so no error path leaks it.
pub struct WinHandle(HANDLE);

impl WinHandle {
    /// Wrap a raw handle; `None` for the null handle (failed open).
    pub fn new(handle: HANDLE) -> Option<Self> {
        if handle.is_null() {
            None
        } else {
            Some(Self(handle))
        }
    }

    /// Borrow the raw handle for a Win32 call.
    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for WinHandle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this value and closed exactly once.
        unsafe {
            CloseHandle(self.0);
        }
    }
}
