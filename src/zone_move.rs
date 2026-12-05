//! Worker side of the zones: the zone under the cursor during a Move drag
//! (zones.c MoveSnapToZone), and the MZone / XZone actions
//! (MoveWindowToTouchingZone).
#![forbid(unsafe_code)]

use crate::action::{Ac, Action, Ctx, Dir};
use crate::config::Config;
use crate::geom::{clamp, Pt, Rect, ResizeCtx, Xywh, SNAPPED, SNCLEAR, SNZONE};
use crate::win::{self, wm, Hwnd, Prop};
use crate::{gate, worker, zone_ui, zones};
use std::sync::atomic::Ordering::Relaxed;
use windows_sys::Win32::UI::WindowsAndMessaging::WS_CHILD;

/// Target visible rect (gap applied) for a Move drag at `pt`, or None.
/// Worker thread: S4 calls it each Move frame after edge snapping, only for
/// a resizable, non-MDI target (C MoveSnapToZone's first test). `fast`: the
/// speed meter says the cursor is too fast (C keeps the previous point).
pub fn drag_zone(c: &Config, hwnd: Hwnd, pt: Pt, fast: bool) -> Option<Rect> {
    let z = &c.zones;
    if !z.enabled() {
        return None;
    }
    let pt = zones::slow_pt(pt, fast);
    // UseZones&8: Space, MB5 or Shift (ShiftSnaps) toggled the snap mode: no zones.
    if !zones::active() || (z.use_zones & 8 != 0 && worker::SNAP.load(Relaxed) != c.auto_snap) {
        zone_ui::hide_preview_unless_forced();
        return None;
    }
    zone_ui::show_preview(hwnd);
    let anchor = if z.use_zones & 4 != 0 {
        Some(zones::shift_pt())
    } else if worker::CTRL.load(Relaxed) {
        Some(zones::ctrl_pt())
    } else {
        None
    };
    let l = zones::layouts()?;
    let r = zones::pick(l.get(zones::layout().into()), z.snap_mode, pt, z.inter_zone, anchor)?;
    Some(zones::inflate(r, -c.snap_gap))
}

/// Outer rect for visible rect `vis`, clamped to the window's min/max size. Worker.
pub fn outer(hwnd: Hwnd, vis: Rect, rz: &ResizeCtx) -> Xywh {
    let bd = win::borders(hwnd);
    Xywh { x: vis.left - bd.left, y: vis.top - bd.top, w: rz.cw(vis.w() + bd.left + bd.right), h: rz.ch(vis.h() + bd.top + bd.bottom) }
}

/// MZone / XZone (`a.dir()`). Worker thread (via `action::dispatch`).
pub fn run(a: Action, ctx: &Ctx) {
    if let Some(dir) = a.dir() {
        move_to_zone(ctx.hwnd, dir, a.ac == Ac::XZone, &ctx.conf);
    }
}

/// MoveWindowToTouchingZone: move to (or, `extend`, grow over) the zone next
/// to the window towards `dir`. Nothing happens when there is none.
fn move_to_zone(h: Hwnd, dir: Dir, extend: bool, c: &Config) {
    let z = &c.zones;
    let style = win::style(h);
    // C: zones on, not an MDI child, resizable. Fix: a minimized window is left alone.
    if !z.enabled() || style & WS_CHILD != 0 || win::is_iconic(h) {
        return;
    }
    if gate::resizable(c, style, win::prop_get(h, Prop::Style) != 0, &gate::Names::of(h)) & 1 == 0 {
        return;
    }
    let maximized = win::is_zoomed(h);
    if maximized && extend {
        return;
    }
    let (Some(pl), Some(rc), Some(l)) = (win::placement(h), worker::gap_rect(h, c.snap_gap), zones::layouts()) else { return };
    let zs = l.get(zones::layout().into());
    let zone = match z.snap_mode {
        0 => zones::containing(zs, zones::probe_point(&rc, dir, z.inter_zone, &win::monitor_of(h).work), z.inter_zone, None),
        1 => zones::nearest_in_direction(zs, &rc, dir),
        _ => None,
    };
    let Some(zone) = zone else { return };
    // SetOriginFromRestoreData: an already snapped window keeps its pre-snap size.
    let (mut ow, mut oh) = (pl.normal().w(), pl.normal().h());
    let (flag, rw, rh) = worker::restore_data(h);
    if flag & SNCLEAR != 0 || c.smart_aero & 4 != 0 {
        worker::clear_restore_data(h);
    } else if flag != 0 && !maximized {
        (ow, oh) = (rw, rh);
    }
    let vis = zones::inflate(if extend { zones::union(rc, zone) } else { zone }, -c.snap_gap);
    let dpi = win::dpi_for_window(h);
    worker::set_restore_data(h, ow, oh, SNAPPED | SNZONE, dpi);
    let apply = || {
        let bd = win::borders(h);
        let (mn, mx) = wm::min_max_flags(h, c.mv.ignore_mmi);
        let w = clamp(mn.x, vis.w() + bd.left + bd.right, mx.x);
        let hh = clamp(mn.y, vis.h() + bd.top + bd.bottom, mx.y);
        worker::place(h, Xywh { x: vis.left - bd.left, y: vis.top - bd.top, w, h: hh }, c);
    };
    apply();
    // Moved to a monitor with another scale: the borders (and the app's own size) changed.
    if win::dpi_for_window(h) != dpi {
        apply();
    }
}
