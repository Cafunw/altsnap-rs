//! The only place with `unsafe`: thin, safe wrappers over the Win32 calls
//! AltSnap needs. Every module outside `src/win/` is `#![forbid(unsafe_code)]`.
//!
//! Window handles are validated by user32 itself, so passing any handle value
//! to these wrappers is sound; a stale handle just makes the call fail.
//!
//! Submodules belong to the feature groups (see CONTRACT.md). They may use the
//! private helpers of this module (`Hwnd::raw/of`, `rect`, `to_rect`, `wide`,
//! `wide_path`, `MAGIC`, `send_inputs`).
#![deny(unsafe_op_in_unsafe_fn)]
#![allow(dead_code)] // contract API: later waves use parts of it (CONTRACT.md); drop once wave 2 lands

pub mod audio; // S1
pub mod hk; // S6
pub mod input; // S3
pub mod menu; // S2b
pub mod net; // update
pub mod overlay; // S4
pub mod pinwin; // S2a
pub mod process; // S2a
pub mod sys; // S7a
pub mod ui; // S7b
pub mod wheel; // S1
pub mod wm; // S4
pub mod wnd; // S2a
pub mod zones; // S5

use crate::geom::{Pt, Rect, Xywh};
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};
use windows_sys::core::{w, BOOL, PCWSTR};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::System::WindowsProgramming::{GetPrivateProfileSectionW, GetPrivateProfileStringW, WritePrivateProfileStringW};
use windows_sys::Win32::UI::Accessibility::NotifyWinEvent;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Window handle as a plain integer so it can cross threads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Hwnd(isize);

impl Hwnd {
    pub const NULL: Hwnd = Hwnd(0);
    pub const BOTTOM: Hwnd = Hwnd(1);
    pub const TOPMOST: Hwnd = Hwnd(-1);
    pub const NOTOPMOST: Hwnd = Hwnd(-2);
    pub fn is_null(self) -> bool {
        self.0 == 0
    }
    /// For handles that travel in a WPARAM/LPARAM or an atomic.
    pub const fn from_isize(v: isize) -> Self {
        Hwnd(v)
    }
    pub const fn as_isize(self) -> isize {
        self.0
    }
    fn raw(self) -> HWND {
        self.0 as HWND
    }
    fn of(h: HWND) -> Self {
        Hwnd(h as isize)
    }
}

/// Marks input we inject ourselves so our hooks let it through.
const MAGIC: usize = 0x416C_7453; // "AltS"

