//! Hollow-drag frame windows (AltSnapRs-Frame) and the cursor window
//! (AltSnapRs-Cursor). The main thread owns them; the worker only posts to
//! the frame (it never waits for the main thread).
#![deny(unsafe_op_in_unsafe_fn)]

use super::Hwnd;
use crate::geom::{Pt, Rect, Xywh};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering::Relaxed};
use windows_sys::core::{w, PCWSTR};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, HBRUSH, HDC};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameStyle {
    /// Four 4-px strips (TransWinOpacity=0).
    Outline,
    /// One filled rectangle with this alpha (TransWinOpacity 1..=255).
    Filled(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorShape {
    Arrow,
    Hand,
    SizeAll,
    SizeNwse,
    SizeNesw,
    SizeNs,
    SizeWe,
}

// S4 range of messages to its own windows (CONTRACT.md 6).
const WM_FRAME_SHOW: u32 = WM_APP + 0x40;
const WM_FRAME_HIDE: u32 = WM_APP + 0x41;
// The rect travels as two (i32, i32) pairs in WPARAM / LPARAM.
const _: () = assert!(size_of::<usize>() == 8);

static FRAME: [AtomicIsize; 4] = [const { AtomicIsize::new(0) }; 4];
static FRAME_N: AtomicUsize = AtomicUsize::new(0);
static BRUSH: AtomicIsize = AtomicIsize::new(0);
static CURSOR_WND: AtomicIsize = AtomicIsize::new(0);
/// Shared system cursor (LoadCursorW(NULL, IDC_*)): never destroyed.
static CURSOR: AtomicIsize = AtomicIsize::new(0);

const FRAME_CLASS: PCWSTR = w!("AltSnapRs-Frame"); // app::FRAME_CLASS
const CURSOR_CLASS: PCWSTR = w!("AltSnapRs-Cursor"); // app::CURSOR_CLASS

fn hwnd(a: &AtomicIsize) -> HWND {
    a.load(Relaxed) as HWND
}

unsafe extern "system" fn frame_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_FRAME_SHOW => {
            let (x, y, w, hh) = (wp as u32 as i32, (wp >> 32) as u32 as i32, lp as u32 as i32, (lp as usize >> 32) as u32 as i32);
            place_frames(Rect::new(x, y, x + w, y + hh));
            0
        }
        WM_FRAME_HIDE => {
            for f in &FRAME[..FRAME_N.load(Relaxed)] {
                unsafe { ShowWindow(hwnd(f), SW_HIDE) };
            }
            0
        }
        WM_ERASEBKGND => {
            let mut rc = RECT::default();
            // SAFETY: rc is a live RECT; wp is the HDC the system passed for this message.
            unsafe {
                GetClientRect(h, &mut rc);
                FillRect(wp as HDC, &rc, BRUSH.load(Relaxed) as HBRUSH);
            }
            1
        }
        _ => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

unsafe extern "system" fn cursor_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SETCURSOR => {
            unsafe { SetCursor(CURSOR.load(Relaxed) as HCURSOR) };
            1
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        _ => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

fn create(class: PCWSTR, proc_: WNDPROC, ex: u32, alpha: u8) -> isize {
    let hinst = unsafe { GetModuleHandleW(null()) };
    let wc = WNDCLASSEXW { cbSize: size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: proc_, hInstance: hinst, lpszClassName: class, ..Default::default() };
    // SAFETY: wc and the class name it points to are live; a second registration just fails.
    unsafe { RegisterClassExW(&wc) };
    let ex = ex | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_LAYERED;
    // SAFETY: the class is registered above; all pointers are null or static strings.
    let h = unsafe { CreateWindowExW(ex, class, null(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), hinst, null()) };
    if !h.is_null() {
        unsafe { SetLayeredWindowAttributes(h, 0, alpha, LWA_ALPHA) };
    }
    h as isize
}

fn destroy(a: &AtomicIsize) {
    let h = a.swap(0, Relaxed);
    if h != 0 {
        unsafe { DestroyWindow(h as HWND) };
    }
}

/// Main thread (hooks::enable): (re)creates the frame windows (`None` =
/// full-window drag: destroy them) and the cursor window.
pub fn configure(frame: Option<(FrameStyle, u32)>, cursor: bool) {
    FRAME_N.store(0, Relaxed);
    FRAME.iter().for_each(destroy);
    let old = BRUSH.swap(0, Relaxed);
    if old != 0 {
        // The windows that painted with it are gone.
        unsafe { DeleteObject(old as _) };
    }
    if let Some((style, color)) = frame {
        BRUSH.store(unsafe { CreateSolidBrush(color) } as isize, Relaxed);
        let (n, alpha) = match style {
            FrameStyle::Outline => (4, 255),
            FrameStyle::Filled(a) => (1, a),
        };
        for f in &FRAME[..n] {
            // Click-through (LAYERED | TRANSPARENT): never hit by WindowFromPoint.
            f.store(create(FRAME_CLASS, Some(frame_proc), WS_EX_TRANSPARENT, alpha), Relaxed);
        }
        FRAME_N.store(n, Relaxed);
    }
    match (cursor, CURSOR_WND.load(Relaxed) != 0) {
        // Alpha 1, not TRANSPARENT: invisible but hit-tested, so it gets WM_SETCURSOR.
        (true, false) => CURSOR_WND.store(create(CURSOR_CLASS, Some(cursor_proc), 0, 1), Relaxed),
        (false, true) => destroy(&CURSOR_WND),
        _ => {}
    }
}

/// Frame window procedure side: show / move the frame to visible rect `r`.
fn place_frames(r: Rect) {
    let n = FRAME_N.load(Relaxed);
    let one = [Xywh { x: r.left, y: r.top, w: r.w(), h: r.h() }; 4];
    let parts = if n == 4 { crate::feedback::strips(r, 4) } else { one };
    for (f, p) in FRAME[..n].iter().zip(parts) {
        let h = hwnd(f);
        let common = SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOSENDCHANGING;
        let (after, flags) = if unsafe { IsWindowVisible(h) } != 0 { (null_mut(), common | SWP_NOZORDER) } else { (HWND_TOPMOST, common | SWP_SHOWWINDOW) };
        unsafe { SetWindowPos(h, after, p.x, p.y, p.w, p.h, flags) };
    }
}

/// Any thread, never blocks: posts to the frame window. `r` = visible rect.
pub fn frame_show(r: Rect) {
    let wp = r.left as u32 as usize | (r.top as u32 as usize) << 32;
    let lp = (r.w() as u32 as usize | (r.h() as u32 as usize) << 32) as isize;
    post_frame(WM_FRAME_SHOW, wp, lp);
}
pub fn frame_hide() {
    post_frame(WM_FRAME_HIDE, 0, 0);
}
fn post_frame(msg: u32, wp: usize, lp: isize) {
    let h = FRAME[0].load(Relaxed);
    // PostMessageW(NULL) would become a thread message on the caller's own queue.
    if h != 0 {
        super::post(Hwnd::from_isize(h), msg, wp, lp);
    }
}

/// Main thread (hook): shows the 256x256 cursor window centred on `pt`.
pub fn cursor_show(pt: Pt, shape: CursorShape) {
    let h = hwnd(&CURSOR_WND);
    if h.is_null() {
        return;
    }
    let idc = match shape {
        CursorShape::Arrow => IDC_ARROW,
        CursorShape::Hand => IDC_HAND,
        CursorShape::SizeAll => IDC_SIZEALL,
        CursorShape::SizeNwse => IDC_SIZENWSE,
        CursorShape::SizeNesw => IDC_SIZENESW,
        CursorShape::SizeNs => IDC_SIZENS,
        CursorShape::SizeWe => IDC_SIZEWE,
    };
    let mut c = unsafe { LoadCursorW(null_mut(), idc) };
    if c.is_null() {
        c = unsafe { LoadCursorW(null_mut(), IDC_ARROW) };
    }
    CURSOR.store(c as isize, Relaxed);
    let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOREDRAW | SWP_NOSENDCHANGING | SWP_DEFERERASE;
    unsafe {
        SetWindowPos(h, HWND_TOPMOST, pt.x - 128, pt.y - 128, 256, 256, flags);
        SetCursor(c);
    }
}
/// Main thread (hook): keeps the cursor window under the cursor.
pub fn cursor_follow(pt: Pt) {
    let h = hwnd(&CURSOR_WND);
    if unsafe { IsWindowVisible(h) } != 0 {
        let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW | SWP_NOSENDCHANGING | SWP_DEFERERASE;
        unsafe { SetWindowPos(h, null_mut(), pt.x - 128, pt.y - 128, 0, 0, flags) };
    }
}
/// Main thread (hook, finish, disable).
pub fn cursor_hide() {
    let h = hwnd(&CURSOR_WND);
    if unsafe { IsWindowVisible(h) } != 0 {
        unsafe { ShowWindow(h, SW_HIDE) };
    }
}
