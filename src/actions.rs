//! The click / keyboard / menu actions of C SClickActions (hooks.c:4900-4972)
//! plus Restore (hooks.c:5187): Restore, Minimize, Maximize, Center, Center2,
//! AlwaysOnTop (+ pin), Close, Lower, Focus, Borderless, Kill, Pause, Resume,
//! RevealExe, MaximizeHV, MinAllOther, MoveOnOff, Step, Roll; and the wheel
//! forms of Roll, Lower and Maximize (DoWheelActions, `ctx.delta != 0`).
//! Everything runs on the worker thread, which may wait on other programs;
//! pins are made on the main thread through `app::post`.
#![forbid(unsafe_code)]

use crate::action::{Ac, Action, Ctx, Dir, DOWN, UP};
use crate::actgeom::{self, RollOp};
use crate::blacklist::Blacklist;
use crate::buttons::{HTCLOSE, HTHELP, HTMAXBUTTON, HTMINBUTTON};
use crate::config::{hex_tokens, Config, Ini};
use crate::gate::{self, Names};
use crate::geom::{move_snap, Pt, Rect, Xywh, ROLLED, SNAPPED, SNCLEAR, SNMAXH, SNMAXW, SNTHENROLLED};
use crate::win::{self, process, wm, wnd, Hwnd, Prop};
use crate::{app, mdi, pin, winlist, worker};
use std::cell::RefCell;
use std::sync::atomic::Ordering::Relaxed;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_MENU};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SC_CLOSE, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, SM_CYMIN, SWP_ASYNCWINDOWPOS, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOOWNERZORDER, SWP_NOSENDCHANGING, SWP_NOSIZE, SWP_NOZORDER, SW_RESTORE, SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, WM_MDIACTIVATE,
    WS_CHILD, WS_EX_MDICHILD, WS_EX_TOPMOST, WS_MINIMIZEBOX,
};

/// [Advanced] TopmostIndicator; [Input] PinColor; [Performance] PinRate;
/// [Blacklist] Pause.
#[derive(Clone, Debug, Default)]
pub struct ActionsConf {
    /// Pin on windows made topmost by AlwaysOnTop.
    pub topmost_indicator: bool,
    /// PinColor bytes 1-3 as a COLORREF (0x00BBGGRR).
    pub pin_color: u32,
    /// PinColor byte 4: the letter drawn on the pin (0: none).
    pub pin_char: u16,
    /// Pin refresh period in ms (1..=255).
    pub pin_rate: u32,
    /// Never paused, resumed or killed.
    pub pause: Blacklist,
}

/// dni default of [Blacklist] Pause.
pub const DEF_PAUSE: &str = "taskmgr.exe,explorer.exe,dwm.exe,Virtual PC.exe,AltSnap.exe";

impl ActionsConf {
    pub fn load(ini: &Ini) -> Self {
        // C reads the four hex bytes into UCHARs: missing ones are 0, larger values wrap.
        let pc = hex_tokens(ini.str("Input", "PinColor", "FF FF 00 54"), 4);
        let b = |i: usize| pc.get(i).map_or(0, |&v| v as u8);
        ActionsConf {
            topmost_indicator: ini.flag("Advanced", "TopmostIndicator", true),
            pin_color: u32::from(b(0)) | u32::from(b(1)) << 8 | u32::from(b(2)) << 16,
            pin_char: u16::from(b(3)),
            pin_rate: u32::from(ini.byte("Performance", "PinRate", 32).max(1)),
            pause: ini.list("Blacklist", "Pause", DEF_PAUSE),
        }
    }
}

