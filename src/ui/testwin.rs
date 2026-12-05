//! Test Windows (config.c TestWindowProc, class `AltSnap-Test`): normal
//! resizable windows that draw AltSnap's resize regions and log the last 16
//! input events; F11 toggles a borderless full-screen state (the FullScreen
//! test bed), Ctrl+N opens another. They are also the zone-layout editor:
//! SaveLayout stores their rects as `[Zones]` entries.
#![forbid(unsafe_code)]

use crate::feedback::mul_div;
use crate::geom::{Pt, Rect, Xywh};
use crate::lang::{self, strip_accel, Sid};
use crate::win::ui::{self as wui, Paint};
use crate::win::{self, Hwnd};
use crate::zones;
use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_F11};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const LINES: usize = 16;
const LINE_MAX: usize = 47;

#[derive(Default)]
struct State {
    h: isize,
    log: [String; LINES],
    /// Next line to write (the oldest one).
    idx: usize,
    /// (wParam, lParam) of the last key message, for repeats.
    prev: (usize, u32),
    set: Settings,
    /// GWL_STYLE before F11 (0: not full screen).
    saved_style: u32,
}

/// The ini values a Test Window draws with.
#[derive(Clone, Copy, Default)]
struct Settings {
    cf: i32,
    sf: i32,
    mode: u8,
    gap: i32,
    zones_help: bool,
}

thread_local! {
    static WINS: RefCell<Vec<State>> = const { RefCell::new(Vec::new()) };
}
/// Open Test Windows, for other threads (the tray grays Save / Close all at 0).
pub static OPEN: AtomicUsize = AtomicUsize::new(0);

pub fn count() -> usize {
    WINS.with_borrow(Vec::len)
}

/// Borrow `h`'s state briefly. Never call Win32 that sends a message to a
/// Test Window inside `f` (the re-entered procedure borrows too).
fn with<R>(h: Hwnd, f: impl FnOnce(&mut State) -> R) -> Option<R> {
    WINS.with_borrow_mut(|w| w.iter_mut().find(|s| s.h == h.as_isize()).map(f))
}

/// Read with no borrow held (a failing ini may show a message box).
fn read_settings() -> Settings {
    let cf = super::num("General", "CenterFraction", 24).clamp(0, 100);
    Settings {
        cf,
        sf: match super::num("General", "SidesFraction", 255) {
            255 => cf,
            v => v.clamp(0, 100),
        },
        mode: super::num("General", "ResizeCenter", 1) as u8,
        gap: super::num("Advanced", "SnapGap", 0).clamp(-128, 127),
        zones_help: super::num("Zones", "UseZones", 0) & 1 != 0,
    }
}

/// A new Test Window; `at` = the visible (DWM) rect it gets (CONTRACT: the
/// zone editor passes the zone deflated by SnapGap).
pub fn new_window(at: Option<Rect>) -> Option<Hwnd> {
    let title = strip_accel(&lang::tr(Sid::AdvancedTestWindow));
    let h = wui::create_test_window(&title, wui::small_icon())?;
    if let Some(v) = at {
        let bd = win::borders(h);
        let pos = Xywh { x: v.left - bd.left, y: v.top - bd.top, w: v.w() + bd.left + bd.right, h: v.h() + bd.top + bd.bottom };
        win::set_window_pos(h, Hwnd::NULL, pos, SWP_NOZORDER | SWP_NOACTIVATE);
    }
    Some(h)
}

/// After Apply: new fractions / mode, repaint.
pub fn refresh_all() {
    let set = read_settings();
    let hs: Vec<isize> = WINS.with_borrow_mut(|w| {
        w.iter_mut().for_each(|s| s.set = set);
        w.iter().map(|s| s.h).collect()
    });
    for h in hs {
        wui::invalidate(Hwnd::from_isize(h), None);
    }
}