fn rect(r: RECT) -> Rect {
    Rect::new(r.left, r.top, r.right, r.bottom)
}
fn to_rect(r: Rect) -> RECT {
    RECT { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
fn wide_path(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

// ---------------------------------------------------------------- windows

pub fn window_from_point(p: Pt) -> Hwnd {
    Hwnd::of(unsafe { WindowFromPoint(POINT { x: p.x, y: p.y }) })
}
pub fn root(h: Hwnd) -> Hwnd {
    Hwnd::of(unsafe { GetAncestor(h.raw(), GA_ROOT) })
}
pub fn is_window(h: Hwnd) -> bool {
    unsafe { IsWindow(h.raw()) != 0 }
}
pub fn is_zoomed(h: Hwnd) -> bool {
    unsafe { IsZoomed(h.raw()) != 0 }
}
/// Not answering messages for 5 s; touching it would block us too.
pub fn is_hung(h: Hwnd) -> bool {
    unsafe { IsHungAppWindow(h.raw()) != 0 }
}
pub fn is_iconic(h: Hwnd) -> bool {
    unsafe { IsIconic(h.raw()) != 0 }
}
pub fn style(h: Hwnd) -> u32 {
    unsafe { GetWindowLongPtrW(h.raw(), GWL_STYLE) as u32 }
}
pub fn exstyle(h: Hwnd) -> u32 {
    unsafe { GetWindowLongPtrW(h.raw(), GWL_EXSTYLE) as u32 }
}
/// Sends WM_STYLECHANGING/ED to the window: worker thread only.
pub fn set_style(h: Hwnd, v: u32) {
    unsafe { SetWindowLongPtrW(h.raw(), GWL_STYLE, v as isize) };
}
/// Sends WM_STYLECHANGING/ED to the window: worker thread only. False on failure.
pub fn set_exstyle(h: Hwnd, v: u32) -> bool {
    unsafe { SetLastError(0) };
    let old = unsafe { SetWindowLongPtrW(h.raw(), GWL_EXSTYLE, v as isize) };
    old != 0 || unsafe { GetLastError() } == 0
}
pub fn dpi_for_window(h: Hwnd) -> u32 {
    unsafe { GetDpiForWindow(h.raw()) }
}
pub fn foreground() -> Hwnd {
    Hwnd::of(unsafe { GetForegroundWindow() })
}
/// GetWindow(GW_OWNER).
pub fn owner(h: Hwnd) -> Hwnd {
    Hwnd::of(unsafe { GetWindow(h.raw(), GW_OWNER) })
}
pub fn parent(h: Hwnd) -> Hwnd {
    Hwnd::of(unsafe { GetParent(h.raw()) })
}
/// Next window below in Z-order (GW_HWNDNEXT).
pub fn next(h: Hwnd) -> Hwnd {
    Hwnd::of(unsafe { GetWindow(h.raw(), GW_HWNDNEXT) })
}
/// Next window above in Z-order (GW_HWNDPREV).
pub fn prev(h: Hwnd) -> Hwnd {
    Hwnd::of(unsafe { GetWindow(h.raw(), GW_HWNDPREV) })
}
/// Can block on a hung app (it is a SetWindowPos): worker thread only.
pub fn set_foreground(h: Hwnd) -> bool {
    unsafe { SetForegroundWindow(h.raw()) != 0 }
}
/// Can block on a hung app: worker thread only.
pub fn bring_to_top(h: Hwnd) -> bool {
    unsafe { BringWindowToTop(h.raw()) != 0 }
}
/// Synchronous ShowWindow (SW_*): worker thread for foreign windows.
pub fn show_window(h: Hwnd, cmd: i32) -> bool {
    unsafe { ShowWindow(h.raw(), cmd) != 0 }
}
/// Never blocks.
pub fn show_window_async(h: Hwnd, cmd: i32) -> bool {
    unsafe { ShowWindowAsync(h.raw(), cmd) != 0 }
}
/// WS_VISIBLE only (no cloak or size test, see `is_visible`).
pub fn is_window_visible(h: Hwnd) -> bool {
    unsafe { IsWindowVisible(h.raw()) != 0 }
}
/// (colour key, alpha, LWA_* flags) of a layered window; None if not layered
/// with SetLayeredWindowAttributes.
pub fn layered_attrs(h: Hwnd) -> Option<(u32, u8, u32)> {
    let (mut key, mut alpha, mut flags) = (0u32, 0u8, 0u32);
    (unsafe { GetLayeredWindowAttributes(h.raw(), &mut key, &mut alpha, &mut flags) } != 0).then_some((key, alpha, flags))
}
pub fn set_layered_attrs(h: Hwnd, key: u32, alpha: u8, flags: u32) -> bool {
    unsafe { SetLayeredWindowAttributes(h.raw(), key, alpha, flags) != 0 }
}

pub fn window_rect(h: Hwnd) -> Option<Rect> {
    let mut r = RECT::default();
    (unsafe { GetWindowRect(h.raw(), &mut r) } != 0).then(|| rect(r))
}

fn dwm_frame(h: Hwnd) -> Option<Rect> {
    let mut r = RECT::default();
    // SAFETY: the out pointer is a live RECT and the size passed matches it.
    let hr = unsafe { DwmGetWindowAttribute(h.raw(), DWMWA_EXTENDED_FRAME_BOUNDS as u32, (&mut r as *mut RECT).cast(), size_of::<RECT>() as u32) };
    (hr == 0).then(|| rect(r))
}

/// What the user sees: DWM frame without the invisible resize borders.
pub fn visible_rect(h: Hwnd) -> Option<Rect> {
    dwm_frame(h).or_else(|| window_rect(h))
}

/// Thickness of the invisible DWM borders (FixDWMRect).
pub fn borders(h: Hwnd) -> Rect {
    match (dwm_frame(h), window_rect(h)) {
        (Some(f), Some(r)) => Rect::new(f.left - r.left, f.top - r.top, r.right - f.right, r.bottom - f.bottom),
        _ => Rect::default(),
    }
}

/// Visible, not cloaked (other virtual desktop, UWP) and not zero-sized.
pub fn is_visible(h: Hwnd) -> bool {
    let mut cloaked: u32 = 0;
    // SAFETY: the out pointer is a live u32 and the size passed matches it.
    let hr = unsafe { DwmGetWindowAttribute(h.raw(), DWMWA_CLOAKED as u32, (&mut cloaked as *mut u32).cast(), 4) };
    is_window_visible(h) && !(hr == 0 && cloaked != 0) && window_rect(h).is_some_and(|r| r.w() != 0 && r.h() != 0)
}

fn text(h: Hwnd, f: unsafe extern "system" fn(HWND, *mut u16, i32) -> i32) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: the buffer length passed is the real one; f writes at most that many units.
    let n = unsafe { f(h.raw(), buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.clamp(0, 256) as usize])
}
/// Caption of another process's window is read from the window manager,
/// without sending WM_GETTEXT: safe on the hook thread.
pub fn window_text(h: Hwnd) -> String {
    text(h, GetWindowTextW)
}
pub fn class_name(h: Hwnd) -> String {
    text(h, GetClassNameW)
}

pub fn window_pid(h: Hwnd) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h.raw(), &mut pid) };
    pid
}
pub fn current_pid() -> u32 {
    unsafe { GetCurrentProcessId() }
}

