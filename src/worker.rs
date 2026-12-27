//! Movement thread: does everything that can block on another program
//! (SetWindowPos, WM_GETMINMAXINFO, ...) so the input hooks always return fast.
//! Port of MouseMoveNow / AeroMoveSnap / MoveWindowNow / FinishMovement with
//! the movement extras: hollow frame (FullWin=0), MoveTrans, StickyResize,
//! SmartAero, AeroResizeSnap, AutoRemaximize, MDI, speed meter, SnapGap,
//! IgnoreMinMaxInfo, SSizeMove. Other modules run one-shot work here with `run(closure)`.
#![forbid(unsafe_code)]

use crate::action::{Ac, Action, Ctx};
use crate::config::Config;
use crate::geom::*;
use crate::mdi::{self, Mdi};
use crate::speed::{Pace, SpeedMeter};
use crate::sticky::{self, Neighbor};
use crate::win::{self, overlay, wm, Hwnd, Prop};
use crate::{corner, feedback, movetrans, smart, zone_move, zone_ui, zones};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_CONTROL;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SC_MAXIMIZE, SC_RESTORE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOSENDCHANGING, SWP_NOSIZE, SWP_NOZORDER, SW_MAXIMIZE,
    SW_RESTORE, WMSZ_BOTTOM, WMSZ_BOTTOMLEFT, WMSZ_BOTTOMRIGHT, WMSZ_LEFT, WMSZ_RIGHT, WMSZ_TOP, WMSZ_TOPLEFT, WMSZ_TOPRIGHT, WS_CAPTION,
    WS_EX_MDICHILD, WS_EX_NOACTIVATE, WS_THICKFRAME,
};

/// Current snap mode (AutoSnap, toggled by Shift and Space). Owned by the hook thread,
/// which copies it into every Move.
pub static SNAP: AtomicU8 = AtomicU8::new(2);
/// A real Ctrl key is down (written by the hook thread, read here and by zones).
pub static CTRL: AtomicBool = AtomicBool::new(false);
/// Raw cursor position of the last mouse move during a drag (`Pt::pack`),
/// written by the hook for the speed meter.
pub static LAST_PT: AtomicU64 = AtomicU64::new(0);

/// What the hook already knows about the target when a drag starts (from `gate::Target`).
#[derive(Clone, Copy, Debug, Default)]
pub struct StartInfo {
    /// `gate::Target::resizable`.
    pub resizable: u8,
    /// SSizeMove list: no WM_ENTERSIZEMOVE / WM_EXITSIZEMOVE / WM_SIZING.
    pub ssizemove: bool,
    pub fullscreen: bool,
    pub maximized: bool,
    pub mdi_client: Option<Hwnd>,
    /// Resize edges and grab offset chosen by the hook (rx, ry, offset), so the
    /// cursor shape and the resize agree.
    pub edges: Option<(u8, u8, Pt)>,
}

pub enum Cmd {
    Start { hwnd: Hwnd, pt: Pt, action: Action, conf: Arc<Config>, info: StartInfo },
    /// `shift`: locks x in all-directions resize, picks top-half over maximize.
    Move { pt: Pt, snap: u8, shift: bool },
    /// End of the drag. `cancel` (Esc, disable): no commit, no AutoRemaximize.
    /// `shift`: Shift state at release.
    Finish { cancel: bool, shift: bool },
    /// Forward a click the hooks swallowed (logical mouse button index).
    Click { button: usize, pt: Pt, tick: u32 },
    /// A combo ran: the window stops following the cursor until Finish.
    Lock,
    /// Move drag + Resize button (MMMaximize&1): maximize / restore at `pt`.
    MaxCombo { pt: Pt },
    /// One-shot work from any module (actions, wheel, zones, shortcuts...).
    Run(Box<dyn FnOnce() + Send>),
}

static TX: OnceLock<Sender<Cmd>> = OnceLock::new();

pub fn spawn() {
    let (tx, rx) = channel();
    if TX.set(tx).is_ok() {
        let _ = std::thread::Builder::new().name("altsnap-worker".into()).spawn(move || work(&rx));
    }
}

pub fn send(c: Cmd) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(c);
    }
}

/// Runs `f` on the worker thread, after the commands already queued. Any
/// thread; never blocks.
pub fn run(f: impl FnOnce() + Send + 'static) {
    send(Cmd::Run(Box::new(f)));
}

