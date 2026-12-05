//! Always-on-top indicator ("pin", TopmostIndicator=1, hooks.c:4159-4398):
//! a small PinColor square on the caption of a window AltSnap made topmost,
//! left of its caption buttons. Left click: unpin; right click: menu of the
//! topmost windows. The pin goes (and its owner stops being topmost) when the
//! owner closes, hides or loses topmost. Main thread only (they are our
//! windows); other threads use `app::post`.
#![forbid(unsafe_code)]

use crate::geom::{is_fullscreen_rect, Xywh};
use crate::win::{self, input, pinwin, wm, wnd, Hwnd};
use crate::{actions, hooks, winlist};
use std::cell::RefCell;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SM_CXBORDER, SM_CXFIXEDFRAME, SM_CXSIZE, SM_CXSIZEFRAME, SM_CYFIXEDFRAME, SM_CYSIZE, SM_CYSIZEFRAME, SPI_SETNONCLIENTMETRICS, SWP_NOACTIVATE,
    SWP_NOOWNERZORDER, SWP_NOSENDCHANGING, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, WM_DESTROY, WM_LBUTTONUP, WM_PAINT, WM_RBUTTONUP,
    WM_SETTINGCHANGE, WM_TIMER, WS_CAPTION, WS_EX_CONTEXTHELP, WS_EX_TOPMOST, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
};

const TIMER: usize = 1;
/// How long a new pin waits for its owner to become topmost (a busy app applies it late).
const PENDING_MS: u32 = 10_000;

#[derive(Clone, Copy, Debug)]
struct Pin {
    pin: Hwnd,
    owner: Hwnd,
    /// Owner style and DPI the offsets were computed for, and the (right, top) offsets.
    cache: Option<(u32, u32, i32, i32)>,
    /// Hidden by us: not placed yet, or owner minimized, cloaked (other desktop) or fullscreen.
    hidden: bool,
    /// Tick count at creation while the owner has not shown topmost yet, else None.
    pending: Option<u32>,
}

thread_local! {
    static PINS: RefCell<Vec<Pin>> = const { RefCell::new(Vec::new()) };
}

// Borrows of PINS never span a Win32 call: the pin's messages come back
// into `on_message` synchronously.

/// Pin `owner` (TopmostIndicator=1, after AlwaysOnTop made it topmost). Main thread.
pub fn create(owner: Hwnd) {
    let c = hooks::conf();
    if !c.act.topmost_indicator || !win::is_window(owner) || PINS.with_borrow(|v| v.iter().any(|p| p.owner == owner)) {
        return;
    }
    let Some(pin) = pinwin::create() else { return };
    PINS.with_borrow_mut(|v| v.push(Pin { pin, owner, cache: None, hidden: true, pending: Some(win::tick()) }));
    // First placement after one period: the topmost change is asynchronous.
    win::set_timer(pin, TIMER, c.act.pin_rate);
}

/// Remove the pin of `owner`, if any. Main thread.
pub fn destroy_for(owner: Hwnd) {
    if let Some(pin) = PINS.with_borrow(|v| v.iter().find(|p| p.owner == owner).map(|p| p.pin)) {
        pinwin::destroy(pin);
    }
}

/// hooks::disable and exit: removes every pin (and the topmost state of their
/// owners, like C). Main thread.
pub fn destroy_all() {
    let pins: Vec<Hwnd> = PINS.with_borrow(|v| v.iter().map(|p| p.pin).collect());
    pins.into_iter().for_each(pinwin::destroy);
}

/// Pin window procedure body (called by win/pinwin.rs). Main thread.
pub fn on_message(h: Hwnd, msg: u32, wp: usize, _lp: isize) -> Option<isize> {
    match msg {
        WM_TIMER if wp == TIMER => tick(h),
        WM_PAINT => {
            let c = hooks::conf();
            pinwin::paint(h, c.act.pin_color, c.act.pin_char);
        }
        WM_LBUTTONUP => pinwin::destroy(h),
        WM_RBUTTONUP => winlist::track_topmost(win::cursor_pos()),
        WM_SETTINGCHANGE if wp == SPI_SETNONCLIENTMETRICS as usize => {
            PINS.with_borrow_mut(|v| v.iter_mut().filter(|p| p.pin == h).for_each(|p| p.cache = None));
            return None;
        }
        WM_DESTROY => {
            win::kill_timer(h, TIMER);
            let o = PINS.with_borrow(|v| v.iter().find(|p| p.pin == h).map_or(Hwnd::NULL, |p| p.owner));
            PINS.with_borrow_mut(|v| v.retain(|p| p.pin != h));
            // Indicator turned off (hooks::enable): only the pin goes, the owner stays topmost.
            if hooks::conf().act.topmost_indicator && !o.is_null() && win::is_window(o) && win::exstyle(o) & WS_EX_TOPMOST != 0 {
                actions::set_level(o, Hwnd::NOTOPMOST);
            }
            return None;
        }
        _ => return None,
    }
    Some(0)
}

