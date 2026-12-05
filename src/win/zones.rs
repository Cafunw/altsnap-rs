//! Zone preview window (`AltSnapRs-Zones`, S5): a window over the whole
//! virtual screen that shows the zones of the active layout as 4 px outlines
//! on a (translucent) fill. It exists only while shown; main thread only.
#![deny(unsafe_op_in_unsafe_fn)]

use super::{metric, to_rect, Hwnd};
use crate::geom::Rect;
use std::cell::{Cell, RefCell};
use std::mem::size_of;
use std::ptr::{null, null_mut};
use windows_sys::core::w;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CombineRgn, CreateRectRgn, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect, SetWindowRgn, UpdateWindow, HBRUSH,
    PAINTSTRUCT, RGN_OR,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const TIMER_ID: usize = 1;

/// The live preview: window, fill / outline brushes (isize handles), opacity.
#[derive(Clone, Copy)]
struct Pv {
    hwnd: isize,
    fill: isize,
    line: isize,
    opacity: u8,
}
const NONE: Pv = Pv { hwnd: 0, fill: 0, line: 0, opacity: 0 };

thread_local! {
    static PV: Cell<Pv> = const { Cell::new(NONE) };
    /// Outline strips in client coordinates (zones::outlines).
    static STRIPS: RefCell<Vec<Rect>> = const { RefCell::new(Vec::new()) };
}

/// SM_*VIRTUALSCREEN: the bounding box of all monitors.
pub fn virtual_screen() -> Rect {
    let (x, y) = (metric(SM_XVIRTUALSCREEN, 0), metric(SM_YVIRTUALSCREEN, 0));
    Rect::new(x, y, x + metric(SM_CXVIRTUALSCREEN, 0), y + metric(SM_CYVIRTUALSCREEN, 0))
}

/// Creates the (hidden) preview over `bounds`: opacity 1..=254 translucent
/// fill, 255 opaque, 0 outlines only (window region). Colours are COLORREFs.
pub fn preview_create(bounds: Rect, opacity: u8, fill: u32, line: u32, strips: Vec<Rect>) -> bool {
    preview_destroy();
    // SAFETY: plain calls; the class struct, its static name and the module handle outlive RegisterClassExW.
    let (h, pv) = unsafe {
        let hinst = GetModuleHandleW(null());
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(preview_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: w!("AltSnapRs-Zones"), // app::ZONES_CLASS
            ..Default::default()
        };
        RegisterClassExW(&wc); // fails harmlessly once registered
        let pv = Pv {
            hwnd: 0,
            fill: if opacity != 0 { CreateSolidBrush(fill) as isize } else { 0 },
            line: CreateSolidBrush(line) as isize,
            opacity,
        };
        PV.set(pv);
        STRIPS.set(strips);
        let layered = if opacity != 0 && opacity != 255 { WS_EX_LAYERED } else { 0 };
        let ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | layered;
        let h = CreateWindowExW(ex, wc.lpszClassName, null(), WS_POPUP, bounds.left, bounds.top, bounds.w(), bounds.h(), null_mut(), null_mut(), hinst, null());
        (h, pv)
    };
    if h.is_null() {
        preview_destroy(); // frees the brushes
        return false;
    }
    PV.set(Pv { hwnd: h as isize, ..pv });
    let h = Hwnd::of(h);
    if pv.opacity != 0 && pv.opacity != 255 {
        super::set_layered_attrs(h, 0, pv.opacity, LWA_ALPHA);
    }
    if pv.opacity == 0 {
        set_region(h);
    }
    true
}

/// Destroys the preview (and its timer) and frees its GDI objects and strips.
pub fn preview_destroy() {
    let pv = PV.replace(NONE);
    // SAFETY: the handles were created by preview_create on this thread and are dropped from PV first, so nothing uses them afterwards.
    unsafe {
        if pv.hwnd != 0 {
            DestroyWindow(pv.hwnd as HWND);
        }
        for b in [pv.fill, pv.line] {
            if b != 0 {
                DeleteObject(b as HBRUSH);
            }
        }
    }
    drop(STRIPS.take());
}