/// Worker thread (via `action::dispatch`).
pub fn run(a: Action, ctx: &Ctx) {
    let (h, c) = (ctx.hwnd, &*ctx.conf);
    if h.is_null() {
        return;
    }
    let delta = i32::from(ctx.delta);
    match a.ac {
        Ac::Restore => restore(ctx),
        Ac::Minimize => win::sys_command(h, SC_MINIMIZE),
        Ac::Maximize if delta != 0 => max_rest_min(ctx, delta),
        Ac::Maximize if ctx.shift => win::sys_command(h, SC_MINIMIZE),
        Ac::Maximize => {
            if resizable(h, c) {
                toggle_max(h);
            }
        }
        Ac::Center | Ac::Center2 => center(h, mon_pt(ctx), c, !ctx.shift, a.ac == Ac::Center2, false),
        Ac::AlwaysOnTop => toggle_topmost(h, c),
        Ac::Close => win::sys_command(h, SC_CLOSE),
        Ac::Lower => lower(ctx, delta, ctx.shift, ctx.ctrl),
        Ac::Focus if a.fl == 0 => lower(ctx, 120, ctx.shift, true),
        Ac::Focus => {
            if let Some(t) = a.dir().and_then(|d| find_tiled(h, d, c)) {
                really_set_foreground(t);
            }
        }
        Ac::Borderless => borderless(h, ctx.shift),
        Ac::Kill => signal(ctx, Signal::Kill),
        Ac::Pause => signal(ctx, Signal::Pause),
        Ac::Resume => signal(ctx, Signal::Resume),
        Ac::RevealExe => reveal(h),
        Ac::MaximizeHV => maximize_hv(ctx),
        Ac::MinAllOther => min_all_other(h, ctx.shift),
        Ac::MoveOnOff => {
            if win::prop_get(h, Prop::MoveOff) != 0 {
                win::prop_remove(h, Prop::MoveOff);
            } else {
                win::prop_set(h, Prop::MoveOff, 1);
            }
        }
        Ac::Step => step(h, a, c),
        Ac::Roll => roll(h, if delta != 0 { delta } else { roll_dir(a.fl) }),
        _ => {}
    }
}

/// ReallySetForegroundWindow (hooks.c:2636): a Ctrl tap gives us the right
/// to change the foreground window. Worker thread (BringWindowToTop can wait).
pub fn really_set_foreground(h: Hwnd) {
    if h.is_null() || win::foreground() == h {
        return;
    }
    // BringWindowToTop would block the worker until a frozen window answers.
    if !wm::responds(h, wm::ALIVE_MS) {
        return;
    }
    if !win::async_key_down(VK_CONTROL as u8) && !win::async_key_down(VK_MENU as u8) {
        win::send_key_tap(VK_CONTROL as u8);
    }
    win::bring_to_top(h);
    win::set_foreground(h);
}

/// Center / Center2 placement, also used by window lists to bring a window to
/// the cursor's monitor. `pt` picks the monitor; `restore_size`: pre-snap
/// size; `full`: whole monitor instead of the work area; `trim`: shrink to
/// fit. Worker thread.
pub fn center(h: Hwnd, pt: Pt, c: &Config, restore_size: bool, full: bool, trim: bool) {
    let size = if restore_size { origin_size(h, c) } else { win::window_rect(h).map(|r| (r.w(), r.h())) };
    let Some((w, hh)) = size else { return };
    let r = actgeom::center_rect(area(h, pt, full), w, hh, win::borders(h), trim);
    worker::place(h, r, c);
}

