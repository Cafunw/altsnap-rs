//! Movement wrappers (S4): responsiveness probe, DeferWindowPos batches,
//! MDI client area, monitor rect / DPI, display refresh rate, drag setting,
//! min/max track size with IgnoreMinMaxInfo.
#![deny(unsafe_op_in_unsafe_fn)]

use super::{dpi_for_window, is_hung, metric, min_max, Hwnd};
use crate::geom::{Pt, Rect, Xywh};
use std::mem::size_of;
use std::ptr::{null, null_mut};
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_TIMEOUT, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, EnumDisplaySettingsW, DEVMODEW, ENUM_CURRENT_SETTINGS, HMONITOR};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BeginDeferWindowPos, DeferWindowPos, EndDeferWindowPos, GetClientRect, SendMessageTimeoutW, SystemParametersInfoW, SMTO_ABORTIFHUNG,
    SM_CXMAXTRACK, SM_CXMINTRACK, SM_CYMAXTRACK, SM_CYMINTRACK, SPI_GETDRAGFULLWINDOWS, WM_NULL,
};

/// Answer time after which a window counts as frozen for the next frame.
pub const ALIVE_MS: u32 = 50;

/// False when the window's thread does not answer within `ms` (hung, busy,
/// stopped in a debugger): a synchronous SetWindowPos would block on it.
/// Other failures (UIPI, gone) count as answering: the real call fails fast.
pub fn responds(h: Hwnd, ms: u32) -> bool {
    if is_hung(h) {
        return false;
    }
    let mut res = 0usize;
    // SAFETY: WM_NULL carries no pointers; res is a live out value for the call.
    let ok = unsafe { SendMessageTimeoutW(h.raw(), WM_NULL, 0, 0, SMTO_ABORTIFHUNG, ms, &mut res) };
    ok != 0 || unsafe { GetLastError() } != ERROR_TIMEOUT
}

/// Moves several windows at once (insert-after NULL). False if any step
/// failed; then nothing was applied.
pub fn defer_positions(items: &[(Hwnd, Xywh, u32)]) -> bool {
    let mut hdwp = unsafe { BeginDeferWindowPos(items.len() as i32) };
    for &(h, r, flags) in items {
        if hdwp.is_null() {
            return false;
        }
        // A failed DeferWindowPos frees the batch itself.
        hdwp = unsafe { DeferWindowPos(hdwp, h.raw(), null_mut(), r.x, r.y, r.w, r.h, flags) };
    }
    !hdwp.is_null() && unsafe { EndDeferWindowPos(hdwp) } != 0
}

/// Client area of `h` in screen coordinates.
pub fn client_rect_screen(h: Hwnd) -> Option<Rect> {
    let mut r = RECT::default();
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: both out pointers are live for the calls.
    if unsafe { GetClientRect(h.raw(), &mut r) } == 0 || unsafe { ClientToScreen(h.raw(), &mut p) } == 0 {
        return None;
    }
    Some(Rect::new(p.x, p.y, p.x + r.right, p.y + r.bottom))
}

/// Effective DPI of a monitor; 0 on failure.
pub fn monitor_dpi(handle: isize) -> u32 {
    let (mut x, mut y) = (0u32, 0u32);
    // SAFETY: both out pointers are live for the call.
    let hr = unsafe { GetDpiForMonitor(handle as HMONITOR, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
    if hr == 0 { x } else { 0 }
}

/// Refresh rate of the primary display in Hz; 0 on failure.
pub fn primary_refresh_hz() -> u32 {
    let mut dm = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    // SAFETY: dm is a live DEVMODEW whose dmSize is set; null selects the primary display.
    let ok = unsafe { EnumDisplaySettingsW(null(), ENUM_CURRENT_SETTINGS, &mut dm) };
    if ok != 0 { dm.dmDisplayFrequency } else { 0 }
}

/// "Show window contents while dragging"; true when the query fails.
pub fn drag_full_windows() -> bool {
    let mut on: BOOL = 1;
    // SAFETY: SPI_GETDRAGFULLWINDOWS writes one BOOL to the live pointer.
    unsafe { SystemParametersInfoW(SPI_GETDRAGFULLWINDOWS, 0, (&mut on as *mut BOOL).cast(), 0) };
    on != 0
}

/// Min / max track size (GetMinMaxInfoF): `ignore` bit 0 keeps the system
/// minimum, bit 1 the system maximum; 3 does not ask the window at all.
pub fn min_max_flags(h: Hwnd, ignore: u8) -> (Pt, Pt) {
    let dpi = dpi_for_window(h);
    let m = |i| metric(i, dpi);
    let sys = (Pt { x: m(SM_CXMINTRACK), y: m(SM_CYMINTRACK) }, Pt { x: m(SM_CXMAXTRACK), y: m(SM_CYMAXTRACK) });
    if ignore & 3 == 3 {
        return sys;
    }
    let (mn, mx) = min_max(h);
    (if ignore & 1 != 0 { sys.0 } else { mn }, if ignore & 2 != 0 { sys.1 } else { mx })
}