/// File name of the process that owns the window, e.g. "notepad.exe".
/// For UWP frames, the app inside instead of ApplicationFrameHost.exe.
pub fn exe_name(h: Hwnd) -> String {
    let pid = window_pid(h);
    let name = pid_exe(pid);
    if !name.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
        return name;
    }
    let mut app = String::new();
    enum_child_windows(h, |c| {
        let cpid = window_pid(c);
        if cpid != 0 && cpid != pid {
            app = pid_exe(cpid);
            return false;
        }
        true
    });
    if app.is_empty() { name } else { app }
}

fn pid_exe(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    let proc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if proc.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    // SAFETY: len holds the buffer capacity; the call writes at most that many units.
    let ok = unsafe { QueryFullProcessImageNameW(proc, 0, buf.as_mut_ptr(), &mut len) } != 0;
    unsafe { CloseHandle(proc) };
    if !ok {
        return String::new();
    }
    let path = String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]);
    path.rsplit('\\').next().unwrap_or_default().to_string()
}

unsafe extern "system" fn enum_cb(h: HWND, lp: LPARAM) -> BOOL {
    // SAFETY: lp is the `&mut &mut dyn FnMut` passed by the callers below, alive for the whole enumeration.
    let f = unsafe { &mut *(lp as *mut &mut dyn FnMut(Hwnd) -> bool) };
    BOOL::from(f(Hwnd::of(h)))
}

/// Calls `f` for every top-level window, topmost first, until it returns false.
pub fn enum_windows(mut f: impl FnMut(Hwnd) -> bool) {
    let mut dynf: &mut dyn FnMut(Hwnd) -> bool = &mut f;
    // SAFETY: the callback only dereferences lp while EnumWindows runs, and dynf outlives the call.
    unsafe { EnumWindows(Some(enum_cb), (&mut dynf as *mut &mut dyn FnMut(Hwnd) -> bool) as LPARAM) };
}

/// Calls `f` for every descendant of `parent` until it returns false.
pub fn enum_child_windows(parent: Hwnd, mut f: impl FnMut(Hwnd) -> bool) {
    let mut dynf: &mut dyn FnMut(Hwnd) -> bool = &mut f;
    // SAFETY: as in enum_windows.
    unsafe { EnumChildWindows(parent.raw(), Some(enum_cb), (&mut dynf as *mut &mut dyn FnMut(Hwnd) -> bool) as LPARAM) };
}

// ---------------------------------------------------------------- placement

#[derive(Clone, Copy)]
pub struct Placement(WINDOWPLACEMENT);

impl Placement {
    /// rcNormalPosition (the restored rect, workspace coordinates).
    pub fn normal(&self) -> Rect {
        rect(self.0.rcNormalPosition)
    }
    pub fn set_normal(&mut self, r: Rect) {
        self.0.rcNormalPosition = to_rect(r);
    }
    pub fn show_cmd(&self) -> u32 {
        self.0.showCmd
    }
    pub fn set_show_cmd(&mut self, cmd: u32) {
        self.0.showCmd = cmd;
    }
    /// WPF_ASYNCWINDOWPLACEMENT: SetWindowPlacement does not wait for the window.
    pub fn set_async(&mut self, on: bool) {
        if on {
            self.0.flags |= WPF_ASYNCWINDOWPLACEMENT;
        } else {
            self.0.flags &= !WPF_ASYNCWINDOWPLACEMENT;
        }
    }
}

pub fn placement(h: Hwnd) -> Option<Placement> {
    let mut wp = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    (unsafe { GetWindowPlacement(h.raw(), &mut wp) } != 0).then_some(Placement(wp))
}
/// Synchronous unless `set_async(true)`: worker thread for foreign windows.
pub fn set_placement(h: Hwnd, p: &Placement) -> bool {
    unsafe { SetWindowPlacement(h.raw(), &p.0) != 0 }
}

/// Synchronous unless SWP_ASYNCWINDOWPOS: worker thread for foreign windows.
pub fn set_window_pos(h: Hwnd, after: Hwnd, r: Xywh, flags: u32) -> bool {
    unsafe { SetWindowPos(h.raw(), after.raw(), r.x, r.y, r.w, r.h, flags) != 0 }
}

