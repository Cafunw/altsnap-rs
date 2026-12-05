//! Pure SnapToCorner / NextBorders / which_side / Aero metrics
//! (hooks.c:3858-3999, 1574-1612, unfuck.h:1682), run by
//! `worker::snap_corner` (SideSnap, ExtendSnap, ExtendTNEdge, MoveTNEdge, the
//! Alt+double right-click); S4 may reuse them for SmartAero. All rects are
//! screen pixels.
#![forbid(unsafe_code)]

use crate::geom::{clamp, Pt, Rect, Xywh, RZ_CENTER, RZ_LEFT, RZ_RIGHT, SNBOTTOM, SNLEFT, SNMAXH, SNMAXW, SNRIGHT, SNTOP, SNZONE};

// SnapToCorner flags.
pub const CNSNAP: u8 = 0;
pub const EXTEND: u8 = 1;
pub const NEXTBD: u8 = 2;
pub const MOVETO: u8 = 4;

/// Edges (rx, ry) of ExtendTNEdge_L/_U/_R/_D and MoveTNEdge_*, indexed by
/// `Action::fl - 1` (C rxy_map; RZ_LEFT doubles as top, RZ_RIGHT as bottom).
pub const TNEDGE_DIRS: [(u8, u8); 4] = [(RZ_LEFT, RZ_CENTER), (RZ_CENTER, RZ_LEFT), (RZ_RIGHT, RZ_CENTER), (RZ_CENTER, RZ_RIGHT)];

