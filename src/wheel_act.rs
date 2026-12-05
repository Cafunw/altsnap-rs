//! Worker side of Mute, Volume, Transparency, Zoom, Zoom2, HScroll, AltTab
//! and the stacked-window cycling shared by the wheel (NPStacked,
//! NPStacked2) and the clicks/keys (NStacked, NStacked2, PStacked, PStacked2;
//! C ActionAltTab with delta +-120).
#![forbid(unsafe_code)]

use crate::action::{Ac, Action, Ctx};
use crate::config::Config;
use crate::geom::{self, Pt, Xywh};
use crate::wheel_math::{self as m, ZoomIn};
use crate::win::{self, audio, wm, Hwnd};
use crate::winlist::{self, ListKind};
use crate::{actions, mdi, worker};
use std::cell::Cell;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON, VK_SHIFT, VK_XBUTTON1, VK_XBUTTON2};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BS_GROUPBOX, BS_TYPEMASK, LWA_ALPHA, LWA_COLORKEY, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, WM_MDIACTIVATE,
    WM_MOUSEHWHEEL, WS_EX_LAYERED, WS_EX_MDICHILD, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOPMOST,
};

thread_local! {
    /// ScaleDeltaAndAccum's accumulator, shared by Volume and Transparency like C.
    static ACC: Cell<i32> = const { Cell::new(0) };
}

fn scale(delta: i16, tar: i32) -> i32 {
    let mut acc = ACC.get();
    let step = m::scale_delta(&mut acc, delta.into(), tar);
    ACC.set(acc);
    step
}

/// Worker thread (via `action::dispatch`). `ctx.delta` is the wheel delta,
/// 0 for a click or key (then the click form runs: Transparency toggles /
/// steps by `a.fl`/`a.wp`, NStacked = +120, PStacked = -120; the wheel-only
/// actions do nothing, like C).
pub fn run(a: Action, ctx: &Ctx) {
    let (h, c, d) = (ctx.hwnd, &*ctx.conf, ctx.delta);
    let stacked = |laser| ListKind::Stacked { laser };
    match (a.ac, d) {
        (Ac::Mute, _) => win::send_key_tap(m::VK_VOLUME_MUTE),
        (Ac::Transparency, 0) => transparency(h, |cur| m::click_alpha(a.fl, a.wp, cur, c.wheel.min_alpha)),
        (Ac::Transparency, _) => {
            let step = scale(d, i32::from(if ctx.shift { c.wheel.alpha_delta_shift } else { c.wheel.alpha_delta }));
            if step != 0 {
                transparency(h, |cur| m::wheel_alpha(cur, step, c.wheel.min_alpha));
            }
        }
        (Ac::NStacked, _) => alt_tab(ctx, 120, stacked(ctx.shift)),
        (Ac::NStacked2, _) => alt_tab(ctx, 120, stacked(!ctx.shift)),
        (Ac::PStacked, _) => alt_tab(ctx, -120, stacked(ctx.shift)),
        (Ac::PStacked2, _) => alt_tab(ctx, -120, stacked(!ctx.shift)),
        (_, 0) => {}
        (Ac::Volume, _) => volume(d, ctx.shift),
        (Ac::HScroll, _) => hscroll(ctx.child, ctx.pt, d.saturating_neg()),
        (Ac::Zoom | Ac::Zoom2, _) => zoom(c, ctx, a.ac == Ac::Zoom2),
        (Ac::AltTab, _) => alt_tab(ctx, d, if ctx.shift { stacked(false) } else { ListKind::AltTab { all_monitors: false } }),
        (Ac::NPStacked, _) => alt_tab(ctx, d, stacked(ctx.shift)),
        (Ac::NPStacked2, _) => alt_tab(ctx, d, stacked(!ctx.shift)),
        _ => {}
    }
}

/// ActionVolume: volume keys (the shell shows its OSD), muting instead of
/// reaching 0. Shift = 5 steps per notch.
fn volume(d: i16, shift: bool) {
    let n = scale(d, if shift { 5 } else { 1 }).unsigned_abs();
    if n == 0 {
        return;
    }
    let (vk, times) = m::volume_keys(n, d > 0, audio::volume_state());
    for _ in 0..times {
        win::send_key_tap(vk);
    }
}