/// SetWindowLevel (unfuck.h:1590): Z-order change only, never waits.
pub(crate) fn set_level(h: Hwnd, after: Hwnd) {
    win::set_window_pos(h, after, Xywh::default(), SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
}

// ------------------------------------------------------------ helpers

/// Point that picks the monitor: the click point, or the window's own
/// monitor for a keyboard shortcut on the foreground window.
fn mon_pt(ctx: &Ctx) -> Pt {
    if ctx.ignore_pt() {
        let m = win::monitor_of(ctx.hwnd).full;
        Pt { x: (m.left + m.right) / 2, y: (m.top + m.bottom) / 2 }
    } else {
        ctx.pt
    }
}

/// The MDIClient of an MDI document; None for a top-level window.
fn mdi_of(h: Hwnd) -> Option<mdi::Mdi> {
    (win::exstyle(h) & WS_EX_MDICHILD != 0).then(|| mdi::info(win::parent(h))).flatten()
}

/// GetMonitorRect (hooks.c:1615): the MDIClient area for an MDI document,
/// else the work area (or `full` monitor) at `pt`. Screen coordinates.
fn area(h: Hwnd, pt: Pt, full: bool) -> Rect {
    if let Some(m) = mdi_of(h) {
        return m.area;
    }
    let m = win::monitor_at(pt);
    if full { m.full } else { m.work }
}

/// SetForegroundWindowL (hooks.c:2655): an MDI document is activated inside
/// its frame, and the frame comes to the foreground.
fn set_foreground_l(h: Hwnd) {
    if win::exstyle(h) & WS_EX_MDICHILD == 0 {
        really_set_foreground(h);
    } else {
        really_set_foreground(win::root(h));
        win::post(win::parent(h), WM_MDIACTIVATE, h.as_isize() as usize, 0);
    }
}

/// SetOriginFromRestoreData (hooks.c:2071) for a one-shot move: the restored
/// size, or the pre-snap size when AltSnap snapped the window.
fn origin_size(h: Hwnd, c: &Config) -> Option<(i32, i32)> {
    let n = win::placement(h)?.normal();
    let (flag, rw, rh) = worker::restore_data(h);
    if flag & SNCLEAR != 0 || c.smart_aero & 4 != 0 {
        worker::clear_restore_data(h);
    } else if flag != 0 && !win::is_zoomed(h) {
        return Some((rw, rh));
    }
    Some((n.w(), n.h()))
}

/// IsResizable (hooks.c:534).
fn resizable(h: Hwnd, c: &Config) -> bool {
    gate::resizable(c, win::style(h), win::prop_get(h, Prop::Style) != 0, &Names::of(h)) & 1 != 0
}

fn toggle_max(h: Hwnd) {
    win::sys_command(h, if win::is_zoomed(h) { SC_RESTORE } else { SC_MAXIMIZE });
}

/// GetRootOwner (unfuck.h:1228): climb parents / owners while they are visible.
fn root_owner(mut h: Hwnd) -> Hwnd {
    for _ in 0..2048 {
        let p = if win::style(h) & WS_CHILD != 0 { win::parent(h) } else { win::owner(h) };
        if p.is_null() || p == h || !win::is_visible(p) {
            break;
        }
        h = p;
    }
    h
}

/// `h` matches `list`. Our own windows never match: reading their title from
/// this thread would send them a message.
fn listed(list: &Blacklist, h: Hwnd) -> bool {
    !list.is_empty() && win::window_pid(h) != win::current_pid() && Names::of(h).listed(list)
}

fn roll_dir(fl: u8) -> i32 {
    match fl {
        UP => 1,
        DOWN => -1,
        _ => 0,
    }
}

// ------------------------------------------------------------ actions

/// Restore (hooks.c:5187): an AltSnap-snapped window gets its pre-snap size
/// back around the click point.
fn restore(ctx: &Ctx) {
    let h = ctx.hwnd;
    let (flag, rw, rh) = worker::restore_data(h);
    if flag & SNAPPED == 0 {
        return;
    }
    worker::clear_restore_data(h);
    let Some(rc) = win::window_rect(h) else { return };
    let x = actgeom::double_clamp(ctx.pt.x, rc.left, rc.right, rw);
    let y = actgeom::double_clamp(ctx.pt.y, rc.top, rc.bottom, rh);
    worker::place(h, Xywh { x, y, w: rw, h: rh }, &ctx.conf);
}

/// TogglesAlwaysOnTop (hooks.c:4400): on the root owner, with its pin.
fn toggle_topmost(h: Hwnd, c: &Config) {
    let r = root_owner(h);
    let top = win::exstyle(r) & WS_EX_TOPMOST != 0;
    set_level(r, if top { Hwnd::NOTOPMOST } else { Hwnd::TOPMOST });
    if c.act.topmost_indicator {
        if top {
            app::post(move || pin::destroy_for(r));
        } else {
            app::post(move || pin::create(r));
        }
    }
    really_set_foreground(r); // C issue #442
}

/// Top of its band without activation. C did TOPMOST then NOTOPMOST on
/// every window, which silently unpinned topmost ones.
fn raise(h: Hwnd) {
    let top = win::exstyle(h) & WS_EX_TOPMOST != 0;
    set_level(h, Hwnd::TOPMOST);
    if !top {
        set_level(h, Hwnd::NOTOPMOST);
    }
}

/// ActionLower (hooks.c:3405). `delta` > 0 raises (Focus, wheel up), < 0 or
/// 0 lowers; `fg`: also activate when raising.
fn lower(ctx: &Ctx, delta: i32, shift: bool, fg: bool) {
    let (h, c) = (ctx.hwnd, &*ctx.conf);
    if delta > 0 {
        if shift {
            toggle_max(h);
        } else {
            if c.auto_focus || fg {
                set_foreground_l(h);
            }
            raise(h);
        }
    } else if delta == 0 && (ctx.ctrl || matches!(ctx.hittest, HTMINBUTTON | HTMAXBUTTON | HTCLOSE | HTHELP)) {
        toggle_topmost(h, c);
    } else if shift {
        win::sys_command(h, SC_MINIMIZE);
    } else {
        if h == win::root(win::foreground()) {
            if let Some(t) = next_below(h, c) {
                really_set_foreground(t);
            }
        }
        set_bottom_most(h, c);
    }
}

/// Window to activate when the foreground one is lowered: the first
/// alt-tab-able, not minimized one below it (C took the raw next window,
/// often an invisible one).
fn next_below(h: Hwnd, c: &Config) -> Option<Hwnd> {
    let own = win::current_pid();
    let mut t = h;
    for _ in 0..1024 {
        t = win::next(t);
        if t.is_null() {
            break;
        }
        // A hung window would block BringWindowToTop (and this thread) until it recovers.
        if win::window_pid(t) != own && !win::is_iconic(t) && !win::is_hung(t) && win::root(t) != h && winlist::alt_tab_able(t, c) {
            return Some(t);
        }
    }
    None
}

/// SetBottomMost (hooks.c:3384): to the bottom, but above the first visible
/// Bottommost window below it, unless `h` is one itself.
fn set_bottom_most(h: Hwnd, c: &Config) {
    let mut low = Hwnd::BOTTOM;
    if !c.bottommost.is_empty() && !listed(&c.bottommost, h) {
        let mut t = h;
        for _ in 0..1024 {
            t = win::next(t);
            if t.is_null() {
                break;
            }
            if win::is_visible(t) && !win::is_iconic(t) && listed(&c.bottommost, t) {
                low = win::prev(t);
                break;
            }
        }
    }
    if !low.is_null() && low != h {
        set_level(h, low);
    }
}

/// ActionMaxRestMin (hooks.c:3434): the wheel form of Maximize.
fn max_rest_min(ctx: &Ctx, delta: i32) {
    let (h, c) = (ctx.hwnd, &*ctx.conf);
    if ctx.shift {
        return lower(ctx, delta, false, ctx.ctrl);
    }
    let zoomed = win::is_zoomed(h);
    if delta > 0 {
        if !zoomed && resizable(h, c) {
            win::sys_command(h, SC_MAXIMIZE);
        }
    } else {
        win::sys_command(h, if zoomed { SC_RESTORE } else { SC_MINIMIZE });
    }
    if c.auto_focus {
        set_foreground_l(h);
    }
}

/// FindTiledWindow (hooks.c:4770): the alt-tab-able window next to `h` in
/// direction `d`.
fn find_tiled(h: Hwnd, d: Dir, c: &Config) -> Option<Hwnd> {
    let o = worker::gap_rect(h, c.snap_gap)?;
    let own = win::current_pid();
    let (mut hs, mut rs) = (Vec::new(), Vec::new());
    win::enum_windows(|w| {
        // Minimized windows (parked at -32000) are no neighbours; hung ones would block the focus change.
        if w != h && win::window_pid(w) != own && !win::is_iconic(w) && !win::is_hung(w) && winlist::alt_tab_able(w, c) {
            if let Some(r) = worker::gap_rect(w, c.snap_gap) {
                hs.push(w);
                rs.push(r);
            }
        }
        true
    });
    actgeom::find_tiled(o, &rs, d).map(|i| hs[i])
}

/// ActionBorderless (hooks.c:4046): toggles the frame, the old style kept in Prop::Style.
fn borderless(h: Hwnd, shift: bool) {
    if !wm::responds(h, wm::ALIVE_MS) {
        return; // SetWindowLongPtr waits for the window
    }
    let old = win::prop_remove(h, Prop::Style) as u32;
    let new = if old != 0 {
        actgeom::restored_style(old, win::style(h))
    } else {
        let s = win::style(h);
        if s == 0 {
            return;
        }
        win::prop_set(h, Prop::Style, s as usize);
        actgeom::borderless_style(s, shift)
    };
    win::set_style(h, new);
    let Some(r) = win::window_rect(h) else { return };
    // Windows 10 DWM draws the new frame only after two resizes.
    let f = SWP_ASYNCWINDOWPOS | SWP_NOMOVE | SWP_NOZORDER;
    win::set_window_pos(h, Hwnd::NULL, Xywh { x: r.left, y: r.top, w: r.w(), h: r.h() + 1 }, f | SWP_FRAMECHANGED);
    win::set_window_pos(h, Hwnd::NULL, Xywh { x: r.left, y: r.top, w: r.w(), h: r.h() }, f);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Signal {
    Kill,
    Pause,
    Resume,
}

/// Never killed or paused whatever [Blacklist] Pause says: ending them stops
/// Windows, pausing them freezes the desktop. ApplicationFrameHost (left
/// when a Store app frame has no app child) hosts every Store app window.
const PROTECTED: [&str; 8] =
    ["csrss.exe", "dwm.exe", "lsass.exe", "services.exe", "smss.exe", "wininit.exe", "winlogon.exe", "ApplicationFrameHost.exe"];

/// The idle and System processes, ourselves and the PROTECTED programs.
fn protected(pid: u32, own: u32, exe: &str) -> bool {
    pid == 0 || pid == 4 || pid == own || PROTECTED.iter().any(|p| p.eq_ignore_ascii_case(exe))
}

/// The window a Ghost (DWM's stand-in for a frozen window) stands for.
fn ghost_target(h: Hwnd) -> Option<Hwnd> {
    if win::class_name(h) != "Ghost" {
        return Some(h);
    }
    Some(wnd::hung_window_from_ghost(h)).filter(|t| !t.is_null())
}

/// ActionKill / ActionPause (hooks.c:2545-2619) on the program of the window
/// (the Store app inside an ApplicationFrameHost frame).
fn signal(ctx: &Ctx, op: Signal) {
    let h = ctx.hwnd;
    let Some(t) = ghost_target(h) else {
        if op == Signal::Kill {
            win::sys_command(h, SC_CLOSE); // C: the hung window is unknown, close the ghost
        }
        return;
    };
    if op == Signal::Kill && ctx.shift {
        return; // C: "aggressive kill" was never written
    }
    let (pid, own) = (process::app_pid(t), win::current_pid());
    if protected(pid, own, "") {
        return;
    }
    let access = if op == Signal::Kill { process::TERMINATE } else { process::SUSPEND_RESUME };
    let Some(p) = process::open(pid, access) else { return };
    // The open handle pins the pid: if the window still maps to it, it is the same program.
    if process::app_pid(t) != pid || p.is_critical() {
        return;
    }
    let Some(path) = p.image_path() else { return };
    let exe = process::file_name(&path);
    if protected(pid, own, exe) || ctx.conf.act.pause.matches(exe, &win::window_text(t), &win::class_name(t)) {
        return;
    }
    match op {
        Signal::Kill => p.terminate(1),
        Signal::Pause => p.suspend(true),
        Signal::Resume => p.suspend(false),
    };
}

/// ActionRevealExe (hooks.c:2621): Explorer with the program selected.
fn reveal(h: Hwnd) {
    let Some(t) = ghost_target(h) else { return };
    if let Some(path) = process::image_path(process::app_pid(t)) {
        process::reveal_in_explorer(&path);
    }
}

/// MaximizeHV (hooks.c:4427): full height (Shift: full width), restorable.
fn maximize_hv(ctx: &Ctx) {
    let (h, c) = (ctx.hwnd, &*ctx.conf);
    if !resizable(h, c) {
        return;
    }
    let Some(rc) = win::window_rect(h) else { return };
    let Some((ow, oh)) = origin_size(h, c) else { return };
    let mon = area(h, mon_pt(ctx), false);
    worker::set_restore_data(h, ow, oh, SNAPPED | if ctx.shift { SNMAXW } else { SNMAXH }, win::dpi_for_window(h));
    worker::place(h, actgeom::maximize_hv(rc, mon, worker::gap_borders(h, c.snap_gap), ctx.shift), c);
}

thread_local! {
    /// MinAllOther (worker thread): the window it was used on and the windows it minimized.
    static MINALL: RefCell<(Hwnd, Vec<Hwnd>)> = const { RefCell::new((Hwnd::NULL, Vec::new())) };
}

/// MinimizeAllOtherWindows (hooks.c:4484): minimize every other window
/// (Shift: on this monitor); the same action on the same window brings them back.
fn min_all_other(h: Hwnd, this_monitor: bool) {
    let r = root_owner(h);
    let mon = this_monitor.then(|| win::monitor_of(r).handle);
    let on_mon = |w| mon.is_none_or(|m| win::monitor_of(w).handle == m);
    MINALL.with_borrow_mut(|(target, list)| {
        if *target == r {
            for &w in list.iter() {
                if win::is_window(w) && win::is_iconic(w) && on_mon(w) {
                    // Synchronous (keeps the order and a maximized state) unless the window is frozen.
                    if wm::responds(w, wm::ALIVE_MS) {
                        win::show_window(w, SW_RESTORE);
                    } else {
                        win::show_window_async(w, SW_RESTORE);
                    }
                    set_level(w, Hwnd::BOTTOM);
                }
            }
            really_set_foreground(r);
            *target = Hwnd::NULL;
            *list = Vec::new();
        } else {
            *target = r;
            list.clear();
            win::enum_windows(|w| {
                let w = root_owner(w);
                if w != r && win::is_visible(w) && !win::is_iconic(w) && win::style(w) & WS_MINIMIZEBOX != 0 && on_mon(w) && !list.contains(&w) {
                    win::sys_command(w, SC_MINIMIZE);
                    list.push(w);
                }
                true
            });
        }
    });
}

/// StepWindow (hooks.c:4534): `Step_<dir>_<px>`, snapping with a threshold
/// below the step; refused when the window would leave every monitor.
fn step(h: Hwnd, a: Action, c: &Config) {
    let Some((s, vertical, th)) = a.dir().and_then(|d| actgeom::step_params(d, a.wp, c.snap_threshold)) else { return };
    if win::is_zoomed(h) {
        worker::restore_to_monitor_size(h);
    }
    let Some(rc) = win::window_rect(h) else { return };
    let snap = worker::SNAP.load(Relaxed);
    let (mut mons, mut wnds) = (Vec::new(), Vec::new());
    worker::snap_targets(h, c, snap, &mut mons, &mut wnds);
    let (dx, dy) = if vertical { (0, s) } else { (s, 0) };
    let p = move_snap(Pt { x: rc.left + dx, y: rc.top + dy }, (rc.w(), rc.h()), &worker::gap_borders(h, c.snap_gap), &mons, &wnds, th, snap);
    // Only the stepping axis moves (and snaps).
    let to = if vertical { Pt { x: rc.left, y: p.y } } else { Pt { x: p.x, y: rc.top } };
    if !actgeom::rect_in_monitors(&Rect::new(to.x, to.y, to.x + rc.w(), to.y + rc.h()), &mons) {
        return;
    }
    let mut flags = SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_NOSIZE | SWP_ASYNCWINDOWPOS;
    if c.mv.ignore_mmi != 0 {
        flags |= SWP_NOSENDCHANGING;
    }
    win::set_window_pos(h, Hwnd::NULL, mdi::to_parent(mdi_of(h).as_ref(), Xywh { x: to.x, y: to.y, w: 0, h: 0 }), flags);
}

/// RollWindow (hooks.c:3598): `delta` > 0 roll up to the caption, < 0
/// unroll, 0 toggle. A rolled maximized window stays maximized (no restore data).
fn roll(h: Hwnd, delta: i32) {
    let Some(rc) = win::window_rect(h) else { return };
    let zoomed = win::is_zoomed(h);
    let mon = win::monitor_of(h);
    let mx_rolled = zoomed && actgeom::is_mx_rolled(rc.h(), mon.work.h());
    let rolled = worker::restore_flag(h) & ROLLED != 0;
    // NOSENDCHANGING: the app's minimum height cannot veto the roll.
    const F: u32 = SWP_NOMOVE | SWP_NOZORDER | SWP_NOSENDCHANGING | SWP_ASYNCWINDOWPOS;
    let height = |hh| Xywh { x: 0, y: 0, w: rc.w(), h: hh };
    match actgeom::roll_op(zoomed, mx_rolled, rolled, delta) {
        RollOp::Nothing => {}
        RollOp::Shrink { save } => {
            let dpi = win::dpi_for_window(h);
            if save {
                let flag = ROLLED | if worker::is_window_snapped(h) { SNTHENROLLED } else { 0 };
                worker::set_restore_data(h, rc.w(), rc.h(), flag, dpi);
            }
            // The monitor's DPI: a DPI-unaware window (dpi 96) has its caption scaled up to it.
            let mdpi = match wm::monitor_dpi(mon.handle) {
                0 => dpi,
                d => d,
            };
            win::set_window_pos(h, Hwnd::NULL, height(win::metric(SM_CYMIN, mdpi)), F);
        }
        RollOp::Unroll => {
            let (_, _, hh) = worker::restore_data(h);
            worker::clear_restore_data(h);
            if hh > 0 {
                win::set_window_pos(h, Hwnd::NULL, height(hh), F);
            }
        }
        RollOp::Remaximize => {
            // Minimize then maximize again: Windows lays the maximized size out anew.
            let Some(mut pl) = win::placement(h) else { return };
            pl.set_async(true);
            pl.set_show_cmd(SW_SHOWMINIMIZED as u32);
            win::set_placement(h, &pl);
            pl.set_show_cmd(SW_SHOWMAXIMIZED as u32);
            win::set_placement(h, &pl);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conf_defaults_and_pin_color() {
        let d = ActionsConf::load(&Ini::default());
        assert!(d.topmost_indicator);
        assert_eq!((d.pin_color, d.pin_char, d.pin_rate), (0x0000_FFFF, u16::from(b'T'), 32));
        assert!(d.pause.matches("AltSnap.exe", "", "") && d.pause.matches("TASKMGR.EXE", "x", "y") && !d.pause.matches("notepad.exe", "", ""));
        let c = ActionsConf::load(&Ini::from_text(
            "[Input]\nPinColor=12 34 56\n[Advanced]\nTopmostIndicator=0\n[Performance]\nPinRate=0\n[Blacklist]\nPause=\n",
        ));
        assert!(!c.topmost_indicator);
        assert_eq!((c.pin_color, c.pin_char, c.pin_rate), (0x0056_3412, 0, 1));
        assert!(c.pause.is_empty());
        let c = ActionsConf::load(&Ini::from_text("[Input]\nPinColor=1FF 00 80 41\n[Performance]\nPinRate=300\n"));
        assert_eq!((c.pin_color, c.pin_char, c.pin_rate), (0x0080_00FF, 0x41, 32));
    }

    #[test]
    fn template_matches_defaults() {
        let (t, d) = (ActionsConf::load(&Ini::from_text(crate::config::TEMPLATE)), ActionsConf::load(&Ini::default()));
        assert_eq!((t.topmost_indicator, t.pin_color, t.pin_char, t.pin_rate), (d.topmost_indicator, d.pin_color, d.pin_char, d.pin_rate));
        assert!(crate::config::TEMPLATE.contains(DEF_PAUSE));
    }

    #[test]
    fn protected_processes() {
        assert!(protected(0, 99, "x.exe") && protected(4, 99, "x.exe") && protected(99, 99, "x.exe"));
        assert!(protected(10, 99, "CSRSS.EXE") && protected(10, 99, "dwm.exe") && protected(10, 99, "winlogon.exe"));
        assert!(protected(10, 99, "applicationframehost.exe"));
        assert!(!protected(10, 99, "notepad.exe") && !protected(10, 0, "explorer.exe"));
    }

    #[test]
    fn roll_parameter() {
        assert_eq!((roll_dir(UP), roll_dir(DOWN), roll_dir(0), roll_dir(5)), (1, -1, 0, 0));
    }
}