pub fn close_all() {
    for h in WINS.with_borrow(|w| w.iter().map(|s| s.h).collect::<Vec<_>>()) {
        win::post(Hwnd::from_isize(h), WM_CLOSE, 0, 0);
    }
}

/// Tray "Save test windows as snap layout": after confirmation, replaces
/// layout `n`'s zones by the visible Test Windows (top first) and closes them.
pub fn save_layout(n: u8) {
    let n = n.min(9);
    if count() == 0 {
        return; // nothing to save: never erase a layout for an empty one
    }
    let l = lang::current();
    let name = strip_accel(l.tr(Sid::MenuSnapLayout));
    let rez = match zones::layout_rez(n.into()) {
        Some((w, h)) => format!("({w}:{h})"),
        None => l.tr(Sid::MenuEmptyZone).to_string(), // "(empty)": strip_accel would drop it all
    };
    let text = format!("{}\n\n{name}{}  {rez}", l.tr(Sid::MiscZoneConfirmation), n + 1);
    drop(l);
    if super::msg_box(Hwnd::NULL, &text, MB_OKCANCEL) != IDOK {
        return;
    }
    super::WRITE_ERR.set(false);
    for line in win::ini_section(&super::ini_path(), "Zones") {
        let key = line.split_once('=').map_or("", |(k, _)| k.trim());
        if is_zone_key(key, n) {
            super::write("Zones", key, None); // C wrote "", leaving empty keys behind
        }
    }
    let gap = super::num("Advanced", "SnapGap", 0).clamp(-128, 127);
    let mut rects = Vec::new();
    win::enum_windows(|h| {
        // Minimized ones would save a zone at -32000 (C did).
        if with(h, |_| ()).is_some() && win::is_window_visible(h) && !win::is_iconic(h) {
            if let Some(r) = win::visible_rect(h) {
                rects.push(super::inflate(r, gap));
            }
            win::post(h, WM_CLOSE, 0, 0);
        }
        true
    });
    for (i, r) in rects.into_iter().enumerate() {
        super::write("Zones", &zones::zone_key(n.into(), i), Some(&super::rect_str(r)));
    }
    if super::num("Zones", "MaxLayouts", 4) > 0 {
        super::write("Zones", "LayoutNumber", Some(&n.to_string()));
    }
    super::reload();
}

/// `AltSnap-Test` window procedure (UI thread).
pub(crate) fn on_message(h: Hwnd, msg: u32, wp: usize, lp: isize) -> Option<isize> {
    match msg {
        WM_CREATE => {
            let s = State { h: h.as_isize(), set: read_settings(), ..State::default() };
            WINS.with_borrow_mut(|w| w.push(s));
            OPEN.fetch_add(1, Relaxed);
        }
        WM_DESTROY => {
            let n = WINS.with_borrow_mut(|w| {
                let n = w.len();
                w.retain(|s| s.h != h.as_isize());
                n - w.len()
            });
            OPEN.fetch_sub(n, Relaxed);
        }
        WM_KEYDOWN if wp == usize::from(b'N') && win::key_state(VK_CONTROL as u8) & 0x8000 != 0 => {
            new_window(None);
            return Some(0);
        }
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
            if msg == WM_KEYDOWN && wp == usize::from(VK_F11) {
                toggle_full_screen(h);
            }
            log_key(h, wp, lp as u32);
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_XBUTTONDOWN | WM_XBUTTONUP
        | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            add_line(h, mouse_line(msg, wp, lp), (0, 0));
        }
        WM_MOVE | WM_SIZE => {
            let gap = with(h, |s| s.set.gap).unwrap_or(0);
            if let Some(r) = win::visible_rect(h) {
                let t = title(&lang::tr(Sid::AdvancedTestWindow), super::inflate(r, gap));
                wui::set_window_text(h, &t);
            }
        }
        WM_ERASEBKGND => return Some(1), // WM_PAINT fills the background
        WM_PAINT => {
            paint(h);
            return Some(0);
        }
        _ => {}
    }
    None
}

