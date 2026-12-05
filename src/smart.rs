//! SmartAero snapped-window list (C EnumSnappedWindows) and AeroResizeSnap
//! (SNMAXH / SNMAXW). The side metrics themselves are `corner::smart_metrics`.
#![forbid(unsafe_code)]

use crate::config::Config;
use crate::corner::which_side;
use crate::geom::{Pt, Rect, Xywh, RZ_CENTER, RZ_LEFT, SNAPPED, SNAPPEDSIDE, SNMAXH, SNMAXW};
use crate::mdi::Mdi;
use crate::win::{self, Hwnd};
use crate::worker::{gap_rect, is_window_snapped, restore_flag, should_snap_to};

/// AeroResizeSnap: the top edge (centre column) dragged within `th` px of
/// the area top stretches the window to the full height; the left edge
/// (middle row) to the left side, to the full width. `bdg`: gap borders.
/// Returns the restore flag to save.
#[allow(clippy::too_many_arguments)]
pub fn aero_resize_snap(rx: u8, ry: u8, pt: Pt, area: &Rect, bdg: &Rect, th: i32, cw: impl Fn(i32) -> i32, ch: impl Fn(i32) -> i32, r: &mut Xywh) -> Option<u32> {
    if rx == RZ_CENTER && ry == RZ_LEFT && pt.y < area.top + th {
        r.h = ch(area.h() + bdg.top + bdg.bottom);
        r.y = area.top - bdg.top;
        return Some(SNAPPED | SNMAXH);
    }
    if rx == RZ_LEFT && ry == RZ_CENTER && pt.x < area.left + th {
        r.w = cw(area.w() + bdg.left + bdg.right);
        r.x = area.left - bdg.left;
        return Some(SNAPPED | SNMAXW);
    }
    None
}

/// Visible, not maximized windows snapped to a side, with that side
/// (from their position with SmartAero&2 or a Windows snap, else from our
/// restore flag), topmost first. Gap rects. Empty without SmartAero&1. Worker thread.
pub fn snapped_list(me: Hwnd, mdi: Option<&Mdi>, c: &Config, out: &mut Vec<(Rect, u32)>) {
    out.clear();
    if c.smart_aero & 1 == 0 {
        return;
    }
    let mut visit = |h: Hwnd| {
        if h == me || !should_snap_to(h, c) || win::is_zoomed(h) {
            return;
        }
        let Some(rc) = gap_rect(h, c.snap_gap) else { return };
        let flag = if c.smart_aero & 2 != 0 || is_window_snapped(h) {
            which_side(&mdi.map_or_else(|| win::monitor_of(h).work, |m| m.area), &rc)
        } else {
            let f = restore_flag(h);
            if f & SNAPPED == 0 || f & SNAPPEDSIDE == 0 {
                return;
            }
            f
        };
        out.push((rc, flag));
    };
    match mdi {
        Some(m) => m.children(&mut visit),
        None => win::enum_windows(|h| {
            visit(h);
            true
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::{clamp, RZ_RIGHT};

    const AREA: Rect = Rect::new(0, 0, 1920, 1040);
    const BD: Rect = Rect::new(7, 0, 7, 7);

    #[test]
    fn resize_snap_zones() {
        let id = |v| v;
        let mut r = Xywh { x: 100, y: 3, w: 800, h: 600 };
        assert_eq!(aero_resize_snap(RZ_CENTER, RZ_LEFT, Pt { x: 500, y: 2 }, &AREA, &BD, 5, id, id, &mut r), Some(SNAPPED | SNMAXH));
        assert_eq!(r, Xywh { x: 100, y: 0, w: 800, h: 1047 });
        let mut r = Xywh { x: 3, y: 100, w: 800, h: 600 };
        assert_eq!(aero_resize_snap(RZ_LEFT, RZ_CENTER, Pt { x: 4, y: 400 }, &AREA, &BD, 5, id, id, &mut r), Some(SNAPPED | SNMAXW));
        assert_eq!(r, Xywh { x: -7, y: 100, w: 1934, h: 600 });
        let before = Xywh { x: 3, y: 3, w: 800, h: 600 };
        for (rx, ry, pt) in [(RZ_LEFT, RZ_LEFT, Pt { x: 1, y: 1 }), (RZ_RIGHT, RZ_CENTER, Pt { x: 1, y: 400 }), (RZ_CENTER, RZ_LEFT, Pt { x: 500, y: 5 })] {
            let mut r = before;
            assert_eq!(aero_resize_snap(rx, ry, pt, &AREA, &BD, 5, id, id, &mut r), None);
            assert_eq!(r, before);
        }
        let mut r = before;
        aero_resize_snap(RZ_CENTER, RZ_LEFT, Pt { x: 500, y: 0 }, &AREA, &BD, 5, id, |h| clamp(100, h, 900), &mut r);
        assert_eq!(r.h, 900);
    }
}