/// Min and max tracking size: system defaults, then what the window says
/// in WM_GETMINMAXINFO (32 ms timeout, like AltSnap).
pub fn min_max(h: Hwnd) -> (Pt, Pt) {
    let dpi = dpi_for_window(h);
    let m = |i| metric(i, dpi);
    let mut mmi = MINMAXINFO {
        ptMinTrackSize: POINT { x: m(SM_CXMINTRACK), y: m(SM_CYMINTRACK) },
        ptMaxTrackSize: POINT { x: m(SM_CXMAXTRACK), y: m(SM_CYMAXTRACK) },
        ..Default::default()
    };
    let mut res = 0usize;
    // SAFETY: WM_GETMINMAXINFO is marshalled across processes by the system; mmi outlives the call.
    unsafe { SendMessageTimeoutW(h.raw(), WM_GETMINMAXINFO, 0, (&mut mmi as *mut MINMAXINFO) as LPARAM, SMTO_ABORTIFHUNG, 32, &mut res) };
    let p = |p: POINT| Pt { x: p.x, y: p.y };
    (p(mmi.ptMinTrackSize), p(mmi.ptMaxTrackSize))
}

/// WM_SIZING lets apps such as terminals snap the size to their grid.
/// Returns true when the window handled it and possibly changed `r`.
pub fn send_sizing(h: Hwnd, edge: u32, r: &mut Rect) -> bool {
    let mut rc = to_rect(*r);
    let mut res = 0usize;
    // SAFETY: WM_SIZING is marshalled by the system; rc outlives the call.
    let ok = unsafe { SendMessageTimeoutW(h.raw(), WM_SIZING, edge as WPARAM, (&mut rc as *mut RECT) as LPARAM, SMTO_ABORTIFHUNG, 64, &mut res) };
    if ok != 0 && res != 0 {
        *r = rect(rc);
        return true;
    }
    false
}

/// Waits (max 120 ms) for the window to repaint after an async move.
pub fn sync_paint(h: Hwnd) {
    let mut res = 0usize;
    unsafe { SendMessageTimeoutW(h.raw(), WM_SYNCPAINT, 0, 0, SMTO_ABORTIFHUNG, 120, &mut res) };
}

pub fn sys_command(h: Hwnd, sc: u32) {
    unsafe { PostMessageW(h.raw(), WM_SYSCOMMAND, sc as WPARAM, 0) };
}

/// Never blocks. False when the queue is full or `h` is invalid.
pub fn post(h: Hwnd, msg: u32, wp: usize, lp: isize) -> bool {
    unsafe { PostMessageW(h.raw(), msg, wp, lp) != 0 }
}

/// WM_ENTERSIZEMOVE / WM_EXITSIZEMOVE (only if `post_msg`: SSizeMove windows
/// never get them) and the matching accessibility event (if `win_event`).
pub fn notify_size_move(h: Hwnd, start: bool, post_msg: bool, win_event: bool) {
    if post_msg {
        let msg = if start { WM_ENTERSIZEMOVE } else { WM_EXITSIZEMOVE };
        unsafe { PostMessageW(h.raw(), msg, 0, 0) };
    }
    if win_event {
        let ev = if start { EVENT_SYSTEM_MOVESIZESTART } else { EVENT_SYSTEM_MOVESIZEEND };
        unsafe { NotifyWinEvent(ev, h.raw(), 0, 0) };
    }
}

// ---------------------------------------------------------------- monitors

#[derive(Clone, Copy, Debug, Default)]
pub struct Monitor {
    pub handle: isize,
    pub work: Rect,
    /// rcMonitor: the whole screen, taskbar included.
    pub full: Rect,
}

fn monitor_info(hm: HMONITOR) -> Monitor {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { GetMonitorInfoW(hm, &mut mi) };
    Monitor { handle: hm as isize, work: rect(mi.rcWork), full: rect(mi.rcMonitor) }
}
pub fn monitor_at(p: Pt) -> Monitor {
    monitor_info(unsafe { MonitorFromPoint(POINT { x: p.x, y: p.y }, MONITOR_DEFAULTTONEAREST) })
}
pub fn monitor_of(h: Hwnd) -> Monitor {
    monitor_info(unsafe { MonitorFromWindow(h.raw(), MONITOR_DEFAULTTONEAREST) })
}
pub fn monitor_of_rect(r: Rect) -> Monitor {
    monitor_info(unsafe { MonitorFromRect(&to_rect(r), MONITOR_DEFAULTTONEAREST) })
}

/// Fullscreen (borderless or exclusive) window on the monitor under `pt`.
pub fn is_fullscreen(h: Hwnd, pt: Pt) -> bool {
    window_rect(h).is_some_and(|r| crate::geom::is_fullscreen_rect(style(h), is_zoomed(h), r, monitor_at(pt).full))
}

