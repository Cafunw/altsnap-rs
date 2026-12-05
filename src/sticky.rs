//! StickyResize: windows touching the resized one follow the shared edge
//! (C EnumTouchingWindows / ResizeTouchingWindows / AreRectsTouchingT).
//! All rects are gap rects (visible rect inflated by SnapGap), screen coordinates.
#![forbid(unsafe_code)]

use crate::config::Config;
use crate::gate::{self, Names};
use crate::geom::{clamp, Pt, Rect, Xywh, SNBOTTOM, SNLEFT, SNRIGHT, SNTOP};
use crate::mdi::Mdi;
use crate::win::{self, wm, Hwnd, Prop};

#[derive(Clone, Copy, Debug, Default)]
pub struct Neighbor {
    pub hwnd: Hwnd,
    /// Gap rect, updated by `apply`.
    pub rc: Rect,
    /// Side of the resized window it touches (SNLEFT..SNBOTTOM).
    pub flag: u32,
    pub min: Pt,
    pub max: Pt,
    /// Gap borders: outer = rc inflated by them.
    pub bdg: Rect,
    /// `apply` moved one of its edges.
    pub touched: bool,
}

/// StickyResize 1/3: with Shift; 2: without.
pub fn should_resize_touching(sticky: u8, shift: bool) -> bool {
    (sticky & 1 != 0 && shift) || (sticky & 3 == 2 && !shift)
}

/// Which side(s) of `a` rect `b` touches, within `tol` px.
pub fn touching(a: &Rect, b: &Rect, tol: i32) -> u32 {
    let within = |x: i32, lo: i32, hi: i32| lo <= x && x <= hi;
    let seg = |ax: i32, bx: i32, a1, a2, b1, b2| {
        (ax - bx).abs() <= tol && (within(a1, b1, b2) || within(b1, a1, a2) || within(a2, b1, b2) || within(b2, a1, a2))
    };
    (u32::from(seg(a.left, b.right, a.top, a.bottom, b.top, b.bottom)) * SNLEFT)
        | (u32::from(seg(a.right, b.left, a.top, a.bottom, b.top, b.bottom)) * SNRIGHT)
        | (u32::from(seg(a.top, b.bottom, a.left, a.right, b.left, b.right)) * SNTOP)
        | (u32::from(seg(a.bottom, b.top, a.left, a.right, b.left, b.right)) * SNBOTTOM)
}

fn center(r: &Rect) -> Pt {
    Pt { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 }
}

/// Neighbours whose centre lies in `area` follow `ours` (the resized
/// window's gap rect), within their min/max size. Corner neighbours stay.
pub fn apply(ours: Rect, area: &Rect, ns: &mut [Neighbor]) {
    const H: u32 = SNLEFT | SNRIGHT;
    const V: u32 = SNTOP | SNBOTTOM;
    for n in ns.iter_mut().filter(|n| area.contains(center(&n.rc))) {
        let r = &mut n.rc;
        match (n.flag & H, n.flag & V) {
            (SNLEFT, 0) => r.right = clamp(r.left + n.min.x, ours.left, r.left + n.max.x),
            (SNRIGHT, 0) => r.left = clamp(r.right - n.max.x, ours.right, r.right - n.min.x),
            (0, SNTOP) => r.bottom = clamp(r.top + n.min.y, ours.top, r.top + n.max.y),
            (0, SNBOTTOM) => r.top = clamp(r.bottom - n.max.y, ours.bottom, r.bottom - n.min.y),
            _ => continue,
        }
        n.touched = true;
    }
}

/// Outer rect (screen coordinates) for the neighbour's gap rect.
pub fn outer(n: &Neighbor) -> Xywh {
    let (r, b) = (n.rc, n.bdg);
    Xywh { x: r.left - b.left, y: r.top - b.top, w: r.w() + b.left + b.right, h: r.h() + b.top + b.bottom }
}