/// SetWindowAlpha with `f(current alpha)`. Current = 255 unless layered with
/// LWA_ALPHA (C reused the previous window's alpha); a colour key is kept.
/// Per-pixel-alpha (UpdateLayeredWindow) and DirectComposition windows are
/// left alone, like MoveTrans: changing their layered style breaks them.
fn transparency(h: Hwnd, f: impl FnOnce(u8) -> u8) {
    let ex = win::exstyle(h);
    if ex & WS_EX_NOREDIRECTIONBITMAP != 0 {
        return;
    }
    let (key, cur, flags) = if ex & WS_EX_LAYERED != 0 {
        let Some(attrs) = win::layered_attrs(h) else { return };
        attrs
    } else {
        (0, 255, 0)
    };
    let a = f(if flags & LWA_ALPHA != 0 { cur } else { 255 });
    if a == 255 && flags & LWA_COLORKEY == 0 {
        if ex & WS_EX_LAYERED != 0 {
            win::set_exstyle(h, ex & !WS_EX_LAYERED);
        }
    } else if ex & WS_EX_LAYERED != 0 || win::set_exstyle(h, ex | WS_EX_LAYERED) {
        win::set_layered_attrs(h, key, a, flags | LWA_ALPHA);
    }
}

/// ScrollPointedWindow (hooks.c:2986): WM_MOUSEHWHEEL to the control under
/// the cursor, looking through a group box. Posted (C sent it from the hook).
fn hscroll(child: Hwnd, pt: Pt, delta: i16) {
    let mut h = child;
    if win::style(h) & BS_TYPEMASK as u32 == BS_GROUPBOX as u32 && win::class_name(h).eq_ignore_ascii_case("Button") {
        // WindowFromPoint skips disabled windows.
        win::wheel::enable_window(h, false);
        h = win::window_from_point(pt);
        win::wheel::enable_window(child, true);
        if h.is_null() {
            return;
        }
    }
    // GetAsyncKeyState reports physical buttons; MK_* flags are logical ones.
    let (l, r) = if win::swap_buttons() { (VK_RBUTTON, VK_LBUTTON) } else { (VK_LBUTTON, VK_RBUTTON) };
    let mk = m::mk_flags([l, r, VK_SHIFT, VK_CONTROL, VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2].map(|vk| win::async_key_down(vk as u8)));
    win::post(h, WM_MOUSEHWHEEL, m::wheel_wparam(delta, mk), m::makelparam(pt.x, pt.y));
}

/// ActionZoom (hooks.c:3649): grow / shrink by 1/ZoomFrac of the size, the
/// moving edges snapping (AutoSnap mode), within the min/max track size.
fn zoom(c: &Config, ctx: &Ctx, center: bool) {
    let h = ctx.hwnd;
    // SetWindowPlacement below would block this thread on a frozen window (place checks too late).
    if !wm::responds(h, wm::ALIVE_MS) {
        return;
    }
    // MDI document (C OffsetRectMDI / EnumMdi): the client area is its monitor, the other documents its windows.
    let mdi = if win::exstyle(h) & WS_EX_MDICHILD != 0 { mdi::info(win::parent(h)) } else { None };
    let Some(mut rc) = win::window_rect(h) else { return };
    if win::is_zoomed(h) {
        // shortcut: a maximized MDI document is left alone (C first restores it to the client size); port the worker's MDI restore if asked.
        if mdi.is_some() {
            return;
        }
        let Some(r) = worker::restore_to_monitor_size(h) else { return };
        rc = r;
    }
    worker::clear_restore_on_resize(h);
    let (rx, ry, ..) = geom::resize_edges(&rc, ctx.pt, c.center_fraction, c.sides_fraction, 1);
    let p = m::zoom_plan(&ZoomIn {
        rc,
        pt: ctx.pt,
        rx,
        ry,
        grow: ctx.delta > 0,
        center,
        ctrl: ctx.ctrl,
        shift: ctx.shift,
        frac: c.wheel.zoom_frac.into(),
        frac_shift: c.wheel.zoom_frac_shift.into(),
        snap_threshold: c.snap_threshold,
        auto_snap: c.auto_snap,
    });
    let mut r = p.r;
    if c.auto_snap != 0 {
        // A fresh enumeration per notch (C could reuse a stale one).
        let (mut mons, mut wnds) = (Vec::new(), Vec::new());
        match mdi {
            None => worker::snap_targets(h, c, c.auto_snap, &mut mons, &mut wnds),
            Some(m) => {
                mons.push(m.area);
                if c.auto_snap >= 2 {
                    // The worker's MDI enumeration: snappable, non-maximized sibling documents.
                    m.children(|d| {
                        if d != h && !win::is_zoomed(d) && worker::should_snap_to(d, c) {
                            if let Some(t) = worker::gap_rect(d, c.snap_gap).and_then(|r| geom::snap_target(r, &wnds)) {
                                wnds.push(t);
                            }
                        }
                    });
                }
            }
        }
        let bd = worker::gap_borders(h, c.snap_gap);
        geom::resize_snap_xy(&mut r, p.rx, p.ry, &bd, &mons, &wnds, p.thx, p.thy, c.auto_snap);
    }
    let (min, max) = wm::min_max_flags(h, c.mv.ignore_mmi);
    worker::place(h, m::zoom_finish(r, p.rx, p.ry, &rc, min, max), c);
}