fn toggle_full_screen(h: Hwnd) {
    let cur = win::style(h);
    let saved = with(h, |s| std::mem::take(&mut s.saved_style)).unwrap_or(0);
    if saved != 0 {
        if saved & WS_MAXIMIZE == 0 {
            wui::send_sys_command(h, SC_RESTORE);
        }
        let keep_max = if cur & WS_MAXIMIZE == 0 { !WS_MAXIMIZE } else { u32::MAX };
        wui::set_frame_style(h, (saved & keep_max) | WS_CAPTION | WS_THICKFRAME);
    } else {
        with(h, |s| s.saved_style = cur);
        wui::set_frame_style(h, cur & !(WS_CAPTION | WS_THICKFRAME));
        wui::send_sys_command(h, SC_MAXIMIZE);
    }
}

fn log_key(h: Hwnd, wp: usize, lp: u32) {
    let repeat = lp & 1 << 30 != 0 && with(h, |s| s.prev == (wp, lp)).unwrap_or(false);
    if repeat {
        // Held key: one more dot on its line.
        let changed = with(h, |s| {
            let line = &mut s.log[(s.idx + LINES - 1) % LINES];
            (line.chars().count() < LINE_MAX).then(|| line.push('.')).is_some()
        });
        if changed == Some(true) {
            invalidate_log(h, true);
        }
        return;
    }
    add_line(h, key_line(wp, lp, &wui::key_name(lp as i32)), (wp, lp));
}

/// `prev`: the key message of the line, (0, 0) for mouse lines (a held key
/// after a click starts a new line instead of adding dots to the click's).
fn add_line(h: Hwnd, line: String, prev: (usize, u32)) {
    with(h, |s| {
        s.log[s.idx] = line.chars().take(LINE_MAX).collect();
        s.idx = (s.idx + 1) % LINES;
        s.prev = prev;
    });
    invalidate_log(h, false);
}

/// Line height of the 11 pt log font at the window's DPI.
fn line_height(dpi: u32) -> i32 {
    let lf = -mul_div(11, dpi as i32, 72);
    -(lf + lf / 8)
}

fn invalidate_log(h: Hwnd, last_line_only: bool) {
    let l = line_height(win::dpi_for_window(h));
    let c = wui::client_rect(h);
    let top = c.bottom - l * if last_line_only { 1 } else { LINES as i32 };
    wui::invalidate(h, Some(Rect::new(l / 2, top, c.right, c.bottom)));
}

fn paint(h: Hwnd) {
    let Some(p) = Paint::begin(h) else { return };
    let Some(wr) = win::window_rect(h) else { return };
    let o = wui::client_origin(h);
    let c = wui::client_rect(h);
    let l = line_height(win::dpi_for_window(h));
    let help = lang::tr(Sid::MiscZoneTestWinHelp);
    WINS.with_borrow(|w| {
        let Some(s) = w.iter().find(|s| s.h == h.as_isize()) else { return };
        let g = geometry(wr.w(), wr.h(), s.set.cf, s.set.sf, s.set.mode);
        let mv = |r: Rect| Rect::new(r.left + o.x, r.top + o.y, r.right + o.x, r.bottom + o.y);
        let mvp = |q: Pt| Pt { x: q.x + o.x, y: q.y + o.y };
        if let Some(r) = g.center {
            p.rect(mv(r));
        }
        p.segments(&g.segs.iter().map(|&(a, b)| (mvp(a), mvp(b))).collect::<Vec<_>>());
        if let Some(r) = g.dotted {
            p.dotted_rect(mv(r));
        }
        for i in 0..LINES {
            let line = &s.log[(s.idx + i) % LINES];
            p.text(line, Rect::new(l / 2, c.bottom - l * (LINES - i) as i32, c.right, c.bottom));
        }
        if s.set.zones_help {
            p.text(&help, Rect::new(l / 2, l / 2, c.right, c.bottom - l * LINES as i32));
        }
    });
}

