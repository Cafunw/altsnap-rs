//! Wheel-action wrappers that no other group needs (the rest is in `win`).
#![deny(unsafe_op_in_unsafe_fn)]

use super::Hwnd;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;

/// Sends WM_ENABLE to the window: worker thread only.
pub fn enable_window(h: Hwnd, on: bool) {
    // SAFETY: plain handle argument; a stale handle only makes the call fail.
    unsafe { EnableWindow(h.raw(), on.into()) };
}