/// WM_TIMER: follow the owner, or go away with its topmost state.
fn tick(h: Hwnd) {
    let Some(p) = PINS.with_borrow(|v| v.iter().find(|p| p.pin == h).copied()) else { return };
    let o = p.owner;
    let ex = win::exstyle(o);
    let alive = win::is_window(o) && win::is_window_visible(o) && ex & WS_EX_TOPMOST != 0;
    // An owner busy when AlwaysOnTop ran applies the asynchronous topmost change late: wait for it.
    if !alive && win::is_window(o) && p.pending.is_some_and(|t| win::tick().wrapping_sub(t) < PENDING_MS) {
        return;
    }
    let Some(rc) = win::window_rect(o).filter(|_| alive) else {
        pinwin::destroy(h);
        return;
    };
    let st = win::style(o);
    let mon = win::monitor_of(o);
    // C kept the pin over a fullscreen owner and on other virtual desktops.
    let hide = win::is_iconic(o) || wnd::is_cloaked(o) || is_fullscreen_rect(st, win::is_zoomed(o), rc, mon.full);
    if hide && !p.hidden {
        win::show_window(h, SW_HIDE);
    }
    let mut cache = p.cache;
    if !hide {
        // Not a Win32 owned window (pinwin::create): restack it right above `o` here.
        let above = win::prev(o);
        let (after, z) = if above == h { (Hwnd::NULL, SWP_NOZORDER) } else if above.is_null() { (Hwnd::TOPMOST, 0) } else { (above, 0) };
        // Shown by SetWindowPos, not ShowWindow, which would wait on the owner's app.
        let show = if p.hidden { SWP_SHOWWINDOW } else { 0 };
        let f = z | show | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOSENDCHANGING;
        let dpi = match wm::monitor_dpi(mon.handle) {
            0 => win::dpi_for_window(h),
            d => d,
        };
        match cache {
            Some((s, d, right, top)) if s == st && d == dpi => {
                win::set_window_pos(h, after, Xywh { x: rc.right - right, y: rc.top + top, w: 0, h: 0 }, f | SWP_NOSIZE);
            }
            _ => {
                let m = |i| win::metric(i, dpi);
                let met = PinMetrics {
                    size: (m(SM_CXSIZE), m(SM_CYSIZE)),
                    sizeframe: (m(SM_CXSIZEFRAME), m(SM_CYSIZEFRAME)),
                    fixedframe: (m(SM_CXFIXEDFRAME), m(SM_CYFIXEDFRAME)),
                    border_x: m(SM_CXBORDER),
                };
                let cap_w = input::caption_buttons_rect(o).map(|b| b.w());
                let (right, top, w, hh) = pin_layout(st, ex, cap_w, &met);
                cache = Some((st, dpi, right, top));
                win::set_window_pos(h, after, Xywh { x: rc.right - right, y: rc.top + top, w, h: hh }, f);
            }
        }
    }
    PINS.with_borrow_mut(|v| {
        if let Some(q) = v.iter_mut().find(|q| q.pin == h) {
            (q.cache, q.hidden, q.pending) = (cache, hide, None);
        }
    });
}

/// System metrics of the pin layout at one DPI: caption button size,
/// sizing frame, fixed frame, border width.
#[derive(Clone, Copy, Debug, Default)]
pub struct PinMetrics {
    pub size: (i32, i32),
    pub sizeframe: (i32, i32),
    pub fixedframe: (i32, i32),
    pub border_x: i32,
}

/// (right offset from the owner's right edge, top offset, width, height) of
/// the pin (hooks.c:4227): one caption button minus 2 px, left of the caption
/// buttons, inside the frame. `cap_w`: width of the caption buttons from DWM;
/// 0 counts as unknown (custom-caption apps report 0 and C covered their
/// close button), then the buttons are counted from the style.
pub fn pin_layout(style: u32, ex: u32, cap_w: Option<i32>, m: &PinMetrics) -> (i32, i32, i32, i32) {
    let (bdx, bdy) = if style & WS_THICKFRAME != 0 {
        m.sizeframe
    } else if style & WS_CAPTION != 0 {
        m.fixedframe
    } else {
        (0, 0)
    };
    let capw = cap_w.filter(|&w| w > 0).unwrap_or_else(|| {
        let minmax = style & (WS_MINIMIZEBOX | WS_MAXIMIZEBOX);
        let n = if style & (WS_SYSMENU | WS_CAPTION) == (WS_SYSMENU | WS_CAPTION) {
            1 + 2 * i32::from(minmax != 0) + i32::from(ex & WS_EX_CONTEXTHELP != 0 && minmax != (WS_MINIMIZEBOX | WS_MAXIMIZEBOX))
        } else {
            0
        };
        n * m.size.0
    });
    let (w, h) = (m.size.0 - 2, m.size.1 - 2);
    (capw + w + bdx + 2 * m.border_x, bdy + 1, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: PinMetrics = PinMetrics { size: (36, 23), sizeframe: (4, 4), fixedframe: (3, 3), border_x: 1 };
    const OVERLAPPED: u32 = 0x00CF_0000;

    #[test]
    fn layout_from_dwm_width() {
        assert_eq!(pin_layout(OVERLAPPED, 0, Some(138), &M), (138 + 34 + 4 + 2, 5, 34, 21));
    }

    #[test]
    fn layout_counts_buttons_when_dwm_says_zero() {
        let three = (108 + 34 + 4 + 2, 5, 34, 21);
        assert_eq!(pin_layout(OVERLAPPED, 0, Some(0), &M), three);
        assert_eq!(pin_layout(OVERLAPPED, 0, None, &M), three);
        // Caption + system menu + context help, no min/max: close and help buttons, fixed frame.
        assert_eq!(pin_layout(WS_CAPTION | WS_SYSMENU, WS_EX_CONTEXTHELP, None, &M), (72 + 34 + 3 + 2, 4, 34, 21));
        // Help is not drawn next to both min and max.
        assert_eq!(pin_layout(OVERLAPPED, WS_EX_CONTEXTHELP, None, &M), three);
    }

    #[test]
    fn layout_without_caption() {
        const POPUP: u32 = 0x8000_0000;
        assert_eq!(pin_layout(POPUP, 0, None, &M), (34 + 2, 1, 34, 21));
    }
}