/// Inputs of SnapToCorner: outer rect, invisible borders (thickness per
/// side), work area (or next borders), pointed edges (geom::RZ_*), flags,
/// min/max track size, aero metrics.
#[derive(Clone, Copy, Debug, Default)]
pub struct CornerIn {
    pub wnd: Rect,
    pub bd: Rect,
    pub mon: Rect,
    pub rx: u8,
    pub ry: u8,
    pub flags: u8,
    pub min: Pt,
    pub max: Pt,
    /// Left/right widths and top/bottom heights of the Aero halves.
    pub metrics: [i32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CornerOut {
    /// Outer rect to apply and the restore flags to store (the caller adds SNAPPED).
    Place(Xywh, u32),
    ToggleMax,
    /// Empty work area: nothing sensible to do.
    Nothing,
}

pub fn snap_to_corner(i: &CornerIn, ctrl: bool) -> CornerOut {
    let (wnd, bd, mon) = (&i.wnd, &i.bd, &i.mon);
    if mon.w() <= 0 || mon.h() <= 0 {
        return CornerOut::Nothing;
    }
    let cw = |w| clamp(i.min.x, w, i.max.x);
    let ch = |h| clamp(i.min.y, h, i.max.y);
    let (mut x, mut y, mut w, mut h) = (wnd.left, wnd.top, wnd.w(), wnd.h());

    if i.flags & EXTEND != 0 {
        let mut fl = 0;
        if i.ry == RZ_LEFT {
            y = mon.top - bd.top;
            h = ch(wnd.bottom - mon.top + bd.top);
        } else if i.ry == RZ_RIGHT {
            h = ch(mon.bottom - wnd.top + bd.bottom);
        }
        if i.rx == RZ_RIGHT {
            w = cw(mon.right - wnd.left + bd.right);
        } else if i.rx == RZ_LEFT {
            x = mon.left - bd.left;
            w = cw(wnd.right - mon.left + bd.left);
        } else if i.rx == RZ_CENTER && i.ry == RZ_CENTER {
            // C also moved y down by bd.top (0 on Win10/11 frames): keep the top edge.
            w = cw(mon.w() + bd.left + bd.right);
            x = mon.left - bd.left;
            fl = SNMAXW;
        }
        return CornerOut::Place(Xywh { x, y, w, h }, fl);
    }
    if i.flags & MOVETO != 0 {
        if i.rx == RZ_LEFT {
            x = mon.left - bd.left;
        } else if i.rx == RZ_RIGHT {
            x = mon.right + bd.right - w;
        }
        if i.ry == RZ_LEFT {
            y = mon.top - bd.top;
        } else if i.ry == RZ_RIGHT {
            y = mon.bottom + bd.bottom - h;
        }
        return CornerOut::Place(Xywh { x, y, w, h }, 0);
    }

    // Aero snap to the side / corner the click pointed at (visible rect first).
    let [lw, rw, th, bh] = i.metrics;
    (x, y, w, h) = (mon.left, mon.top, lw, th);
    let mut fl = SNTOP | SNLEFT;
    if i.ry == RZ_CENTER {
        h = ch(mon.h());
        y += mon.h() / 2 - h / 2;
        fl &= !SNTOP;
    } else if i.ry == RZ_RIGHT {
        h = bh;
        y = mon.bottom - h;
        fl = (fl & !SNTOP) | SNBOTTOM;
    }
    if i.rx == RZ_CENTER && i.ry != RZ_CENTER {
        w = cw(mon.w());
        x += mon.w() / 2 - w / 2;
        fl &= !SNLEFT;
    } else if i.rx == RZ_CENTER {
        // Center of the window: full height, or maximize with Ctrl.
        fl = (fl & !SNLEFT) | SNMAXH;
        if ctrl {
            return CornerOut::ToggleMax;
        }
        w = wnd.w() - bd.left - bd.right;
        x = wnd.left + bd.left;
    } else if i.rx == RZ_RIGHT {
        w = rw;
        x = mon.right - w;
        fl = (fl & !SNLEFT) | SNRIGHT;
    }
    CornerOut::Place(Xywh { x: x - bd.left, y: y - bd.top, w: w + bd.left + bd.right, h: h + bd.top + bd.bottom }, fl)
}

/// Next border of `cur` among snapped windows (rect, restore flag) whose
/// center lies in `def`; `def` where there is none.
pub fn next_borders(cur: &Rect, def: &Rect, snapped: &[(Rect, u32)]) -> Rect {
    let mut pos = *def;
    for (rc, flg) in snapped {
        if !def.contains(center(rc)) {
            continue;
        }
        if flg & (SNZONE | SNLEFT) != 0 && rc.right < cur.left {
            pos.left = pos.left.max(rc.right);
        }
        if flg & (SNZONE | SNTOP) != 0 && rc.bottom < cur.top {
            pos.top = pos.top.max(rc.bottom);
        }
        if flg & (SNZONE | SNRIGHT) != 0 && rc.left > cur.right {
            pos.right = pos.right.min(rc.left);
        }
        if flg & (SNZONE | SNBOTTOM) != 0 && rc.top > cur.bottom {
            pos.bottom = pos.bottom.min(rc.top);
        }
    }
    pos
}

/// Which side(s) of the work area `wnd` is snapped to (geom::SN* bits): an
/// edge touches and the opposite gap is more than 16 px.
pub fn which_side(mon: &Rect, wnd: &Rect) -> u32 {
    let mut f = 0;
    if wnd.left == mon.left && mon.right - wnd.right > 16 {
        f |= SNLEFT;
    }
    if wnd.right == mon.right && wnd.left - mon.left > 16 {
        f |= SNRIGHT;
    }
    if wnd.top == mon.top && mon.bottom - wnd.bottom > 16 {
        f |= SNTOP;
    }
    if wnd.bottom == mon.bottom && wnd.top - mon.top > 16 {
        f |= SNBOTTOM;
    }
    f
}

/// [left w, right w, top h, bottom h] of the Aero halves (AeroHoffset/AeroVoffset, clamped).
pub fn aero_metrics(mon: &Rect, hoff: i32, voff: i32, min: Pt, max: Pt) -> [i32; 4] {
    let cw = |w| clamp(min.x, w, max.x);
    let ch = |h| clamp(min.y, h, max.y);
    [cw(mon.w() * hoff / 100), cw(mon.w() * (100 - hoff) / 100), ch(mon.h() * voff / 100), ch(mon.h() * (100 - voff) / 100)]
}

/// SmartAero part of GetAeroSnappingMetrics: windows already snapped in
/// `mon` (topmost first) set the halves so a new one fills the rest.
pub fn smart_metrics(mut m: [i32; 4], mon: &Rect, snapped: &[(Rect, u32)], min: Pt, max: Pt) -> [i32; 4] {
    let cw = |w| clamp(min.x, w, max.x);
    let ch = |h| clamp(min.y, h, max.y);
    // Bottom-most first, so the topmost window has the last word.
    for (rc, f) in snapped.iter().rev().filter(|(rc, _)| mon.contains(center(rc))) {
        if f & SNLEFT != 0 {
            (m[0], m[1]) = (cw(rc.w()), cw(mon.right - rc.right));
        } else if f & SNRIGHT != 0 {
            (m[1], m[0]) = (cw(rc.w()), cw(rc.left - mon.left));
        }
        if f & SNTOP != 0 {
            (m[2], m[3]) = (ch(rc.h()), ch(mon.bottom - rc.bottom));
        } else if f & SNBOTTOM != 0 {
            (m[3], m[2]) = (ch(rc.h()), ch(rc.top - mon.top));
        }
    }
    m
}

fn center(r: &Rect) -> Pt {
    Pt { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: Rect = Rect::new(0, 0, 1920, 1040);
    const BD: Rect = Rect::new(7, 0, 7, 7);
    const WND: Rect = Rect::new(100, 100, 900, 700);
    const MIN: Pt = Pt { x: 100, y: 100 };
    const MAX: Pt = Pt { x: 4000, y: 4000 };

    fn inp(rx: u8, ry: u8, flags: u8) -> CornerIn {
        CornerIn { wnd: WND, bd: BD, mon: MON, rx, ry, flags, min: MIN, max: MAX, metrics: aero_metrics(&MON, 50, 50, MIN, MAX) }
    }
    fn place(o: CornerOut) -> (Xywh, u32) {
        match o {
            CornerOut::Place(r, f) => (r, f),
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn aero_snap_regions() {
        assert_eq!(aero_metrics(&MON, 50, 50, MIN, MAX), [960, 960, 520, 520]);
        assert_eq!(place(snap_to_corner(&inp(RZ_LEFT, RZ_LEFT, CNSNAP), false)), (Xywh { x: -7, y: 0, w: 974, h: 527 }, SNTOP | SNLEFT));
        assert_eq!(place(snap_to_corner(&inp(RZ_RIGHT, RZ_CENTER, CNSNAP), false)), (Xywh { x: 953, y: 0, w: 974, h: 1047 }, SNRIGHT));
        assert_eq!(place(snap_to_corner(&inp(RZ_CENTER, RZ_RIGHT, CNSNAP), false)), (Xywh { x: -7, y: 520, w: 1934, h: 527 }, SNBOTTOM));
        assert_eq!(place(snap_to_corner(&inp(RZ_CENTER, RZ_CENTER, CNSNAP), false)), (Xywh { x: 100, y: 0, w: 800, h: 1047 }, SNMAXH));
        assert_eq!(snap_to_corner(&inp(RZ_CENTER, RZ_CENTER, CNSNAP), true), CornerOut::ToggleMax);
        let mut empty = inp(RZ_LEFT, RZ_LEFT, CNSNAP);
        empty.mon = Rect::default();
        assert_eq!(snap_to_corner(&empty, false), CornerOut::Nothing);
    }

    #[test]
    fn extend_and_move_to() {
        // Left-top: left and top edges go to the monitor, right/bottom stay.
        assert_eq!(place(snap_to_corner(&inp(RZ_LEFT, RZ_LEFT, EXTEND), false)), (Xywh { x: -7, y: 0, w: 907, h: 700 }, 0));
        assert_eq!(place(snap_to_corner(&inp(RZ_CENTER, RZ_CENTER, EXTEND), false)), (Xywh { x: -7, y: 100, w: 1934, h: 600 }, SNMAXW));
        let mut small = inp(RZ_RIGHT, RZ_CENTER, EXTEND);
        small.max = Pt { x: 500, y: 500 };
        assert_eq!(place(snap_to_corner(&small, false)).0.w, 500);
        assert_eq!(place(snap_to_corner(&inp(RZ_RIGHT, RZ_RIGHT, MOVETO), false)), (Xywh { x: 1127, y: 447, w: 800, h: 600 }, 0));
    }

    #[test]
    fn next_border_search() {
        let snapped = [
            (Rect::new(0, 0, 600, 1040), SNLEFT),
            (Rect::new(1400, 0, 1920, 1040), SNRIGHT),
            (Rect::new(1000, 0, 1100, 50), SNRIGHT), // right-snapped but left of nothing: ignored
            (Rect::new(3000, 0, 3500, 1040), SNLEFT), // center outside the monitor
        ];
        let cur = Rect::new(800, 300, 1200, 700);
        assert_eq!(next_borders(&cur, &MON, &snapped), Rect::new(600, 0, 1400, 1040));
        let zone = [(Rect::new(0, 0, 1920, 200), SNZONE)];
        assert_eq!(next_borders(&cur, &MON, &zone), Rect::new(0, 200, 1920, 1040));
    }

    #[test]
    fn sides_and_smart_metrics() {
        assert_eq!(which_side(&MON, &Rect::new(0, 0, 960, 1040)), SNLEFT);
        assert_eq!(which_side(&MON, &MON), 0);
        assert_eq!(which_side(&MON, &Rect::new(0, 0, 1920, 520)), SNTOP);
        assert_eq!(which_side(&MON, &Rect::new(960, 0, 1920, 520)), SNTOP | SNRIGHT);
        assert_eq!(aero_metrics(&MON, 50, 50, Pt { x: 1000, y: 0 }, MAX)[0], 1000);
        let m = smart_metrics(aero_metrics(&MON, 50, 50, MIN, MAX), &MON, &[(Rect::new(0, 0, 640, 1040), SNLEFT)], MIN, MAX);
        assert_eq!(m, [640, 1280, 520, 520]);
    }
}
