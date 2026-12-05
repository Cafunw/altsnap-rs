//! Window helpers of the click actions and pins (S2a): cloak state and
//! ghost windows. Generic ones live in win/mod.rs.
#![deny(unsafe_op_in_unsafe_fn)]

use super::Hwnd;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};

// Not in windows-sys; exported by user32 on every Windows 10/11 build.
#[link(name = "user32.dll", kind = "raw-dylib", modifiers = "+verbatim")]
unsafe extern "system" {
    fn HungWindowFromGhostWindow(hwnd: HWND) -> HWND;
}

/// Cloaked by DWM: on another virtual desktop, or a suspended Store app.
pub fn is_cloaked(h: Hwnd) -> bool {
    let mut cloaked: u32 = 0;
    // SAFETY: the out pointer is a live u32 and the size passed matches it.
    let hr = unsafe { DwmGetWindowAttribute(h.raw(), DWMWA_CLOAKED as u32, (&mut cloaked as *mut u32).cast(), 4) };
    hr == 0 && cloaked != 0
}

/// The hung window a "Ghost" window (made by DWM for a frozen app) stands
/// for; NULL when unknown.
pub fn hung_window_from_ghost(h: Hwnd) -> Hwnd {
    // SAFETY: takes a window handle by value; user32 validates it.
    Hwnd::of(unsafe { HungWindowFromGhostWindow(h.raw()) })
}