// ------------------------------------------------------------ pure

/// What a Test Window draws, relative to its window rect (w x h).
#[derive(Debug, PartialEq)]
struct Geo {
    /// Solid centre rectangle (not in "closest side" mode 3).
    center: Option<Rect>,
    segs: Vec<(Pt, Pt)>,
    /// Dotted centre rectangle (mode 3).
    dotted: Option<Rect>,
}

/// The resize regions for CenterFraction `cf`, SidesFraction `sf` (percent)
/// and ResizeCenter `mode` (config.c TestWindowProc WM_PAINT).
fn geometry(w: i32, h: i32, cf: i32, sf: i32, mode: u8) -> Geo {
    let p = |x, y| Pt { x, y };
    let (cw, ch, sw, sh) = (w * cf / 100, h * cf / 100, w * sf / 100, h * sf / 100);
    let (kw, kh) = (cw.max(sw), ch.max(sh));
    let center = Rect::new((w - cw) / 2, (h - ch) / 2, (w + cw) / 2 + 1, (h + ch) / 2 + 1);
    let mut segs = vec![
        (p(0, (h - sh) / 2), p((w - kw) / 2, (h - sh) / 2)),
        (p(0, (h + sh) / 2), p((w - kw) / 2, (h + sh) / 2)),
        (p((w + kw) / 2, (h - sh) / 2), p(w, (h - sh) / 2)),
        (p((w + kw) / 2, (h + sh) / 2), p(w, (h + sh) / 2)),
        (p((w - sw) / 2, 0), p((w - sw) / 2, (h - kh) / 2)),
        (p((w + sw) / 2, 0), p((w + sw) / 2, (h - kh) / 2)),
        (p((w - sw) / 2, (h + kh) / 2), p((w - sw) / 2, h)),
        (p((w + sw) / 2, (h + kh) / 2), p((w + sw) / 2, h)),
    ];
    if cf < sf {
        segs.extend([
            (p((w - kw) / 2, (h - sh) / 2), p((w - cw) / 2, (h - ch) / 2)),
            (p((w + kw) / 2, (h - sh) / 2), p((w + cw) / 2, (h - ch) / 2)),
            (p((w - sw) / 2, (h + kh) / 2), p((w - cw) / 2, (h + ch) / 2)),
            (p((w + sw) / 2, (h + kh) / 2), p((w + cw) / 2, (h + ch) / 2)),
        ]);
    }
    if mode == 3 {
        segs.extend([
            (p((w - cw) / 2, (h - ch) / 2), p((w + cw) / 2, (h + ch) / 2)),
            (p((w - cw) / 2, (h + ch) / 2), p((w + cw) / 2, (h - ch) / 2)),
        ]);
        Geo { center: None, segs, dotted: Some(center) }
    } else {
        Geo { center: Some(center), segs, dotted: None }
    }
}

fn title(label: &str, r: Rect) -> String {
    format!("{}: {} ({}x{})", strip_accel(label), super::rect_str(r), r.w(), r.h())
}

/// "vK=73 D sC=3E, LP=3E0001, F4"; U = released (bit 31), R = repeat (bit 30).
fn key_line(wp: usize, lp: u32, name: &str) -> String {
    let state = if lp & 1 << 31 != 0 {
        "U"
    } else if lp & 1 << 30 != 0 {
        "R"
    } else {
        "D"
    };
    let mut s = format!("vK={:X} {state} sC={:X}, LP={lp:X}", wp as u8, (lp >> 16) & 0xFF);
    if !name.is_empty() {
        s.push_str(", ");
        s.push_str(name);
    }
    s
}