/// ActionAltTab (hooks.c:3157): cycle the windows of `kind` (the documents
/// of the MDI client under the cursor first). Wheel up activates the bottom
/// one; down puts the top one below the last and activates the next.
fn alt_tab(ctx: &Ctx, delta: i16, kind: ListKind) {
    let c = &*ctx.conf;
    let mut list = Vec::new();
    if c.mdi {
        let hit = win::window_from_point(ctx.pt);
        let client = if win::class_name(hit) == "MDIClient" { Some(hit) } else { mdi::pick(hit, &c.mdis).1 };
        if let Some(client) = client {
            mdi_documents(ctx, client, kind, &mut list);
            if cycle(&list, delta, |d| {
                win::post(client, WM_MDIACTIVATE, d.as_isize() as usize, 0);
            }) {
                return;
            }
            list.clear();
        }
    }
    winlist::collect(kind, ctx, &mut list);
    // Placing a topmost window below a normal one would strip its always-on-top state.
    list.retain(|&w| win::exstyle(w) & WS_EX_TOPMOST == 0);
    cycle(&list, delta, actions::really_set_foreground);
}

/// False when there is nothing to cycle (fewer than two windows).
fn cycle(list: &[Hwnd], delta: i16, activate: impl Fn(Hwnd)) -> bool {
    let (Some(&first), Some(&last)) = (list.first(), list.last()) else { return false };
    if list.len() < 2 {
        return false;
    }
    if delta > 0 {
        activate(last);
    } else {
        win::set_window_pos(first, last, Xywh::default(), SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
        activate(list[1]);
    }
    true
}

/// The documents of `client` that EnumAltTabWindows / EnumStackedWindowsProc
/// would list (direct children only: C also listed their controls).
fn mdi_documents(ctx: &Ctx, client: Hwnd, kind: ListKind, out: &mut Vec<Hwnd>) {
    let c = &*ctx.conf;
    let t = c.snap_threshold;
    let reference = worker::gap_rect(ctx.hwnd, c.snap_gap);
    let mon = win::monitor_at(ctx.pt).handle;
    mdi::Mdi { client, ..Default::default() }.children(|d| {
        if !winlist::alt_tab_able(d, c) || win::is_iconic(d) {
            return;
        }
        let ok = match kind {
            ListKind::Stacked { laser } => match (reference, worker::gap_rect(d, c.snap_gap)) {
                (Some(r), Some(w)) => (laser || m::stacked(&r, &w, t / 2)) && (ctx.ignore_pt() || m::inflate(w, t).contains(ctx.pt)),
                _ => false,
            },
            _ => win::monitor_of(d).handle == mon,
        };
        if ok {
            out.push(d);
        }
    });
}
