//! Pin indicator windows (class `AltSnapRs-Pin`): creation, painting, and the
//! window procedure, which hands every message to `crate::pin::on_message`.
//! Main thread only.
#![deny(unsafe_op_in_unsafe_fn)]

use super::Hwnd;
use std::ptr::{null, null_mut};
use windows_sys::core::{w, PCWSTR};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, SetBkMode, DT_CENTER, DT_SINGLELINE, DT_VCENTER, PAINTSTRUCT,
    TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, LoadCursorW, RegisterClassExW, CS_HREDRAW, CS_NOCLOSE,
    CS_VREDRAW, IDC_ARROW, WNDCLASSEXW, WS_BORDER, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const CLASS: PCWSTR = w!("AltSnapRs-Pin"); // app::PIN_CLASS

unsafe extern "system" fn pin_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match crate::pin::on_message(Hwnd::of(h), msg, wp, lp) {
        Some(r) => r,
        // SAFETY: the system's own default handling of a message for our window.
        None => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

/// A hidden zero-size topmost pin; the pin timer places and shows it. Not
/// owned by its target: a foreign owner attaches our input queue to that app,
/// so ShowWindow and our menus would wait for it. Its messages reach
/// `pin::on_message` already during this call.
pub fn create() -> Option<Hwnd> {
    // SAFETY: null asks for our own module.
    let hinst = unsafe { GetModuleHandleW(null()) };
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_NOCLOSE | CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(pin_proc),
        hInstance: hinst,
        // SAFETY: a shared system cursor, never destroyed.
        hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
        lpszClassName: CLASS,
        ..Default::default()
    };
    // SAFETY: wc and the static class name are live; a second registration just fails.
    unsafe { RegisterClassExW(&wc) };
    // SAFETY: the class is registered above; the strings are static or null.
    let h = unsafe {
        CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE, CLASS, null(), WS_POPUP | WS_BORDER, 0, 0, 0, 0, null_mut(), null_mut(), hinst, null())
    };
    if h.is_null() {
        return None;
    }
    Some(Hwnd::of(h))
}

/// DestroyWindow of a pin (its WM_DESTROY reaches `pin::on_message` first).
pub fn destroy(h: Hwnd) {
    // SAFETY: plain call; a stale handle just fails.
    unsafe { DestroyWindow(h.raw()) };
}

/// WM_PAINT: fills the pin with `color` (COLORREF) and draws `ch` (0: no
/// letter) centred. The brush lives only for this paint.
pub fn paint(h: Hwnd, color: u32, ch: u16) {
    let mut ps = PAINTSTRUCT::default();
    // SAFETY: ps is a live PAINTSTRUCT; BeginPaint/EndPaint are paired on our own window.
    let dc = unsafe { BeginPaint(h.raw(), &mut ps) };
    if dc.is_null() {
        return;
    }
    let mut rc = RECT::default();
    // SAFETY: rc is a live RECT; the brush is deleted after use, the char buffer is one live u16.
    unsafe {
        GetClientRect(h.raw(), &mut rc);
        let brush = CreateSolidBrush(color);
        if !brush.is_null() {
            FillRect(dc, &rc, brush);
            DeleteObject(brush);
        }
        if ch != 0 {
            SetBkMode(dc, TRANSPARENT as i32);
            DrawTextW(dc, &ch, 1, &mut rc, DT_VCENTER | DT_CENTER | DT_SINGLELINE);
        }
        EndPaint(h.raw(), &ps);
    }
}
