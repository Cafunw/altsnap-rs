//! Input wrappers for the hooks: title-bar hit test, keyboard state, cursor
//! clipping, injected input (button release, Alt+Ctrl tap).
#![deny(unsafe_op_in_unsafe_fn)]

use super::{physical, rect, send_inputs, to_rect, window_rect, Hwnd, MAGIC};
use crate::geom::{Pt, Rect};
use std::mem::size_of;
use std::ptr::null;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CAPTION_BUTTON_BOUNDS};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardState, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_RIGHTUP, MOUSEINPUT, VK_CONTROL, VK_MENU,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{ClipCursor, GetClipCursor, SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_NCHITTEST};

/// WM_NCHITTEST via SendMessageTimeout. None on timeout or a hung window.
/// Blocks up to `timeout_ms`: keep it short on the hook thread.
pub fn nc_hit_test(h: Hwnd, pt: Pt, timeout_ms: u32) -> Option<i32> {
    // MAKELPARAM of the screen point, each coordinate as a signed 16-bit value.
    let lp = (pt.x as u16 as u32 | (pt.y as u16 as u32) << 16) as isize;
    let mut res = 0usize;
    // SAFETY: WM_NCHITTEST carries no pointers; res is a live out value for the call.
    let ok = unsafe { SendMessageTimeoutW(h.raw(), WM_NCHITTEST, 0, lp, SMTO_ABORTIFHUNG, timeout_ms, &mut res) };
    (ok != 0).then_some(res as i32)
}

/// Caption buttons area of a window in screen coordinates (DWMWA_CAPTION_BUTTON_BOUNDS).
pub fn caption_buttons_rect(h: Hwnd) -> Option<Rect> {
    let mut r = RECT::default();
    // SAFETY: the out pointer is a live RECT and the size passed matches it.
    let hr = unsafe { DwmGetWindowAttribute(h.raw(), DWMWA_CAPTION_BUTTON_BOUNDS as u32, (&mut r as *mut RECT).cast(), size_of::<RECT>() as u32) };
    if hr != 0 {
        return None;
    }
    let w = window_rect(h)?;
    Some(Rect::new(r.left + w.left, r.top + w.top, r.right + w.left, r.bottom + w.top))
}

/// GetClipCursor (the whole virtual screen when nothing clips).
pub fn clip_rect() -> Option<Rect> {
    let mut r = RECT::default();
    // SAFETY: the out pointer is a live RECT.
    (unsafe { GetClipCursor(&mut r) } != 0).then(|| rect(r))
}

/// We clipped the cursor (Ctrl during a drag).
static TRAPPED: AtomicBool = AtomicBool::new(false);

/// ClipCursorOnce: `Some` clips unless we already did; `None` releases only
/// a clip we set, never one of another program. Any thread.
pub fn clip_cursor_once(r: Option<Rect>) {
    match r {
        Some(r) if !TRAPPED.swap(true, Relaxed) => {
            // SAFETY: the RECT temporary lives until the call returns; ClipCursor copies it.
            unsafe { ClipCursor(&to_rect(r)) };
        }
        None if TRAPPED.swap(false, Relaxed) => {
            unsafe { ClipCursor(null()) };
        }
        _ => {}
    }
}

/// Toggle bit of GetKeyState (Scroll Lock, Caps Lock).
pub fn key_toggled(vk: u8) -> bool {
    unsafe { GetKeyState(i32::from(vk)) & 1 != 0 }
}

/// GetKeyboardState snapshot; GetKeyState(0) first refreshes it on a thread
/// without keyboard focus (C TotNumberOfKeysDown).
pub fn keyboard_state() -> [u8; 256] {
    let mut ks = [0u8; 256];
    unsafe { GetKeyState(0) };
    // SAFETY: GetKeyboardState writes exactly 256 bytes; ks is that long.
    unsafe { GetKeyboardState(ks.as_mut_ptr()) };
    ks
}

/// Release logical mouse button 0 (left) or 1 (right) for the app under the cursor.
pub fn send_button_up(button: usize) {
    let flags = if physical(button) == 1 { MOUSEEVENTF_RIGHTUP } else { MOUSEEVENTF_LEFTUP };
    let mi = MOUSEINPUT { dx: 0, dy: 0, mouseData: 0, dwFlags: flags, time: 0, dwExtraInfo: MAGIC };
    send_inputs(&[INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi } }]);
}

/// Alt down, Ctrl tap, Alt up: closes open menus (DragSendsAltCtrl). Worker thread.
pub fn send_alt_ctrl() {
    let key = |vk: u16, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: MAGIC } },
    };
    send_inputs(&[key(VK_MENU, 0), key(VK_CONTROL, 0), key(VK_CONTROL, KEYEVENTF_KEYUP), key(VK_MENU, KEYEVENTF_KEYUP)]);
}