/// Windows touching `me_rc` (the resized window's gap rect), topmost first:
/// snap-able, resizable, not maximized, not blacklisted, not hidden inside
/// a higher neighbour, and answering messages. Worker thread.
pub fn enumerate(me: Hwnd, me_rc: Rect, mdi: Option<&Mdi>, c: &Config, out: &mut Vec<Neighbor>) {
    out.clear();
    let tol = c.snap_threshold / 2;
    let mut visit = |w: Hwnd| {
        if w == me || !crate::worker::should_snap_to(w, c) || win::is_zoomed(w) {
            return;
        }
        let Some(rc) = crate::worker::gap_rect(w, c.snap_gap) else { return };
        let flag = touching(&me_rc, &rc, tol);
        if flag == 0 || out.iter().any(|n| n.rc.contains_rect(&rc)) {
            return;
        }
        let names = Names::of(w);
        let resizable = gate::resizable(c, win::style(w), win::prop_get(w, Prop::Style) != 0, &names);
        if resizable & 1 == 0 || names.listed(&c.windows) || !wm::responds(w, wm::ALIVE_MS) {
            return;
        }
        let (min, max) = wm::min_max_flags(w, c.mv.ignore_mmi);
        out.push(Neighbor { hwnd: w, rc, flag, min, max, bdg: crate::worker::gap_borders(w, c.snap_gap), touched: false });
    };
    match mdi {
        Some(m) => m.children(&mut visit),
        None => win::enum_windows(|w| {
            visit(w);
            true
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(0, 0, 1920, 1040);
    const MIN: Pt = Pt { x: 200, y: 150 };
    const MAX: Pt = Pt { x: 4000, y: 4000 };

    fn n(rc: Rect, flag: u32) -> Neighbor {
        Neighbor { rc, flag, min: MIN, max: MAX, ..Default::default() }
    }

    #[test]
    fn touching_sides() {
        let a = Rect::new(500, 300, 900, 700);
        assert_eq!(touching(&a, &Rect::new(100, 300, 500, 700), 10), SNLEFT);
        assert_eq!(touching(&a, &Rect::new(905, 100, 1200, 400), 10), SNRIGHT);
        assert_eq!(touching(&a, &Rect::new(600, 0, 800, 295), 5), SNTOP);
        assert_eq!(touching(&a, &Rect::new(600, 711, 800, 900), 10), 0); // 11 px: outside tolerance
        assert_eq!(touching(&a, &Rect::new(600, 710, 800, 900), 10), SNBOTTOM);
        assert_eq!(touching(&a, &Rect::new(100, 800, 500, 900), 10), 0); // ranges do not overlap
        assert_eq!(touching(&a, &Rect::new(100, 0, 500, 300), 10), SNLEFT | SNTOP); // corner
    }

    #[test]
    fn neighbours_follow_with_limits() {
        let ours = Rect::new(600, 300, 1000, 700);
        let mut ns = [
            n(Rect::new(100, 300, 500, 700), SNLEFT),
            n(Rect::new(1000, 300, 1100, 700), SNRIGHT), // would shrink to 0: min width 200
            n(Rect::new(600, 700, 1000, 750), SNBOTTOM),  // min height 150, not width (C bug)
            n(Rect::new(0, 0, 500, 300), SNLEFT | SNTOP), // corner: unchanged
            n(Rect::new(3000, 300, 3400, 700), SNLEFT),   // centre outside the area: unchanged
        ];
        apply(ours, &AREA, &mut ns);
        assert_eq!(ns[0].rc, Rect::new(100, 300, 600, 700));
        assert_eq!(ns[1].rc.left, 1100 - 200);
        assert_eq!(ns[2].rc.top, 750 - 150);
        assert_eq!(ns[3].rc, Rect::new(0, 0, 500, 300));
        assert_eq!(ns[4].rc, Rect::new(3000, 300, 3400, 700));
        assert_eq!(ns.map(|n| n.touched), [true, true, true, false, false]);
        let top = &mut [n(Rect::new(600, 0, 1000, 290), SNTOP)];
        apply(Rect::new(600, 250, 1000, 700), &AREA, top);
        assert_eq!(top[0].rc.bottom, 250);
        let o = outer(&Neighbor { rc: Rect::new(10, 10, 110, 60), bdg: Rect::new(7, 0, 7, 7), ..Default::default() });
        assert_eq!(o, Xywh { x: 3, y: 10, w: 114, h: 57 });
    }

    #[test]
    fn shift_rules() {
        let t: Vec<bool> = (0..4).flat_map(|s| [should_resize_touching(s, false), should_resize_touching(s, true)]).collect();
        assert_eq!(t, [false, false, false, true, true, false, false, true]);
    }
}