/// rcNormalPosition is in workspace coordinates (relative to the work area of
/// its monitor) unless the window is a tool window; converts from screen ones.
pub fn screen_to_workspace(h: Hwnd, r: Rect) -> Rect {
    if exstyle(h) & WS_EX_TOOLWINDOW != 0 {
        return r;
    }
    let m = monitor_of_rect(r);
    let (dx, dy) = (m.work.left - m.full.left, m.work.top - m.full.top);
    Rect::new(r.left - dx, r.top - dy, r.right - dx, r.bottom - dy)
}

/// Appends the work area of every monitor to `out`.
pub fn monitors_work(out: &mut Vec<Rect>) {
    unsafe extern "system" fn cb(hm: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        // SAFETY: lp is the `&mut Vec<Rect>` passed below, alive for the whole call.
        let v = unsafe { &mut *(lp as *mut Vec<Rect>) };
        v.push(monitor_info(hm).work);
        1
    }
    // SAFETY: cb only dereferences lp during the enumeration; out outlives it.
    unsafe { EnumDisplayMonitors(null_mut(), null(), Some(cb), (out as *mut Vec<Rect>) as LPARAM) };
}

/// GetSystemMetricsForDpi (dpi 0: GetSystemMetrics).
pub fn metric(idx: i32, dpi: u32) -> i32 {
    unsafe { if dpi != 0 { GetSystemMetricsForDpi(idx, dpi) } else { GetSystemMetrics(idx) } }
}

// ---------------------------------------------------------------- props

/// Window properties AltSnap keeps on other programs' windows. Values are
/// usize; 0 means "not set" (GetPropW returns 0 for a missing prop).
#[derive(Clone, Copy, Debug)]
pub enum Prop {
    /// Restore flags (geom::SNAPPED, ROLLED, SN*).
    Flag,
    /// Pre-snap width | height << 16.
    Size,
    /// DPI the Size was taken at.
    Dpi,
    /// MoveOnOff: AltSnap leaves this window alone (non-zero).
    MoveOff,
    /// Borderless: style saved before the border was removed.
    Style,
    /// FancyZones' own restore size (read only), FancyZone=1/2.
    FzRestoreSize,
    /// FancyZones' zone set (removed with the restore size).
    FzZones,
}
fn prop_name(p: Prop) -> PCWSTR {
    match p {
        Prop::Flag => w!("AltSnapRs.Flag"),
        Prop::Size => w!("AltSnapRs.Size"),
        Prop::Dpi => w!("AltSnapRs.Dpi"),
        Prop::MoveOff => w!("AltSnapRs.MoveOff"),
        Prop::Style => w!("AltSnapRs.Style"),
        Prop::FzRestoreSize => w!("FancyZones_RestoreSize"),
        Prop::FzZones => w!("FancyZones_zones"),
    }
}
pub fn prop_get(h: Hwnd, p: Prop) -> usize {
    unsafe { GetPropW(h.raw(), prop_name(p)) as usize }
}
pub fn prop_set(h: Hwnd, p: Prop, v: usize) -> bool {
    unsafe { SetPropW(h.raw(), prop_name(p), v as HANDLE) != 0 }
}
/// Removes the prop and returns its old value.
pub fn prop_remove(h: Hwnd, p: Prop) -> usize {
    unsafe { RemovePropW(h.raw(), prop_name(p)) as usize }
}

// ---------------------------------------------------------------- input

/// Physical state right now. Never sees a press our own hook blocked.
pub fn async_key_down(vk: u8) -> bool {
    unsafe { GetAsyncKeyState(i32::from(vk)) as u16 & 0x8000 != 0 }
}
/// GetKeyState: the calling thread's view (bit 0x8000 down, bit 1 toggled).
pub fn key_state(vk: u8) -> u16 {
    unsafe { GetKeyState(i32::from(vk)) as u16 }
}
pub fn tick() -> u32 {
    unsafe { GetTickCount() }
}
pub fn double_click_time() -> u32 {
    unsafe { GetDoubleClickTime() }
}
/// Double-click rectangle size, used as a +/- tolerance like AltSnap does.
pub fn double_click_size() -> Pt {
    unsafe { Pt { x: GetSystemMetrics(SM_CXDOUBLECLK), y: GetSystemMetrics(SM_CYDOUBLECLK) } }
}
/// Left and right mouse buttons swapped in the control panel.
pub fn swap_buttons() -> bool {
    unsafe { GetSystemMetrics(SM_SWAPBUTTON) != 0 }
}
pub fn cursor_pos() -> Pt {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p) };
    Pt { x: p.x, y: p.y }
}
/// Cursor position when the current message was posted (GetMessagePos).
pub fn message_pos() -> Pt {
    let p = unsafe { GetMessagePos() };
    Pt { x: i32::from(p as u16 as i16), y: i32::from((p >> 16) as u16 as i16) }
}