pub fn preview_exists() -> bool {
    PV.get().hwnd != 0
}

/// Shows it just below `after` (NULL: on top) without activating it.
pub fn preview_show(after: Hwnd) {
    let h = PV.get().hwnd;
    if h != 0 {
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW;
        super::set_window_pos(Hwnd::from_isize(h), after, crate::geom::Xywh::default(), flags);
        // A new window has no content yet (no class brush): paint it now, not after the queue drains.
        // SAFETY: a window of this thread; UpdateWindow only sends it WM_PAINT.
        unsafe { UpdateWindow(h as HWND) };
    }
}

/// New bounds after a display change.
pub fn preview_set_bounds(r: Rect) {
    let h = PV.get().hwnd;
    if h != 0 {
        super::set_window_pos(Hwnd::from_isize(h), Hwnd::NULL, crate::geom::Xywh { x: r.left, y: r.top, w: r.w(), h: r.h() }, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// New outlines (layout changed); repaints.
pub fn preview_set_strips(strips: Vec<Rect>) {
    let pv = PV.get();
    if pv.hwnd == 0 {
        return;
    }
    STRIPS.set(strips);
    let h = Hwnd::from_isize(pv.hwnd);
    if pv.opacity == 0 {
        set_region(h);
    }
    // SAFETY: a window of this thread; a null rect means the whole client area.
    unsafe { InvalidateRect(h.raw(), null(), 0) };
}

/// (Re)starts the hide timer; false without a preview.
pub fn preview_set_timer(ms: u32) -> bool {
    let h = PV.get().hwnd;
    // SAFETY: a window of this thread, no TIMERPROC (WM_TIMER goes to preview_proc).
    h != 0 && unsafe { SetTimer(h as HWND, TIMER_ID, ms, None) } != 0
}

/// Outline-only style: the window is clipped to the strips.
fn set_region(h: Hwnd) {
    // SAFETY: regions are created and combined here; SetWindowRgn owns `rgn` on success, else it is deleted.
    unsafe {
        let rgn = CreateRectRgn(0, 0, 0, 0);
        if rgn.is_null() {
            return;
        }
        STRIPS.with_borrow(|s| {
            for r in s {
                let t = CreateRectRgn(r.left, r.top, r.right, r.bottom);
                CombineRgn(rgn, rgn, t, RGN_OR);
                DeleteObject(t);
            }
        });
        if SetWindowRgn(h.raw(), rgn, 1) == 0 {
            DeleteObject(rgn);
        }
    }
}

fn paint(h: HWND) {
    let pv = PV.get();
    let mut ps = PAINTSTRUCT::default();
    // SAFETY: Begin/EndPaint pair on the window being painted; the brushes live as long as PV holds them.
    unsafe {
        let dc = BeginPaint(h, &mut ps);
        if !dc.is_null() {
            if pv.fill != 0 {
                FillRect(dc, &ps.rcPaint, pv.fill as HBRUSH);
            }
            STRIPS.with(|s| {
                if let Ok(s) = s.try_borrow() {
                    for r in s.iter() {
                        FillRect(dc, &to_rect(*r), pv.line as HBRUSH);
                    }
                }
            });
        }
        EndPaint(h, &ps);
    }
}

unsafe extern "system" fn preview_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => paint(h),
        WM_ERASEBKGND => return 1, // WM_PAINT fills everything
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
        WM_DPICHANGED => {} // spans every monitor: never let a DPI change resize it
        // Clicked, or the show-on-change time is over: it goes away.
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => crate::zone_ui::on_preview_end(),
        WM_TIMER if wp == TIMER_ID => crate::zone_ui::on_preview_end(),
        // SAFETY: forwarding the arguments the system gave us.
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    0
}