fn work(rx: &Receiver<Cmd>) {
    let mut w = Worker::default();
    let mut pending = None;
    // The latest Move, while its frame is not due yet (`Pace`).
    let mut held: Option<(Pt, u8, bool)> = None;
    loop {
        let cmd = match pending.take() {
            Some(c) => Some(c),
            None => {
                // The speed meter needs a wake-up every AeroSpeedTau while a drag runs.
                let due = w.speed_due().into_iter().chain(held.and_then(|_| w.frame_due())).min();
                let next = match due {
                    Some(due) => rx.recv_timeout(due.saturating_duration_since(Instant::now())),
                    None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                match next {
                    Ok(c) => Some(c),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        };
        // Anything else runs after the Moves sent before it.
        if !matches!(cmd, None | Some(Cmd::Move { .. })) {
            if let Some((pt, snap, shift)) = held.take() {
                w.mouse_move(pt, snap, shift);
            }
        }
        match cmd {
            None => {}
            Some(Cmd::Move { mut pt, mut snap, mut shift }) => {
                // Only the latest cursor position matters: drop stale ones.
                while let Ok(next) = rx.try_recv() {
                    match next {
                        Cmd::Move { pt: p, snap: sn, shift: sh } => (pt, snap, shift) = (p, sn, sh),
                        other => {
                            pending = Some(other);
                            break;
                        }
                    }
                }
                held = Some((pt, snap, shift));
            }
            Some(Cmd::Start { hwnd, pt, action, conf, info }) => w.start(hwnd, pt, action, conf, info),
            Some(Cmd::Finish { cancel, shift }) => w.end(!cancel, shift),
            Some(Cmd::Click { button, pt, tick }) => {
                // Queued behind a slow window move: the user has moved on, a late click would land elsewhere.
                let p = win::cursor_pos();
                let t = win::double_click_size();
                if win::tick().wrapping_sub(tick) <= 250 && (p.x - pt.x).abs() <= t.x && (p.y - pt.y).abs() <= t.y {
                    win::send_click(button);
                }
            }
            Some(Cmd::Lock) => {
                if let Some(s) = w.s.as_mut() {
                    s.lock();
                }
            }
            Some(Cmd::MaxCombo { pt }) => w.max_combo(pt),
            Some(Cmd::Run(f)) => f(),
        }
        if let Some((pt, snap, shift)) = held.take_if(|_| w.take_frame()) {
            w.mouse_move(pt, snap, shift);
        }
        // Commands can arrive faster than AeroSpeedTau.
        w.speed_tick();
    }
}

// ------------------------------------------------------------ restore data (snap.c), shared helpers

pub(crate) fn restore_flag(h: Hwnd) -> u32 {
    let f = win::prop_get(h, Prop::Flag) as u32;
    // A window FancyZones placed counts as zone-snapped.
    if zones::fancy_zone() != 0 && win::prop_get(h, Prop::FzRestoreSize) != 0 { f | SNAPPED | SNZONE } else { f }
}
pub(crate) fn set_restore_flag(h: Hwnd, f: u32) {
    win::prop_set(h, Prop::Flag, f as usize);
}
/// (flag, width, height) saved before the window was snapped, rescaled if its
/// DPI changed; FancyZones' own restore size when we have none.
pub(crate) fn restore_data(h: Hwnd) -> (u32, i32, i32) {
    let wh = win::prop_get(h, Prop::Size);
    if wh == 0 {
        let fz = zones::fancy_zone();
        let v = if fz != 0 { win::prop_get(h, Prop::FzRestoreSize) as u64 } else { 0 };
        if v == 0 {
            return (0, 0, 0);
        }
        let (mut w, mut hh) = (v as u32 as i32, (v >> 32) as u32 as i32);
        let dpi = win::dpi_for_window(h) as i32;
        if fz != 2 && dpi != 0 {
            (w, hh) = (feedback::mul_div(w, dpi, 96), feedback::mul_div(hh, dpi, 96));
        }
        return (SNAPPED | SNZONE, w, hh);
    }
    let (mut w, mut hh) = (i32::from(wh as u16), i32::from((wh >> 16) as u16));
    let (dpi, odpi) = (win::dpi_for_window(h) as i32, win::prop_get(h, Prop::Dpi) as i32);
    if dpi != 0 && odpi != 0 && dpi != odpi {
        w = w * dpi / odpi;
        hh = hh * dpi / odpi;
    }
    (win::prop_get(h, Prop::Flag) as u32, w, hh)
}
/// `dpi`: the DPI `w` and `hh` are expressed in.
pub(crate) fn set_restore_data(h: Hwnd, w: i32, hh: i32, flag: u32, dpi: u32) {
    set_restore_flag(h, flag);
    win::prop_set(h, Prop::Size, usize::from(w as u16) | usize::from(hh as u16) << 16);
    win::prop_set(h, Prop::Dpi, dpi as usize);
}
pub(crate) fn clear_restore_data(h: Hwnd) {
    win::prop_remove(h, Prop::Flag);
    win::prop_remove(h, Prop::Size);
    win::prop_remove(h, Prop::Dpi);
    if zones::fancy_zone() != 0 {
        win::prop_remove(h, Prop::FzRestoreSize);
        win::prop_remove(h, Prop::FzZones);
    }
}
/// Resize branch with SmartAero&1: keep restore data of side- or zone-snapped
/// (and rolled) windows only.
pub(crate) fn clear_restore_on_resize(h: Hwnd) {
    if restore_flag(h) & (SNZONE | SNAPPEDSIDE | ROLLED) == 0 {
        clear_restore_data(h);
    }
}

/// Windows' own snap (Win+Arrow): normal but not at its rcNormalPosition size.
pub(crate) fn is_window_snapped(h: Hwnd) -> bool {
    match (win::placement(h), win::window_rect(h)) {
        (Some(p), Some(r)) => p.show_cmd() != SW_MAXIMIZE as u32 && (r.w() != p.normal().w() || r.h() != p.normal().h()),
        _ => false,
    }
}

/// IsAnySnapped with SmartAero off. Cheap, safe to call from the hook.
#[allow(dead_code)] // contract API (CONTRACT.md 4, S4)
pub fn is_any_snapped(h: Hwnd) -> bool {
    is_any_snapped_for(h, 0)
}
/// IsAnySnapped: maximized, snapped by us (not with SmartAero&4) or by Windows. Hook-safe.
pub fn is_any_snapped_for(h: Hwnd, smart_aero: u8) -> bool {
    let f = restore_flag(h);
    win::is_zoomed(h) || (smart_aero & 4 == 0 && f & SNAPPED != 0 && f & SNCLEAR == 0) || is_window_snapped(h)
}

/// Visible rect inflated by SnapGap (C GetWindowRectL).
pub(crate) fn gap_rect(h: Hwnd, gap: i32) -> Option<Rect> {
    win::visible_rect(h).map(|r| Rect::new(r.left - gap, r.top - gap, r.right + gap, r.bottom + gap))
}
/// Invisible borders minus SnapGap on every side (C FixDWMRect); may be negative.
pub(crate) fn gap_borders(h: Hwnd, gap: i32) -> Rect {
    let b = win::borders(h);
    Rect::new(b.left - gap, b.top - gap, b.right - gap, b.bottom - gap)
}

fn rect_of(r: Xywh) -> Rect {
    Rect::new(r.x, r.y, r.x + r.w, r.y + r.h)
}

/// Sets rcNormalPosition from a rect in screen coordinates (workspace
/// coordinates for top-level windows, MDIClient client ones for documents).
fn set_normal_screen(pl: &mut win::Placement, h: Hwnd, r: Rect, mdi: Option<&Mdi>) {
    pl.set_normal(match mdi {
        Some(m) => rect_of(m.to_parent(Xywh { x: r.left, y: r.top, w: r.w(), h: r.h() })),
        None => win::screen_to_workspace(h, r),
    });
}

/// RestoreWindowToRect: restore, then fix the invisible borders that differ
/// between the maximized and the normal state. Returns the rect applied.
pub(crate) fn restore_window_to(h: Hwnd, r: Xywh) -> Xywh {
    restore_window_to_in(h, r, mdi_of(h).as_ref(), false)
}
/// The MDIClient of an MDI document: its rcNormalPosition and SetWindowPos take client coordinates.
fn mdi_of(h: Hwnd) -> Option<Mdi> {
    if win::exstyle(h) & WS_EX_MDICHILD != 0 { mdi::info(win::parent(h)) } else { None }
}
fn restore_window_to_in(h: Hwnd, r: Xywh, mdi: Option<&Mdi>, nosend: bool) -> Xywh {
    let zbd = win::borders(h);
    let Some(mut pl) = win::placement(h) else { return r };
    pl.set_show_cmd(SW_RESTORE as u32);
    set_normal_screen(&mut pl, h, rect_of(r), mdi);
    win::set_placement(h, &pl);
    let bd = win::borders(h);
    if bd != zbd {
        let r = Xywh { x: r.x + zbd.left - bd.left, y: r.y + zbd.top - bd.top, w: r.w - zbd.left - zbd.right + bd.left + bd.right, h: r.h - zbd.top - zbd.bottom + bd.top + bd.bottom };
        let flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOZORDER | if nosend { SWP_NOSENDCHANGING } else { 0 };
        win::set_window_pos(h, Hwnd::NULL, mdi::to_parent(mdi, r), flags);
        return r;
    }
    r
}

/// Resize of a maximized window: restore it to the size of its monitor's
/// work area. Returns the new outer rect.
pub(crate) fn restore_to_monitor_size(h: Hwnd) -> Option<Rect> {
    clear_restore_data(h);
    let mut pl = win::placement(h)?;
    let work = win::monitor_of(h).work;
    set_normal_screen(&mut pl, h, work, None);
    pl.set_show_cmd(SW_RESTORE as u32);
    win::set_placement(h, &pl);
    let bd = win::borders(h);
    Some(Rect::new(work.left - bd.left, work.top - bd.top, work.right + bd.right, work.bottom + bd.bottom))
}

/// LetWindowKickBack: offer the new size to the app via WM_SIZING (rx, ry =
/// RZ_LEFT/RZ_RIGHT/RZ_CENTER, RZ_LEFT doubling as top and RZ_RIGHT as bottom).
/// Screen coordinates, also for MDI children (WM_SIZING is defined so).
pub(crate) fn kick_back(h: Hwnd, rx: u8, ry: u8, r: &mut Xywh) {
    const MAP: [[u32; 3]; 3] = [
        [WMSZ_TOPLEFT, WMSZ_TOPRIGHT, WMSZ_TOP],
        [WMSZ_BOTTOMLEFT, WMSZ_BOTTOMRIGHT, WMSZ_BOTTOM],
        [WMSZ_LEFT, WMSZ_RIGHT, WMSZ_BOTTOMRIGHT],
    ];
    let Some(&edge) = MAP.get(usize::from(ry).wrapping_sub(1)).and_then(|row| row.get(usize::from(rx).wrapping_sub(1))) else { return };
    let mut rc = rect_of(*r);
    if win::send_sizing(h, edge, &mut rc) {
        let (nw, nh) = (rc.w(), rc.h());
        (r.x, r.y) = (rc.left, rc.top);
        if rx == RZ_CENTER && ry == RZ_CENTER {
            r.x += (r.w - nw) / 2;
            r.y += (r.h - nh) / 2;
        }
        (r.w, r.h) = (nw, nh);
    }
}

/// One window as a snap target (gap rect; maximized ones cropped to their
/// work area, skipped inside an MDI client).
fn add_snap_target(h: Hwnd, me: Hwnd, c: &Config, mdi: bool, wnds: &mut Vec<SnapWnd>) {
    if h == me || !should_snap_to(h, c) {
        return;
    }
    let zoomed = win::is_zoomed(h);
    if zoomed && mdi {
        return;
    }
    if let Some(mut rc) = gap_rect(h, c.snap_gap) {
        if zoomed {
            // Maximized windows hang over the monitor edge.
            rc.crop(&win::monitor_of(h).work);
        }
        if let Some(t) = snap_target(rc, wnds) {
            wnds.push(t);
        }
    }
}

/// Monitors (work areas) and, for snap >= 2, the visible windows to snap to,
/// topmost first, skipping `me`.
pub(crate) fn snap_targets(me: Hwnd, conf: &Config, snap: u8, mons: &mut Vec<Rect>, wnds: &mut Vec<SnapWnd>) {
    mons.clear();
    win::monitors_work(mons);
    wnds.clear();
    if snap >= 2 {
        win::enum_windows(|h| {
            add_snap_target(h, me, conf, false, wnds);
            true
        });
    }
}

/// One-shot move/resize outside a drag (C MoveWindowAsync + MoveWindowNow):
/// size-move notifications, maximized/snapped windows restored to `r`,
/// WM_SIZING kick-back when edges move. `r` is the outer rect. Worker thread.
pub(crate) fn place(h: Hwnd, r: Xywh, conf: &Config) {
    let Some(cur) = win::window_rect(h) else { return };
    if !wm::responds(h, wm::ALIVE_MS) {
        // Busy or frozen: a synchronous move would block this thread.
        place_async(h, r, mdi_of(h).as_ref(), if conf.mv.ignore_mmi != 0 { SWP_NOSENDCHANGING } else { 0 });
        return;
    }
    let ssm = crate::gate::Names::of(h).listed(&conf.mv.ssizemove);
    let moveonly = r.w == cur.w() && r.h == cur.h();
    let (mut rx, mut ry) = (RZ_CENTER, RZ_CENTER);
    if !moveonly {
        if cur.left == r.x {
            rx &= !RZ_LEFT;
        }
        if cur.right == r.x + r.w {
            rx &= !RZ_RIGHT;
        }
        if cur.top == r.y {
            ry &= !RZ_LEFT;
        }
        if cur.bottom == r.y + r.h {
            ry &= !RZ_RIGHT;
        }
    }
    win::notify_size_move(h, true, !ssm, conf.notify_win_event);
    if win::is_zoomed(h) || is_window_snapped(h) {
        restore_window_to(h, r);
    } else {
        let mut r = r;
        if !moveonly && rx != 0 && ry != 0 && !ssm {
            kick_back(h, rx, ry, &mut r);
        }
        let mut flags = SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE;
        if conf.mv.ignore_mmi != 0 {
            flags |= SWP_NOSENDCHANGING;
        }
        if moveonly {
            flags |= SWP_NOSIZE;
            if win::style(h) & WS_THICKFRAME == 0 {
                flags |= SWP_ASYNCWINDOWPOS;
            }
        }
        win::set_window_pos(h, Hwnd::NULL, mdi::to_parent(mdi_of(h).as_ref(), r), flags);
        if flags & SWP_ASYNCWINDOWPOS != 0 {
            win::sync_paint(h);
        }
    }
    win::notify_size_move(h, false, !ssm, conf.notify_win_event);
}

/// Move of a window that does not answer: SWP_ASYNCWINDOWPOS posts it to the
/// window's thread instead of waiting. Maximized and snapped windows are left
/// alone, restoring them is synchronous.
fn place_async(h: Hwnd, r: Xywh, mdi: Option<&Mdi>, nosend: u32) {
    if !win::is_zoomed(h) && !is_window_snapped(h) {
        win::set_window_pos(h, Hwnd::NULL, mdi::to_parent(mdi, r), SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS | nosend);
    }
}

/// ShouldSnapTo: visible normal windows with a caption or a sizing border
/// (or made borderless by us, or in Snaplist). WS_EX_NOACTIVATE excludes our overlays.
pub(crate) fn should_snap_to(h: Hwnd, c: &Config) -> bool {
    if !win::is_visible(h) || win::is_iconic(h) || win::exstyle(h) & WS_EX_NOACTIVATE != 0 {
        return false;
    }
    let st = win::style(h);
    st & WS_CAPTION == WS_CAPTION
        || st & WS_THICKFRAME != 0
        || win::prop_get(h, Prop::Style) != 0
        || (!c.snaplist.is_empty() && {
            let exe = if c.snaplist.needs_exe() { win::exe_name(h) } else { String::new() };
            c.snaplist.matches(&exe, &win::window_text(h), &win::class_name(h))
        })
}

/// SnapToCorner (hooks.c:3879): SideSnap, ExtendSnap, ExtendTNEdge,
/// MoveTNEdge and the Alt+double right-click. `ctx.pt` picks the monitor and
/// the pointed side. Worker thread.
pub(crate) fn snap_corner(a: Action, ctx: &Ctx) {
    use crate::corner::{CornerIn, CornerOut, CNSNAP, EXTEND, MOVETO, NEXTBD, TNEDGE_DIRS};
    let (h, c, shift) = (ctx.hwnd, &*ctx.conf, ctx.shift);
    let dir = (a.fl != 0).then(|| TNEDGE_DIRS[usize::from(a.fl - 1).min(3)]);
    let (mut flags, dir) = match a.ac {
        Ac::SideSnap => (if shift { EXTEND } else { CNSNAP }, None),
        Ac::ExtendSnap => (if shift { CNSNAP } else { EXTEND }, None),
        Ac::ExtendTNEdge if dir.is_some() => (EXTEND | NEXTBD, dir),
        Ac::ExtendTNEdge => (if shift { MOVETO | NEXTBD } else { EXTEND | NEXTBD }, None),
        Ac::MoveTNEdge if dir.is_some() => (MOVETO | NEXTBD, dir),
        Ac::MoveTNEdge => (if shift { EXTEND | NEXTBD } else { MOVETO | NEXTBD }, None),
        _ => return,
    };
    let (Some(wnd), Some(pl)) = (win::window_rect(h), win::placement(h)) else { return };
    let resizable = crate::gate::resizable(c, win::style(h), win::prop_get(h, Prop::Style) != 0, &crate::gate::Names::of(h)) & 1 != 0;
    if flags & MOVETO == 0 && !resizable {
        flags = MOVETO | NEXTBD; // cannot be resized: move to the next border instead
    }
    // SetOriginFromRestoreData: a snapped window keeps its pre-snap size.
    let (mut ow, mut oh) = (pl.normal().w(), pl.normal().h());
    let (rf, rw, rh) = restore_data(h);
    if rf & SNCLEAR != 0 || c.smart_aero & 4 != 0 {
        clear_restore_data(h);
    } else if rf != 0 && !win::is_zoomed(h) {
        (ow, oh) = (rw, rh);
    }
    let dpi = win::dpi_for_window(h);
    let (min, max) = wm::min_max_flags(h, c.mv.ignore_mmi);
    // MDI document: the client area is its monitor, its siblings the snapped windows (C state.origin.mon).
    let mdi = mdi_of(h);
    let mut mon = mdi.map_or_else(|| win::monitor_at(ctx.pt).work, |m| m.area);
    let (rx, ry) = dir.unwrap_or_else(|| {
        let e = resize_edges(&wnd, ctx.pt, c.center_fraction, c.sides_fraction, 1);
        (e.0, e.1)
    });
    let smart = SNAP.load(Relaxed) == c.auto_snap; // Shift / Space turn the SmartAero sizes off
    let mut snapped = Vec::new();
    if flags & NEXTBD != 0 || (flags & (EXTEND | MOVETO) == 0 && smart) {
        smart::snapped_list(h, mdi.as_ref(), c, &mut snapped);
    }
    if flags & NEXTBD != 0 {
        mon = corner::next_borders(&win::visible_rect(h).unwrap_or(wnd), &mon, &snapped);
    }
    let mut metrics = corner::aero_metrics(&mon, c.aero_h_offset, c.aero_v_offset, min, max);
    if smart {
        metrics = corner::smart_metrics(metrics, &mon, &snapped, min, max);
    }
    let i = CornerIn { wnd, bd: win::borders(h), mon, rx, ry, flags, min, max, metrics };
    match corner::snap_to_corner(&i, ctx.ctrl) {
        CornerOut::ToggleMax => win::sys_command(h, if win::is_zoomed(h) { SC_RESTORE } else { SC_MAXIMIZE }),
        CornerOut::Place(r, f) => {
            place(h, r, c);
            if restore_flag(h) & SNAPPED == 0 {
                set_restore_data(h, ow, oh, SNAPPED | f, dpi);
            }
        }
        CornerOut::Nothing => {}
    }
}

/// AutoRemaximize decision for a committed Move: (maximize, cover the monitor).
fn remax(on: bool, maximized: bool, fullscreen: bool, shift: bool, mdi: bool, other_monitor: bool) -> Option<(bool, bool)> {
    (on && (maximized || fullscreen) && !shift && !mdi && other_monitor).then_some((maximized, fullscreen))
}

/// RestoreOldWin's grab offset for a rolled window (hooks.c:2000): the grab
/// point stays put, or the middle of the caption height (`cymin`, SM_CYMIN)
/// when it goes back to a maximized or snapped size.
fn rolled_offset(offset: Pt, pt: Pt, wnd: &Rect, to_snapped: bool, cymin: i32) -> Pt {
    if to_snapped { Pt { x: offset.x, y: cymin / 2 } } else { Pt { x: pt.x - wnd.left, y: pt.y - wnd.top } }
}

// ------------------------------------------------------------ drag session

/// Lists kept between drags so their allocations are reused.
#[derive(Default)]
struct Bufs {
    mons: Vec<Rect>,
    wnds: Vec<SnapWnd>,
    /// SmartAero: snapped windows (gap rect, side).
    snapped: Vec<(Rect, u32)>,
    /// StickyResize neighbours.
    touching: Vec<Neighbor>,
    deferred: Vec<(Hwnd, Xywh, u32)>,
}

struct Session {
    hwnd: Hwnd,
    conf: Arc<Config>,
    info: StartInfo,
    action: Action,
    mdi: Option<Mdi>,
    /// Work area where the drag started (MDI: the client area).
    origin_area: Rect,
    /// Monitor of the window at the start, and its DPI (hollow frame rescale).
    origin_monitor: isize,
    origin_mon_dpi: u32,
    origin_w: i32,
    origin_h: i32,
    origin_dpi: u32,
    /// DPI the cached size and borders were taken at.
    cur_dpi: u32,
    maximized: bool,
    thick: bool,
    /// FullWin: the real window follows; else the hollow frame does.
    full_win: bool,
    rz: ResizeCtx,
    /// What the app itself accepts (IgnoreMinMaxInfo): no WM_SIZING outside it.
    real_mm: Option<(Pt, Pt)>,
    offset: Pt,
    /// Target outer rect after the last frame.
    wnd: Rect,
    moving: bool,
    /// Last rect sent to SetWindowPos (or shown by the frame).
    last: Xywh,
    moveonly: bool,
    aero_snapped: bool,
    /// Hollow mode over the top edge: maximize at the end.
    pending_max: bool,
    /// WM_ENTERSIZEMOVE sent: the matching EXIT follows at the end.
    notified: bool,
    /// Snap mode the snap targets were enumerated for.
    enumed: Option<u8>,
    snapped_ok: bool,
    touching_ok: bool,
    /// Gap borders (invisible borders minus SnapGap).
    borders: Rect,
    shift: bool,
    shift_x: Option<i32>,
    prevpt: Pt,
    /// Where the button went down: the grab offset is measured from here.
    clickpt: Pt,
    /// A combo moved, resized or closed the window: Moves are ignored.
    locked: bool,
    /// Ctrl was pressed: no AutoRemaximize (C RestrictToCurentMonitor).
    no_remax: bool,
    trans: Option<movetrans::Saved>,
    speed: Option<SpeedMeter>,
    pace: Pace,
    b: Bufs,
}

#[derive(Default)]
struct Worker {
    s: Option<Session>,
    spare: Bufs,
}

impl Worker {
    fn start(&mut self, hwnd: Hwnd, pt: Pt, action: Action, conf: Arc<Config>, info: StartInfo) {
        self.end(false, false); // never leave a previous drag half-done
        let (Some(pl), Some(wnd)) = (win::placement(hwnd), win::window_rect(hwnd)) else { return };
        let mv = &conf.mv;
        let (min, max) = wm::min_max_flags(hwnd, mv.ignore_mmi);
        let mut rz = ResizeCtx { min, max, origin_right: wnd.right, origin_bottom: wnd.bottom, ..Default::default() };
        if action.ac == Ac::Resize {
            (rz.rx, rz.ry, rz.offset) = info.edges.unwrap_or_else(|| {
                let e = resize_edges(&wnd, pt, conf.center_fraction, conf.sides_fraction, 1);
                (e.0, e.1, e.2)
            });
        }
        let mdi = info.mdi_client.and_then(mdi::info);
        let origin_monitor = win::monitor_of(hwnd).handle;
        let dpi = win::dpi_for_window(hwnd);
        // A busy target still gets its session (frames wait for it, bug #13); only the style change would block on it.
        let trans = if mv.move_trans != 0 && mv.move_trans != 255 && wm::responds(hwnd, wm::ALIVE_MS) { movetrans::apply(hwnd, mv.move_trans) } else { None };
        self.s = Some(Session {
            hwnd,
            info,
            action,
            mdi,
            origin_area: mdi.map_or_else(|| win::monitor_at(pt).work, |m| m.area),
            origin_monitor,
            origin_mon_dpi: wm::monitor_dpi(origin_monitor),
            origin_w: pl.normal().w(),
            origin_h: pl.normal().h(),
            origin_dpi: dpi,
            cur_dpi: dpi,
            maximized: info.maximized,
            thick: win::style(hwnd) & WS_THICKFRAME != 0,
            full_win: mv.frame.is_none(),
            rz,
            real_mm: (mv.ignore_mmi != 0).then(|| win::min_max(hwnd)),
            offset: Pt::default(),
            wnd,
            moving: false,
            last: Xywh::default(),
            moveonly: false,
            aero_snapped: false,
            pending_max: false,
            notified: false,
            enumed: None,
            snapped_ok: false,
            touching_ok: false,
            borders: Rect::default(),
            shift: false,
            shift_x: None,
            prevpt: pt,
            clickpt: pt,
            locked: false,
            no_remax: false,
            trans,
            speed: mv.speed_on().then(|| SpeedMeter::new(mv.aero_speed_tau, mv.aero_max_speed, Instant::now(), pt)),
            pace: Pace::new(mv.frame_time, Instant::now()),
            b: std::mem::take(&mut self.spare),
            conf,
        });
    }

    /// DoMoveResizeMaxMinComboAction (Move + Resize buttons, MMMaximize&1):
    /// maximize at `pt`; a maximized window is restored if the cursor did not
    /// move since the click, else the move goes on.
    fn max_combo(&mut self, pt: Pt) {
        let Some(s) = self.s.as_mut() else { return };
        if win::is_zoomed(s.hwnd) {
            let t = win::double_click_size();
            if (s.clickpt.x - pt.x).abs() <= t.x && (s.clickpt.y - pt.y).abs() <= t.y {
                s.lock();
                win::sys_command(s.hwnd, SC_RESTORE);
            } else {
                (s.locked, s.moving) = (false, false);
                self.mouse_move(pt, SNAP.load(Relaxed), false);
            }
        } else if s.info.resizable & 1 != 0 {
            s.lock();
            s.maximize_at(pt, false, true);
        }
    }

    /// FinishMovement (`commit`) or Esc / disable (no commit): hollow frame
    /// applied or dropped, AutoRemaximize, MoveTrans undone, the EXITSIZEMOVE
    /// that matches an ENTERSIZEMOVE.
    fn end(&mut self, commit: bool, shift: bool) {
        win::input::clip_cursor_once(None);
        let Some(mut s) = self.s.take() else { return };
        zone_ui::hide_preview_unless_forced();
        let h = s.hwnd;
        // A wheel Transparency combo changed the alpha meanwhile: keep it (C SetWindowTrans(-1)).
        if let Some(t) = s.trans.take().filter(|_| matches!(win::layered_attrs(h), Some((_, a, _)) if a == s.conf.mv.move_trans)) {
            movetrans::restore(t);
        }
        let commit = commit && s.moving && !s.locked && win::is_window(h);
        // A busy target gets the frame's rect posted rather than a move that waits for it (bug #13).
        let alive = commit && wm::responds(h, wm::ALIVE_MS);
        if commit && !s.full_win {
            if alive {
                s.commit_hollow();
            } else if s.pending_max {
                s.maximize_at(s.prevpt, true, true);
            } else {
                place_async(h, s.last, s.mdi.as_ref(), s.nosend());
            }
        }
        if !s.full_win {
            overlay::frame_hide();
        }
        if restore_flag(h) & SNCLEAR != 0 {
            clear_restore_data(h);
        }
        if alive && s.action.ac == Ac::Move {
            let m = win::monitor_at(s.prevpt);
            let other = m.handle != s.origin_monitor;
            if let Some((max, fs)) = remax(s.conf.mv.auto_remax, s.maximized && !s.no_remax, s.info.fullscreen, shift, s.mdi.is_some(), other) {
                if max {
                    s.maximize_at(s.prevpt, false, false);
                }
                if fs {
                    s.notify_start_once();
                    let f = m.full;
                    win::set_window_pos(h, Hwnd::NULL, Xywh { x: f.left, y: f.top, w: f.w(), h: f.h() }, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
                }
            }
        }
        if s.notified {
            win::notify_size_move(h, false, !s.info.ssizemove, s.conf.notify_win_event);
        }
        self.spare = s.b;
        // Idle again: give the pages back (they soft-fault back in on the next drag).
        win::trim_working_set();
    }

    fn mouse_move(&mut self, pt: Pt, snap: u8, shift: bool) {
        let Some(s) = self.s.as_mut() else { return };
        if !win::is_window(s.hwnd) {
            self.end(false, false);
            return;
        }
        // Frozen target: a synchronous move would block this thread; skip
        // the frame, the next Move retries.
        if s.locked || !wm::responds(s.hwnd, wm::ALIVE_MS) {
            return;
        }
        s.frame(pt, snap, shift);
    }

    /// When the next frame of the drag may run.
    fn frame_due(&self) -> Option<Instant> {
        self.s.as_ref().map(|s| s.pace.due())
    }

    /// The next frame may run now (always without a drag: the Move is then dropped).
    fn take_frame(&mut self) -> bool {
        self.s.as_mut().is_none_or(|s| s.pace.take(Instant::now()))
    }

    fn speed_due(&self) -> Option<Instant> {
        self.s.as_ref()?.speed.as_ref().map(SpeedMeter::due)
    }

    /// When due: measure the cursor speed; once it rests, evaluate the frame
    /// again so the snap held back while too fast happens.
    fn speed_tick(&mut self) {
        let Some(s) = self.s.as_mut() else { return };
        let Some(m) = s.speed.as_mut() else { return };
        let now = Instant::now();
        if now < m.due() {
            return;
        }
        let cur = Pt::unpack(LAST_PT.load(Relaxed));
        if m.tick(now, cur, s.moving) {
            let shift = s.shift;
            self.mouse_move(cur, SNAP.load(Relaxed), shift);
        }
    }
}

impl Session {
    fn cw(&self, w: i32) -> i32 {
        self.rz.cw(w)
    }
    fn ch(&self, h: i32) -> i32 {
        self.rz.ch(h)
    }

    /// LockMovement: the window stops following; the hollow frame goes away.
    fn lock(&mut self) {
        self.locked = true;
        if !self.full_win {
            overlay::frame_hide();
        }
    }

    /// One MouseMoveNow frame for cursor `pt`.
    fn frame(&mut self, mut pt: Pt, snap: u8, shift: bool) {
        // The hook can report points outside the clip rectangle (Windows bug).
        if let Some(cl) = win::input::clip_rect() {
            pt = Pt { x: clamp(cl.left, pt.x, cl.right - 1), y: clamp(cl.top, pt.y, cl.bottom - 1) };
        }
        let ctrl = CTRL.load(Relaxed) && win::async_key_down(VK_CONTROL as u8);
        if ctrl {
            self.no_remax = true;
            // Ctrl traps the cursor 1 px inside the monitor where it was pressed (MDI: the client area).
            let clip = self.mdi.map_or_else(
                || {
                    let m = win::monitor_at(zones::ctrl_pt()).full;
                    Rect::new(m.left + 1, m.top + 1, m.right - 1, m.bottom - 1)
                },
                |m| m.area,
            );
            win::input::clip_cursor_once(Some(clip));
            if !CTRL.load(Relaxed) {
                win::input::clip_cursor_once(None); // the hook saw Ctrl go up meanwhile
            }
        }
        if shift != self.shift {
            // Shift changes the snap mode and StickyResize: collect the windows again.
            (self.shift, self.snapped_ok, self.touching_ok) = (shift, false, false);
            self.b.touching.clear(); // C loses the TORESIZE marks too
        }
        let fast = self.speed.as_ref().is_some_and(SpeedMeter::too_fast);
        self.shift_x = if shift { self.shift_x.or(Some(self.prevpt.x)) } else { None };
        self.prevpt = pt;

        let mut was_snapped = false;
        if !self.moving {
            let Some(r) = win::window_rect(self.hwnd) else { return };
            self.wnd = r;
            self.origin_from_restore_data();
            if self.action.ac == Ac::Move {
                was_snapped = is_window_snapped(self.hwnd);
                // The C code used the first move point here, so the window lagged
                // the cursor by the first mouse delta for the whole drag.
                self.restore_old_win(self.clickpt, was_snapped);
            }
        }

        let mut r;
        if self.action.ac == Ac::Move {
            self.moveonly = self.moving;
            r = Xywh { x: pt.x - self.offset.x, y: pt.y - self.offset.y, w: self.wnd.w(), h: self.wnd.h() };
            if self.aero_move_snap(pt, &mut r, shift, fast) {
                self.moving = true;
                return;
            }
            let dpi = win::dpi_for_window(self.hwnd);
            if dpi != self.cur_dpi {
                // Crossed to a monitor with another scale: Windows resized the window.
                if self.moveonly {
                    if let Some(rc) = win::window_rect(self.hwnd) {
                        (r.w, r.h) = (rc.w(), rc.h());
                    }
                }
                self.borders = gap_borders(self.hwnd, self.conf.snap_gap);
                (self.rz.min, self.rz.max) = wm::min_max_flags(self.hwnd, self.conf.mv.ignore_mmi);
                if self.real_mm.is_some() {
                    self.real_mm = Some(win::min_max(self.hwnd));
                }
                self.cur_dpi = dpi;
            }
            self.ensure_enum(snap);
            if !fast {
                let p = move_snap(Pt { x: r.x, y: r.y }, (r.w, r.h), &self.borders, &self.b.mons, &self.b.wnds, self.conf.snap_threshold, snap);
                (r.x, r.y) = (p.x, p.y);
            }
            // Snap layouts (S5 fills zone_move).
            let zone = if self.mdi.is_none() && self.info.resizable & 1 != 0 { zone_move::drag_zone(&self.conf, self.hwnd, pt, fast) } else { None };
            if let Some(v) = zone {
                r = zone_move::outer(self.hwnd, v, &self.rz);
                set_restore_data(self.hwnd, self.origin_w, self.origin_h, SNAPPED | SNZONE, self.origin_dpi);
                self.moveonly = false;
            }
            if !self.aero_snapped && (was_snapped || win::is_zoomed(self.hwnd)) {
                self.restore_for_move(&mut r);
                if let Some(v) = zone {
                    r = zone_move::outer(self.hwnd, v, &self.rz);
                }
            }
        } else {
            if !self.moving && win::is_zoomed(self.hwnd) {
                self.restore_to_monitor_size();
            }
            // ClearRestoreFlagOnResizeIfNeeded: without SmartAero every resize forgets the restore size.
            if self.conf.smart_aero & 1 == 0 {
                clear_restore_data(self.hwnd);
            } else {
                clear_restore_on_resize(self.hwnd);
            }
            let center = self.rz.rx == RZ_CENTER && self.rz.ry == RZ_CENTER;
            let mut p = pt;
            if ctrl && self.shift_x.is_none() && center {
                p.y = zones::ctrl_pt().y; // all-directions resize: Ctrl keeps the height
            }
            r = self.rz.step(&self.wnd, p, self.shift_x);
            if !center {
                self.ensure_enum(snap);
                if !fast {
                    resize_snap(&mut r, self.rz.rx, self.rz.ry, &self.borders, &self.b.mons, &self.b.wnds, self.conf.snap_threshold, snap);
                    if self.conf.aero {
                        let rz = self.rz;
                        let th = self.conf.aero_threshold;
                        if let Some(f) = smart::aero_resize_snap(rz.rx, rz.ry, pt, &self.origin_area, &self.borders, th, |w| rz.cw(w), |h| rz.ch(h), &mut r) {
                            set_restore_data(self.hwnd, self.origin_w, self.origin_h, f, self.origin_dpi);
                        }
                    }
                }
            }
        }
        self.last = r;
        self.wnd = rect_of(r);
        self.present();
        self.moving = true;
    }

    /// Pre-snap size scaled to the window's current DPI.
    fn origin_now(&self) -> (i32, i32) {
        let (d, o) = (i64::from(win::dpi_for_window(self.hwnd)), i64::from(self.origin_dpi));
        if d == 0 || o == 0 || d == o {
            (self.origin_w, self.origin_h)
        } else {
            ((i64::from(self.origin_w) * d / o) as i32, (i64::from(self.origin_h) * d / o) as i32)
        }
    }

    /// SetOriginFromRestoreData: use the pre-snap size as the "real" size.
    /// SmartAero&4: a moved window forgets it.
    fn origin_from_restore_data(&mut self) {
        let (mut flag, w, h) = restore_data(self.hwnd);
        if flag & SNCLEAR != 0 || (self.conf.smart_aero & 4 != 0 && self.action.ac == Ac::Move) {
            clear_restore_data(self.hwnd);
            flag = 0;
        }
        if flag != 0 && !self.maximized {
            // restore_data() already scaled them to the current DPI.
            (self.origin_w, self.origin_h) = (w, h);
            self.origin_dpi = win::dpi_for_window(self.hwnd);
        }
    }

    /// RestoreOldWin: keep the cursor at the same relative spot of the window
    /// while it goes back to its pre-snap size (not while zones are active).
    fn restore_old_win(&mut self, pt: Pt, was_snapped: bool) {
        let (flag, w, h) = restore_data(self.hwnd);
        let restore = flag & SNAPPED != 0 && !(self.maximized && flag & ROLLED != 0) && !zones::active();
        if restore {
            (self.origin_w, self.origin_h) = (w, h);
            self.origin_dpi = win::dpi_for_window(self.hwnd);
            clear_restore_data(self.hwnd);
        }
        let mut wnd = self.wnd;
        if self.maximized {
            wnd.bottom = self.origin_area.bottom;
        }
        self.offset = proportional_offset(pt, &wnd, self.origin_w, self.origin_h);
        if flag & ROLLED != 0 {
            let cymin = win::metric(windows_sys::Win32::UI::WindowsAndMessaging::SM_CYMIN, win::dpi_for_window(self.hwnd));
            self.offset = rolled_offset(self.offset, pt, &wnd, self.maximized || was_snapped, cymin);
        }
        if restore {
            self.moveonly = false;
            let (x, y) = (pt.x - self.offset.x, pt.y - self.offset.y);
            self.wnd = Rect::new(x, y, x + self.origin_w, y + self.origin_h);
        }
    }

    /// Restore a maximized or Windows-snapped window when a move starts.
    fn restore_for_move(&mut self, r: &mut Xywh) {
        self.moveonly = false;
        let Some(mut pl) = win::placement(self.hwnd) else { return };
        pl.set_show_cmd(SW_RESTORE as u32);
        let f = restore_flag(self.hwnd);
        if f & ROLLED == 0 {
            let (w, h) = self.origin_now();
            set_normal_screen(&mut pl, self.hwnd, Rect::new(r.x, r.y, r.x + w, r.y + h), self.mdi.as_ref());
        }
        if f & SNTHENROLLED != 0 {
            clear_restore_data(self.hwnd); // back to its full pre-snap size: no longer rolled (C MouseMoveNow)
        }
        (r.w, r.h) = (pl.normal().w(), pl.normal().h());
        win::set_placement(self.hwnd, &pl);
        self.borders = gap_borders(self.hwnd, self.conf.snap_gap);
    }

    /// Resize of a maximized window: first restore it to the monitor size
    /// (MDI: the client area, 8 px smaller so no scroll bars appear).
    fn restore_to_monitor_size(&mut self) {
        let wnd = match self.mdi {
            None => restore_to_monitor_size(self.hwnd),
            Some(m) => {
                clear_restore_data(self.hwnd);
                let Some(mut pl) = win::placement(self.hwnd) else { return };
                pl.set_normal(Rect::new(0, 0, m.area.w() - 8, m.area.h() - 8));
                pl.set_show_cmd(SW_RESTORE as u32);
                win::set_placement(self.hwnd, &pl);
                // Restoring the child can change the client area.
                let m = mdi::info(m.client).unwrap_or(m);
                (self.mdi, self.origin_area) = (Some(m), m.area);
                let bd = win::borders(self.hwnd);
                Some(Rect::new(m.area.left - bd.left, m.area.top - bd.top, m.area.right + bd.right, m.area.bottom + bd.bottom))
            }
        };
        if let Some(wnd) = wnd {
            self.wnd = wnd;
            (self.rz.origin_right, self.rz.origin_bottom) = (wnd.right, wnd.bottom);
        }
    }

    /// Monitors and visible windows to snap to (MDI: the client area and the
    /// sibling documents); redone when the snap mode changes.
    fn ensure_enum(&mut self, snap: u8) {
        if self.enumed == Some(snap) {
            return;
        }
        match self.mdi {
            None => snap_targets(self.hwnd, &self.conf, snap, &mut self.b.mons, &mut self.b.wnds),
            Some(m) => {
                self.b.mons.clear();
                self.b.mons.push(m.area);
                self.b.wnds.clear();
                if snap >= 2 {
                    let (me, c, wnds) = (self.hwnd, &*self.conf, &mut self.b.wnds);
                    m.children(|h| add_snap_target(h, me, c, true, wnds));
                }
            }
        }
        self.borders = gap_borders(self.hwnd, self.conf.snap_gap);
        self.enumed = Some(snap);
    }

    /// AeroMoveSnap. True when this frame is done (snapped, maximized, or
    /// frozen inside a zone while the cursor is too fast).
    fn aero_move_snap(&mut self, pt: Pt, r: &mut Xywh, shift: bool, fast: bool) -> bool {
        self.aero_snapped = false;
        self.pending_max = false;
        let c = Arc::clone(&self.conf);
        // With Aero off, leaving a snap zone still restores the pre-snap size.
        if (!c.aero && !c.zones.enabled()) || self.info.resizable & 1 == 0 {
            return false;
        }
        let mon = self.mdi.map_or_else(|| win::monitor_at(pt).work, |m| m.area);
        let zone = if c.aero { aero_zone(pt, &mon, c.aero_threshold) } else { Aero::Inside };

        if zone == Aero::Top && (!shift ^ (c.aero_top_maximizes & 1 == 0)) && !fast {
            if self.full_win {
                if !win::is_zoomed(self.hwnd) {
                    self.maximize_at(pt, true, false);
                }
            } else {
                self.pending_max = true;
                set_restore_flag(self.hwnd, SNAPPED | SNCLEAR);
                overlay::frame_show(mon);
            }
            return true;
        }

        let mut restore = restore_flag(self.hwnd);
        let (min, max) = (self.rz.min, self.rz.max);
        let mut half = corner::aero_metrics(&mon, c.aero_h_offset, c.aero_v_offset, min, max);
        if zone != Aero::Inside && c.smart_aero & 1 != 0 && SNAP.load(Relaxed) == c.auto_snap {
            if !self.snapped_ok {
                smart::snapped_list(self.hwnd, self.mdi.as_ref(), &c, &mut self.b.snapped);
                self.snapped_ok = true;
            }
            half = corner::smart_metrics(half, &mon, &self.b.snapped, min, max);
        }
        let rz = self.rz;
        match aero_rect(zone, &mon, half, |w| rz.cw(w), |h| rz.ch(h)) {
            Some((rect, flag)) => {
                restore = SNAPPED | flag;
                *r = rect;
            }
            None if restore & SNAPPED != 0 => {
                // Left the zone again: back to the pre-snap size, data cleared at the end.
                self.moveonly = false;
                set_restore_flag(self.hwnd, restore | SNCLEAR);
                restore = 0;
                (r.w, r.h) = self.origin_now();
            }
            None => {}
        }
        if restore & SNAPPED == 0 {
            return false;
        }
        (r.w, r.h) = (self.cw(r.w), self.ch(r.h));
        set_restore_data(self.hwnd, self.origin_w, self.origin_h, restore, self.origin_dpi);
        let bd = gap_borders(self.hwnd, c.snap_gap);
        *r = Xywh { x: r.x - bd.left, y: r.y - bd.top, w: r.w + bd.left + bd.right, h: r.h + bd.top + bd.bottom };
        if fast {
            return true; // the window waits until the cursor slows down
        }
        self.moveonly = false;
        self.last = *r;
        self.aero_snapped = true;
        if !self.full_win {
            // The real window (even a maximized one) is placed at the end.
            self.present_hollow();
            return true;
        }
        if win::is_zoomed(self.hwnd) {
            // Maximized and normal invisible borders differ: use what was really applied.
            self.last = restore_window_to_in(self.hwnd, *r, self.mdi.as_ref(), self.conf.mv.ignore_mmi != 0);
            *r = self.last;
            self.enumed = None;
        }
        self.move_window_now();
        true
    }

    /// MaximizeRestore_atpt(SW_MAXIMIZE): maximize on the monitor under the
    /// cursor. `use_origin`: the restore size is the one the window had when
    /// the drag started, else its current normal size. `async_`: do not wait for the app.
    fn maximize_at(&mut self, pt: Pt, use_origin: bool, async_: bool) {
        let Some(mut pl) = win::placement(self.hwnd) else { return };
        pl.set_show_cmd(SW_MAXIMIZE as u32);
        pl.set_async(async_);
        let mut n = pl.normal();
        let (w, h) = if use_origin { self.origin_now() } else { (n.w(), n.h()) };
        (n.right, n.bottom) = (n.left + w, n.top + h);
        let to = win::monitor_at(pt);
        if self.mdi.is_none() && to.handle != win::monitor_of(self.hwnd).handle {
            let m = to.work;
            let (x, y) = (m.left + m.w() / 2 - w / 2, m.top + m.h() / 2 - h / 2);
            set_normal_screen(&mut pl, self.hwnd, Rect::new(x, y, x + w, y + h), None);
        } else {
            pl.set_normal(n); // already in placement coordinates
        }
        win::set_placement(self.hwnd, &pl);
    }

    fn notify_start_once(&mut self) {
        if !self.notified {
            win::notify_size_move(self.hwnd, true, !self.info.ssizemove, self.conf.notify_win_event);
            self.notified = true;
        }
    }

    fn nosend(&self) -> u32 {
        if self.conf.mv.ignore_mmi != 0 { SWP_NOSENDCHANGING } else { 0 }
    }

    /// WM_SIZING is sent for this rect: a resize (edges set), not SSizeMove,
    /// and with IgnoreMinMaxInfo only for sizes the app itself accepts.
    fn kick_ok(&self, r: &Xywh) -> bool {
        !self.moveonly
            && self.rz.rx != 0
            && self.rz.ry != 0
            && !self.info.ssizemove
            && self.real_mm.is_none_or(|(mn, mx)| mn.x <= r.w && r.w <= mx.x && mn.y <= r.h && r.h <= mx.y)
    }

    /// RefreshRate: give the app time to paint (frames coalesce meanwhile).
    fn pause(&self) {
        let ms = self.conf.mv.refresh_ms;
        if ms != 0 {
            std::thread::sleep(Duration::from_millis(u64::from(ms)));
        }
    }

    /// StickyResize applies to this frame.
    fn sticky_active(&self) -> bool {
        self.action.ac == Ac::Resize && sticky::should_resize_touching(self.conf.mv.sticky, self.shift)
    }

    /// The resized window's gap rect for outer rect `r`.
    fn ours(&self, r: Xywh) -> Rect {
        let bd = self.borders;
        Rect::new(r.x + bd.left, r.y + bd.top, r.x + r.w - bd.right, r.y + r.h - bd.bottom)
    }

    /// One frame: the real window (FullWin) or the hollow frame, plus the
    /// sticky neighbours.
    fn present(&mut self) {
        let mut sticky = self.sticky_active();
        if sticky && !self.touching_ok {
            // Neighbours of the window as it is now (not yet moved in hollow mode).
            let me = gap_rect(self.hwnd, self.conf.snap_gap).unwrap_or_default();
            sticky::enumerate(self.hwnd, me, self.mdi.as_ref(), &self.conf, &mut self.b.touching);
            self.touching_ok = true;
        }
        sticky &= !self.b.touching.is_empty();
        if !self.full_win {
            self.present_hollow();
            if sticky {
                let ours = self.ours(self.last);
                sticky::apply(ours, &self.origin_area, &mut self.b.touching);
            }
        } else if sticky {
            let mut r = self.last;
            if self.kick_ok(&r) {
                self.notify_start_once();
                kick_back(self.hwnd, self.rz.rx, self.rz.ry, &mut r);
                self.last = r;
            }
            let ours = self.ours(r);
            sticky::apply(ours, &self.origin_area, &mut self.b.touching);
            self.notify_start_once();
            self.defer_all();
            self.pause();
        } else {
            self.move_window_now();
        }
    }

    /// MoveTransWin: WM_SIZING for grid apps, then the frame at the future visible rect.
    fn present_hollow(&mut self) {
        let mut r = self.last;
        if self.kick_ok(&r) {
            self.notify_start_once();
            kick_back(self.hwnd, self.rz.rx, self.rz.ry, &mut r);
            self.last = r;
        }
        let bd = win::borders(self.hwnd);
        let vis = feedback::frame_rect(r, bd, None);
        let c = Pt { x: (vis.left + vis.right) / 2, y: (vis.top + vis.bottom) / 2 };
        // Dropped on a monitor with another scale, Windows will rescale the window.
        let m = win::monitor_at(c);
        let n = wm::monitor_dpi(m.handle);
        let scale = (m.handle != self.origin_monitor && restore_flag(self.hwnd) == 0 && n != 0 && self.origin_mon_dpi != 0).then_some((n, self.origin_mon_dpi));
        overlay::frame_show(if scale.is_some() { feedback::frame_rect(r, bd, scale) } else { vis });
    }

    /// Hollow mode, button released: apply the frame to the real window.
    fn commit_hollow(&mut self) {
        self.notify_start_once();
        if self.pending_max {
            self.maximize_at(self.prevpt, true, false);
        } else if self.action.ac == Ac::Resize && self.b.touching.iter().any(|n| n.touched) {
            self.defer_all();
        } else if win::is_zoomed(self.hwnd) || is_window_snapped(self.hwnd) {
            restore_window_to_in(self.hwnd, self.last, self.mdi.as_ref(), self.conf.mv.ignore_mmi != 0);
        } else {
            self.moveonly = win::window_rect(self.hwnd).is_some_and(|c| c.w() == self.last.w && c.h() == self.last.h);
            self.move_window_now();
        }
    }

    /// The touched neighbours and the window itself in one DeferWindowPos batch
    /// (one SetWindowPos each if the batch fails).
    fn defer_all(&mut self) {
        const F: u32 = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER;
        let (mdi, me, last, nosend) = (self.mdi, self.hwnd, self.last, self.nosend());
        let items = &mut self.b.deferred;
        items.clear();
        items.extend(self.b.touching.iter().filter(|n| n.touched).map(|n| (n.hwnd, mdi::to_parent(mdi.as_ref(), sticky::outer(n)), F)));
        items.push((me, mdi::to_parent(mdi.as_ref(), last), F | nosend));
        if !wm::defer_positions(items) {
            for &(h, r, f) in items.iter() {
                win::set_window_pos(h, Hwnd::NULL, r, f);
            }
        }
    }

    /// MoveWindowNow (full-window drag mode, and the hollow commit).
    fn move_window_now(&mut self) {
        let mut r = self.last;
        let unchanged = self.origin_dpi == win::dpi_for_window(self.hwnd) && win::window_rect(self.hwnd) == Some(rect_of(r));
        if unchanged {
            return;
        }
        let base = SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE | self.nosend();
        let flags = if !self.moveonly {
            base
        } else if self.thick {
            base | SWP_NOSIZE
        } else {
            base | SWP_NOSIZE | SWP_ASYNCWINDOWPOS
        };
        self.notify_start_once();
        if self.kick_ok(&r) {
            kick_back(self.hwnd, self.rz.rx, self.rz.ry, &mut r);
        }
        win::set_window_pos(self.hwnd, Hwnd::NULL, mdi::to_parent(self.mdi.as_ref(), r), flags);
        if flags & SWP_ASYNCWINDOWPOS != 0 {
            win::sync_paint(self.hwnd);
        }
        self.pause();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_remaximize_rules() {
        assert_eq!(remax(true, true, false, false, false, true), Some((true, false)));
        assert_eq!(remax(true, false, true, false, false, true), Some((false, true)));
        assert_eq!(remax(false, true, false, false, false, true), None); // option off
        assert_eq!(remax(true, false, false, false, false, true), None); // was neither
        assert_eq!(remax(true, true, false, true, false, true), None); // Shift at release
        assert_eq!(remax(true, true, false, false, true, true), None); // MDI child
        assert_eq!(remax(true, true, false, false, false, false), None); // same monitor
    }

    #[test]
    fn rolled_window_keeps_grab_point() {
        // 800x600 rolled to 36 px, grabbed 15 px below its top: no 600/36 scaling.
        let wnd = Rect::new(100, 200, 900, 236);
        let pt = Pt { x: 500, y: 215 };
        let prop = proportional_offset(pt, &wnd, 800, 600);
        assert_eq!(rolled_offset(prop, pt, &wnd, false, 36), Pt { x: 400, y: 15 });
        assert_eq!(rolled_offset(prop, pt, &wnd, true, 36), Pt { x: prop.x, y: 18 });
    }
}