fn send_inputs(inputs: &[INPUT]) {
    // SAFETY: the slice pointer and count describe initialised INPUT structs.
    unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) };
}

/// Press and release `vk` (EndSendKey: hides the Alt release from menus).
pub fn send_key_tap(vk: u8) {
    let key = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: u16::from(vk), wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: MAGIC } },
    };
    send_inputs(&[key(0), key(KEYEVENTF_KEYUP)]);
}

/// Hook messages are logical buttons; SendInput flags are physical ones. Swaps left and right when the user swapped them.
fn physical(button: usize) -> usize {
    match button {
        0 | 1 if swap_buttons() => 1 - button,
        b => b,
    }
}

/// Click logical mouse button 0..=4 (left, right, middle, X1, X2) at the cursor.
/// Higher rows (MB6..MB20 are XXButtons keys) inject nothing.
pub fn send_click(button: usize) {
    let (down, up, data) = match physical(button) {
        0 => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
        1 => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
        2 => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
        3 => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, u32::from(XBUTTON1)),
        4 => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, u32::from(XBUTTON2)),
        _ => return,
    };
    let ev = |flags| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: data, dwFlags: flags, time: 0, dwExtraInfo: MAGIC } },
    };
    send_inputs(&[ev(down), ev(up)]);
}

// ---------------------------------------------------------------- hooks

#[derive(Clone, Copy, Debug)]
pub struct KeyEvent {
    pub msg: u32,
    pub vk: u8,
    pub scan: u32,
    /// LLKHF_* (injected, extended, alt down, up).
    pub flags: u32,
    pub time: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct MouseEvent {
    pub msg: u32,
    pub pt: Pt,
    /// HIWORD of mouseData: X button number or wheel delta.
    pub hi: u16,
    /// LLMHF_* (injected).
    pub flags: u32,
    /// Event time stamp (ms, GetTickCount clock).
    pub time: u32,
}

unsafe extern "system" fn kb_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION lParam points to a KBDLLHOOKSTRUCT valid during the call.
        let k = unsafe { &*(lp as *const KBDLLHOOKSTRUCT) };
        let ev = KeyEvent { msg: wp as u32, vk: k.vkCode as u8, scan: k.scanCode, flags: k.flags, time: k.time };
        if k.dwExtraInfo != MAGIC && crate::hooks::on_key(ev) {
            return 1;
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, wp, lp) }
}

unsafe extern "system" fn mouse_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION lParam points to an MSLLHOOKSTRUCT valid during the call.
        let m = unsafe { &*(lp as *const MSLLHOOKSTRUCT) };
        let ev = MouseEvent { msg: wp as u32, pt: Pt { x: m.pt.x, y: m.pt.y }, hi: (m.mouseData >> 16) as u16, flags: m.flags, time: m.time };
        if m.dwExtraInfo != MAGIC && crate::hooks::on_mouse(ev) {
            return 1;
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, wp, lp) }
}

/// Installs a global low-level hook; returns 0 on failure.
pub fn hook_keyboard() -> isize {
    unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_proc), GetModuleHandleW(null()), 0) as isize }
}
pub fn hook_mouse() -> isize {
    unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), GetModuleHandleW(null()), 0) as isize }
}
pub fn unhook(h: isize) {
    if h != 0 {
        unsafe { UnhookWindowsHookEx(h as HHOOK) };
    }
}

unsafe extern "system" fn desktop_switch_proc(_: windows_sys::Win32::UI::Accessibility::HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    crate::hooks::on_desktop_switch();
}

/// Calls `hooks::on_desktop_switch` from this thread's message loop (out of
/// context, never inside a hook callback) whenever the input desktop changes.
pub fn hook_desktop_switch() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{EVENT_SYSTEM_DESKTOPSWITCH, WINEVENT_OUTOFCONTEXT};
    // SAFETY: the callback is a static fn; out-of-context hooks take no module handle. Kept until exit.
    unsafe {
        windows_sys::Win32::UI::Accessibility::SetWinEventHook(EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_DESKTOPSWITCH, null_mut(), Some(desktop_switch_proc), 0, 0, WINEVENT_OUTOFCONTEXT)
    };
}