/// "LClick D (10, -2), WP=1", "Wheel -120 (500, 300), WP=FF880000".
fn mouse_line(msg: u32, wp: usize, lp: isize) -> String {
    let x2 = if (wp >> 16) & 0xFFFF == 1 { "XClick 1" } else { "XClick 2" };
    let what = match msg {
        WM_LBUTTONDOWN => "LClick D",
        WM_LBUTTONUP => "LClick U",
        WM_RBUTTONDOWN => "RClick D",
        WM_RBUTTONUP => "RClick U",
        WM_MBUTTONDOWN => "MClick D",
        WM_MBUTTONUP => "MClick U",
        WM_XBUTTONDOWN | WM_XBUTTONUP => x2,
        WM_MOUSEWHEEL => "Wheel",
        _ => "HWheel",
    };
    let mut s = what.to_string();
    if matches!(msg, WM_XBUTTONDOWN | WM_XBUTTONUP) {
        s.push_str(if msg == WM_XBUTTONDOWN { " D" } else { " U" });
    }
    if matches!(msg, WM_MOUSEWHEEL | WM_MOUSEHWHEEL) {
        let d = ((wp >> 16) & 0xFFFF) as u16 as i16;
        s.push_str(&format!(" {}{}", if d >= 0 { '+' } else { '-' }, d.unsigned_abs()));
    }
    let (x, y) = ((lp & 0xFFFF) as u16 as i16, ((lp >> 16) & 0xFFFF) as u16 as i16);
    s.push_str(&format!(" ({x}, {y}), WP={wp:X}"));
    s
}

/// Is `key` a zone of layout `n` (case-insensitive)?
fn is_zone_key(key: &str, n: u8) -> bool {
    let prefix = zones::zone_key(n.into(), 0);
    let prefix = &prefix[..prefix.len() - 1];
    key.len() > prefix.len()
        && key.is_char_boundary(prefix.len())
        && key[..prefix.len()].eq_ignore_ascii_case(prefix)
        && key[prefix.len()..].bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regions() {
        let g = geometry(100, 100, 24, 24, 1);
        assert_eq!(g.center, Some(Rect::new(38, 38, 63, 63)));
        assert_eq!((g.segs.len(), g.dotted), (8, None));
        assert_eq!(geometry(100, 100, 24, 50, 1).segs.len(), 12);
        let g = geometry(100, 100, 24, 24, 3);
        assert_eq!((g.center, g.segs.len(), g.dotted), (None, 10, Some(Rect::new(38, 38, 63, 63))));
    }

    #[test]
    fn zone_keys() {
        assert!(is_zone_key("zone12", 0) && !is_zone_key("AZone1", 0) && !is_zone_key("Zone", 0));
        assert!(is_zone_key("BZone0", 2) && !is_zone_key("Zone0", 2) && !is_zone_key("BZoneX", 2));
    }

    #[test]
    fn log_lines() {
        assert_eq!(key_line(0x73, 0x003E_0001, "F4"), "vK=73 D sC=3E, LP=3E0001, F4");
        assert_eq!(key_line(0x41, 0xC01E_0001, ""), "vK=41 U sC=1E, LP=C01E0001");
        assert_eq!(key_line(0x41, 0x401E_0001, "A"), "vK=41 R sC=1E, LP=401E0001, A");
        assert_eq!(mouse_line(WM_LBUTTONDOWN, 1, (0xFFFE << 16) | 10), "LClick D (10, -2), WP=1");
        assert_eq!(mouse_line(WM_MOUSEWHEEL, 0xFF88_0000, (300 << 16) | 500), "Wheel -120 (500, 300), WP=FF880000");
        assert_eq!(mouse_line(WM_XBUTTONUP, 0x2_0000, 0), "XClick 2 U (0, 0), WP=20000");
        assert_eq!(title("Test &Window", Rect::new(0, 0, 640, 480)), "Test Window: 0,0,640,480, (640x480)");
        assert_eq!(line_height(96), 16);
    }
}