// ---------------------------------------------------------------- app window, tray, menu

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match crate::app::on_message(Hwnd::of(h), msg, wp, lp) {
        Some(r) => r,
        None => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

static APP: AtomicIsize = AtomicIsize::new(0);

/// The hidden app window (`app::APP_CLASS`); NULL before it exists.
pub fn app_window() -> Hwnd {
    Hwnd(APP.load(Relaxed))
}

// imm32 is loaded by user32 anyway; the Ime feature of windows-sys is not enabled.
#[link(name = "imm32.dll", kind = "raw-dylib", modifiers = "+verbatim")]
unsafe extern "system" {
    fn ImmDisableIME(thread: u32) -> BOOL;
}

/// Hidden top-level window (not message-only: it must get the
/// TaskbarCreated broadcast to restore the tray icon after Explorer restarts).
pub fn create_app_window() -> Option<Hwnd> {
    let class = w!("AltSnapRs"); // app::APP_CLASS
    let hinst = unsafe { GetModuleHandleW(null()) };
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wndproc),
        hInstance: hinst,
        lpszClassName: class,
        ..Default::default()
    };
    unsafe { RegisterClassExW(&wc) };
    // The main thread never takes text input: without this its first menu loads the
    // text-input (TSF) DLLs for good (~400 KB). This thread only: the UI thread keeps its IME.
    // SAFETY: plain call with our own thread id, before this thread's first window.
    unsafe { ImmDisableIME(GetCurrentThreadId()) };
    let h = unsafe { CreateWindowExW(WS_EX_TOOLWINDOW, class, w!("AltSnap"), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), hinst, null()) };
    if h.is_null() {
        return None;
    }
    APP.store(h as isize, Relaxed);
    Some(Hwnd::of(h))
}

/// Lets `msg` through UIPI when we run elevated.
pub fn allow_message(h: Hwnd, msg: u32) {
    unsafe { ChangeWindowMessageFilterEx(h.raw(), msg, MSGFLT_ALLOW, null_mut()) };
}

/// App window of an already running instance (class `AltSnapRs`), or NULL.
pub fn find_app_window() -> Hwnd {
    Hwnd::of(unsafe { FindWindowW(w!("AltSnapRs"), null()) })
}

/// Timer on a window of this thread (WM_TIMER, no TIMERPROC).
pub fn set_timer(h: Hwnd, id: usize, ms: u32) {
    unsafe { SetTimer(h.raw(), id, ms, None) };
}
pub fn kill_timer(h: Hwnd, id: usize) {
    unsafe { KillTimer(h.raw(), id) };
}

pub fn register_message(name: &str) -> u32 {
    unsafe { RegisterWindowMessageW(wide(name).as_ptr()) }
}

pub fn message_loop() {
    let mut msg = MSG { hwnd: null_mut(), message: 0, wParam: 0, lParam: 0, time: 0, pt: POINT::default() };
    while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
        unsafe { DispatchMessageW(&msg) };
    }
}
pub fn quit() {
    unsafe { PostQuitMessage(0) };
}

/// Icon from the bytes of an .ico file (first image). Returns 0 on bad data.
pub fn icon_from_ico(ico: &[u8]) -> isize {
    // ICONDIR (6 bytes) + first ICONDIRENTRY (16 bytes): size at 8, offset at 12.
    let u32_at = |i: usize| ico.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let (Some(size), Some(off)) = (u32_at(6 + 8), u32_at(6 + 12)) else { return 0 };
    let Some(img) = off.checked_add(size).and_then(|end| ico.get(off..end)) else { return 0 };
    // SAFETY: img is a bounds-checked slice of the icon file; the length passed is its length.
    unsafe { CreateIconFromResourceEx(img.as_ptr(), img.len() as u32, 1, 0x0003_0000, 0, 0, LR_DEFAULTCOLOR) as isize }
}

pub const NIM_ADD_: u32 = NIM_ADD;
pub const NIM_MODIFY_: u32 = NIM_MODIFY;
pub const NIM_DELETE_: u32 = NIM_DELETE;

/// Shell_NotifyIconW: a synchronous call into Explorer (main thread, like C).
pub fn tray(h: Hwnd, op: u32, icon: isize, tip: &str, callback_msg: u32) -> bool {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: h.raw(),
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: callback_msg,
        hIcon: icon as HICON,
        ..Default::default()
    };
    for (d, s) in nid.szTip.iter_mut().zip(tip.encode_utf16().take(127)) {
        *d = s;
    }
    unsafe { Shell_NotifyIconW(op, &nid) != 0 }
}

pub const MENU_CHECKED: u32 = MF_CHECKED;
pub const MENU_GRAYED: u32 = MF_GRAYED;

/// Shows a popup menu at the cursor; returns the chosen id (0 = none).
/// Items are (id, label, MENU_CHECKED | MENU_GRAYED); id 0 is a separator.
pub fn popup_menu(owner: Hwnd, items: &[(u32, &str, u32)]) -> u32 {
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return 0;
    }
    for &(id, label, flags) in items {
        let flags = if id == 0 { MF_SEPARATOR } else { MF_STRING | flags };
        unsafe { AppendMenuW(menu, flags, id as usize, wide(label).as_ptr()) };
    }
    let p = cursor_pos();
    // Foreground + WM_NULL: documented workaround so the menu closes on click-away.
    unsafe { SetForegroundWindow(owner.raw()) };
    let id = unsafe { TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, 0, owner.raw(), null()) };
    unsafe {
        PostMessageW(owner.raw(), WM_NULL, 0, 0);
        DestroyMenu(menu);
    }
    id as u32
}

// ---------------------------------------------------------------- process

/// False when another AltSnapRs instance already runs. The handle is kept
/// open for the life of the process on purpose.
pub fn single_instance() -> bool {
    let h = unsafe { CreateMutexW(null(), 0, w!("AltSnapRs-SingleInstance")) };
    let first = !h.is_null() && unsafe { GetLastError() } != ERROR_ALREADY_EXISTS;
    INSTANCE.store(h as isize, Relaxed);
    first
}
static INSTANCE: AtomicIsize = AtomicIsize::new(0);

/// Gives up the app window and the single-instance mutex, so a process started
/// now runs instead of handing over to this one. Main thread, right before exit.
pub fn release_instance() {
    let (app, mutex) = (APP.swap(0, Relaxed), INSTANCE.swap(0, Relaxed));
    // SAFETY: the window belongs to this thread and the mutex handle to this process; both are used only once.
    unsafe {
        if app != 0 {
            DestroyWindow(Hwnd(app).raw());
        }
        if mutex != 0 {
            CloseHandle(mutex as HANDLE);
        }
    }
}

/// Milliseconds since the last keyboard or mouse input of the session.
pub fn idle_ms() -> u32 {
    let mut i = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: i is a live out struct with its size set.
    if unsafe { GetLastInputInfo(&mut i) } == 0 {
        return 0;
    }
    tick().wrapping_sub(i.dwTime)
}

/// Physical pixel coordinates everywhere (Windows 10 1703+).
pub fn set_dpi_aware() {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// Hand idle pages back to the OS; they fault back in on demand.
pub fn trim_working_set() {
    unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
}

/// Reads one ini value (UTF-16 and ANSI ini files both work). None when missing.
/// Prefer `config::Ini`, which reads whole sections once.
pub fn ini_get(path: &Path, section: &str, key: &str) -> Option<String> {
    const MISSING: u16 = 1;
    let (sec, key, file) = (wide(section), wide(key), wide_path(path));
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: all strings are NUL-terminated and the size passed is the buffer's.
        let n = unsafe { GetPrivateProfileStringW(sec.as_ptr(), key.as_ptr(), [MISSING, 0].as_ptr(), buf.as_mut_ptr(), buf.len() as u32, file.as_ptr()) } as usize;
        // n == size - 1: truncated.
        if n + 1 >= buf.len() && buf.len() < 1 << 20 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        let v = &buf[..n.min(buf.len())];
        return (v != [MISSING]).then(|| String::from_utf16_lossy(v));
    }
}

/// All lines of one ini section, as GetPrivateProfileSectionW returns them:
/// `key=value` trimmed around `=`, comments and blank lines dropped,
/// duplicates kept. Empty when the file or the section is missing.
pub fn ini_section(path: &Path, section: &str) -> Vec<String> {
    let (sec, file) = (wide(section), wide_path(path));
    let mut buf = vec![0u16; 8192];
    loop {
        // SAFETY: both strings are NUL-terminated and the size passed is the buffer's.
        let n = unsafe { GetPrivateProfileSectionW(sec.as_ptr(), buf.as_mut_ptr(), buf.len() as u32, file.as_ptr()) } as usize;
        // n == size - 2: truncated.
        if n + 2 >= buf.len() && buf.len() < 1 << 22 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        return buf[..n.min(buf.len())].split(|&c| c == 0).filter(|l| !l.is_empty()).map(String::from_utf16_lossy).collect();
    }
}

/// WritePrivateProfileStringW; `None` deletes the key. Keeps the file's
/// encoding (write UTF-16 files, see config::ensure_ini). File I/O: never on
/// the hook thread.
pub fn ini_set(path: &Path, section: &str, key: &str, value: Option<&str>) -> bool {
    let (sec, key, file) = (wide(section), wide(key), wide_path(path));
    let val = value.map(wide);
    let vp = val.as_ref().map_or(null(), |v| v.as_ptr());
    // SAFETY: all strings are NUL-terminated or null where the API allows it.
    unsafe { WritePrivateProfileStringW(sec.as_ptr(), key.as_ptr(), vp, file.as_ptr()) != 0 }
}

/// ShellExecute "open". Can take seconds: never on the hook thread.
pub fn shell_open(path: &Path) {
    unsafe { ShellExecuteW(null_mut(), w!("open"), wide_path(path).as_ptr(), null(), null(), SW_SHOWNORMAL) };
}
