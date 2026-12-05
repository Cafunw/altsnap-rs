//! Pure geometry ported from AltSnap's hooks.c: edge snapping, Aero zones,
//! resize-edge selection and the per-frame resize math. No Win32, no unsafe.
#![forbid(unsafe_code)]

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pt {
    pub x: i32,
    pub y: i32,
}

impl Pt {
    /// For atomics: x in the low 32 bits, y in the high ones.
    pub const fn pack(self) -> u64 {
        self.x as u32 as u64 | (self.y as u32 as u64) << 32
    }
    pub const fn unpack(v: u64) -> Pt {
        Pt { x: v as u32 as i32, y: (v >> 32) as u32 as i32 }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Rect { left, top, right, bottom }
    }
    pub const fn w(&self) -> i32 {
        self.right - self.left
    }
    pub const fn h(&self) -> i32 {
        self.bottom - self.top
    }
    /// Win32 PtInRect: left/top inclusive, right/bottom exclusive.
    pub const fn contains(&self, p: Pt) -> bool {
        p.x >= self.left && p.x < self.right && p.y >= self.top && p.y < self.bottom
    }
    /// RectInRect: `r` lies fully inside `self`.
    pub const fn contains_rect(&self, r: &Rect) -> bool {
        r.left >= self.left && r.top >= self.top && r.right <= self.right && r.bottom <= self.bottom
    }
    pub fn crop(&mut self, c: &Rect) {
        self.left = self.left.max(c.left);
        self.top = self.top.max(c.top);
        self.right = self.right.min(c.right);
        self.bottom = self.bottom.min(c.bottom);
    }
}

/// IsFullscreenF: no full caption and the outer rect is the monitor rect.
/// A non-maximized window that overhangs the whole monitor also counts
/// (borderless games); a maximized one never does, so captionless maximized
/// apps stay draggable even with an auto-hide taskbar.
pub fn is_fullscreen_rect(style: u32, zoomed: bool, wnd: Rect, mon: Rect) -> bool {
    const WS_CAPTION: u32 = 0x00C0_0000;
    style & WS_CAPTION != WS_CAPTION && (wnd == mon || (!zoomed && wnd.contains_rect(&mon)))
}

/// CLAMP from unfuck.h; never panics, even when lo > hi (i32::clamp would).
pub const fn clamp(lo: i32, x: i32, hi: i32) -> i32 {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

const fn is_equal_t(a: i32, b: i32, th: i32) -> bool {
    b - th <= a && a <= b + th
}
const fn in_range_t(x: i32, a: i32, b: i32, t: i32) -> bool {
    a - t <= x && x <= b + t
}

// Which borders of a snap target are hidden behind other windows.
pub const BD_HIDDEN_L: u8 = 1;
pub const BD_HIDDEN_T: u8 = 2;
pub const BD_HIDDEN_R: u8 = 4;
pub const BD_HIDDEN_B: u8 = 8;

#[derive(Clone, Copy, Debug, Default)]
pub struct SnapWnd {
    pub rc: Rect,
    pub flag: u8,
}

/// Cut the part of a zero-width or zero-height segment that lies under `cover`.
fn crop_out_rect_from_seg(seg: &mut Rect, cover: &Rect) {
    let p1 = Pt { x: seg.left, y: seg.top };
    let p2 = Pt { x: seg.right, y: seg.bottom };
    if seg.left == seg.right {
        if cover.contains(p1) {
            seg.top = cover.bottom;
        }
        if cover.contains(p2) {
            seg.bottom = cover.top;
        }
    } else {
        if cover.contains(p1) {
            seg.left = cover.right;
        }
        if cover.contains(p2) {
            seg.right = cover.left;
        }
    }
}

/// EnumWindowsProc logic: `above` holds the windows higher in Z-order.
/// Returns None when `rc` is entirely covered by one of them.
pub fn snap_target(rc: Rect, above: &[SnapWnd]) -> Option<SnapWnd> {
    let mut l = Rect::new(rc.left, rc.top, rc.left, rc.bottom);
    let mut t = Rect::new(rc.left, rc.top, rc.right, rc.top);
    let mut r = Rect::new(rc.right, rc.top, rc.right, rc.bottom);
    let mut b = Rect::new(rc.left, rc.bottom, rc.right, rc.bottom);
    for w in above {
        if w.rc.contains_rect(&rc) {
            return None;
        }
        crop_out_rect_from_seg(&mut l, &w.rc);
        crop_out_rect_from_seg(&mut t, &w.rc);
        crop_out_rect_from_seg(&mut r, &w.rc);
        crop_out_rect_from_seg(&mut b, &w.rc);
    }
    let flag = (u8::from(l.top >= l.bottom) * BD_HIDDEN_L)
        | (u8::from(t.left >= t.right) * BD_HIDDEN_T)
        | (u8::from(r.top >= r.bottom) * BD_HIDDEN_R)
        | (u8::from(b.left >= b.right) * BD_HIDDEN_B);
    Some(SnapWnd { rc, flag })
}

/// Monitors first (always snap inside), then windows (inside only when snap != 2).
fn targets<'a>(mons: &'a [Rect], wnds: &'a [SnapWnd], snap: u8) -> impl Iterator<Item = (Rect, u8, bool)> + 'a {
    mons.iter()
        .map(|m| (*m, 0u8, true))
        .chain(wnds.iter().map(move |w| (w.rc, w.flag, snap != 2)))
}

/// MoveSnap: `pos` is the outer window position, `size` the outer size and `bd`
/// the invisible DWM borders. Returns the snapped outer position.
pub fn move_snap(pos: Pt, size: (i32, i32), bd: &Rect, mons: &[Rect], wnds: &[SnapWnd], th: i32, snap: u8) -> Pt {
    if snap == 0 {
        return pos;
    }
    let (px, py) = (pos.x + bd.left, pos.y + bd.top);
    let w = size.0 - bd.left - bd.right;
    let h = size.1 - bd.top - bd.bottom;
    let (mut thx, mut thy) = (th, th);
    let (mut stickx, mut sticky) = (None, None);

    for (s, sflag, inside) in targets(mons, wnds, snap) {
        if in_range_t(py, s.top, s.bottom, thx) || in_range_t(s.top, py, py + h, thx) {
            let inside = inside || py + h - thx < s.top || s.bottom < py + thx;
            let cands = [
                (true, s.right, s.right, BD_HIDDEN_R),           // our left edge to its right edge
                (inside, s.right, s.right - w, BD_HIDDEN_R),     // our right edge to its right edge
                (inside, s.left, s.left, BD_HIDDEN_L),           // our left edge to its left edge
                (true, s.left, s.left - w, BD_HIDDEN_L),         // our right edge to its left edge
            ];
            let ours = [px, px + w, px, px + w];
            for (i, (ok, edge, target, hid)) in cands.into_iter().enumerate() {
                if ok && is_equal_t(edge, ours[i], thx) && sflag & hid == 0 {
                    stickx = Some(target);
                    // Shrink the threshold so a closer edge wins (abs: the C code let it go negative).
                    thx = (edge - ours[i]).abs();
                    break;
                }
            }
        }
        if in_range_t(px, s.left, s.right, thy) || in_range_t(s.left, px, px + w, thy) {
            let inside = inside || px + w - thy < s.left || s.right < px + thy;
            let cands = [
                (true, s.bottom, s.bottom, BD_HIDDEN_B),
                (inside, s.bottom, s.bottom - h, BD_HIDDEN_B),
                (inside, s.top, s.top, BD_HIDDEN_T),
                (true, s.top, s.top - h, BD_HIDDEN_T),
            ];
            let ours = [py, py + h, py, py + h];
            for (i, (ok, edge, target, hid)) in cands.into_iter().enumerate() {
                if ok && is_equal_t(edge, ours[i], thy) && sflag & hid == 0 {
                    sticky = Some(target);
                    thy = (edge - ours[i]).abs();
                    break;
                }
            }
        }
    }
    Pt {
        x: stickx.map_or(pos.x, |x| x - bd.left),
        y: sticky.map_or(pos.y, |y| y - bd.top),
    }
}

// Resize edges, same values as the C enums so they index the WM_SIZING table.
#[allow(dead_code)] // the Default of ResizeCtx; named for readability in tests
pub const RZ_NONE: u8 = 0;
pub const RZ_LEFT: u8 = 1; // also RZ_TOP
pub const RZ_RIGHT: u8 = 2; // also RZ_BOTTOM
pub const RZ_CENTER: u8 = 3;

/// Outer window rectangle as x, y, width, height.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Xywh {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// ResizeSnap: snaps only the edges being dragged (`rx`, `ry`).
#[allow(clippy::too_many_arguments)]
pub fn resize_snap(r: &mut Xywh, rx: u8, ry: u8, bd: &Rect, mons: &[Rect], wnds: &[SnapWnd], th: i32, snap: u8) {
    resize_snap_xy(r, rx, ry, bd, mons, wnds, th, th, snap);
}

/// ResizeSnap with separate starting thresholds per axis (Zoom uses them).
#[allow(clippy::too_many_arguments)]
pub fn resize_snap_xy(r: &mut Xywh, rx: u8, ry: u8, bd: &Rect, mons: &[Rect], wnds: &[SnapWnd], thx: i32, thy: i32, snap: u8) {
    if snap == 0 {
        return;
    }
    let (mut thx, mut thy) = (thx, thy);
    let (mut left, mut top, mut right, mut bottom) = (None, None, None, None);
    for (s, _, inside) in targets(mons, wnds, snap) {
        if in_range_t(r.y, s.top, s.bottom, thx) || in_range_t(s.top, r.y, r.y + r.h, thx) {
            let inside = inside || r.y + r.h - thx < s.top || s.bottom < r.y + thx;
            if rx == RZ_LEFT && is_equal_t(s.right, r.x, thx) {
                left = Some(s.right);
                thx = (s.right - r.x).abs();
            } else if inside && rx == RZ_RIGHT && is_equal_t(s.right, r.x + r.w, thx) {
                right = Some(s.right);
                thx = (s.right - (r.x + r.w)).abs();
            } else if inside && rx == RZ_LEFT && is_equal_t(s.left, r.x, thx) {
                left = Some(s.left);
                thx = (s.left - r.x).abs();
            } else if rx == RZ_RIGHT && is_equal_t(s.left, r.x + r.w, thx) {
                right = Some(s.left);
                thx = (s.left - (r.x + r.w)).abs();
            }
        }
        if in_range_t(r.x, s.left, s.right, thy) || in_range_t(s.left, r.x, r.x + r.w, thy) {
            let inside = inside || r.x + r.w - thy < s.left || s.right < r.x + thy;
            if ry == RZ_LEFT && is_equal_t(s.bottom, r.y, thy) {
                top = Some(s.bottom);
                thy = (s.bottom - r.y).abs();
            } else if inside && ry == RZ_RIGHT && is_equal_t(s.bottom, r.y + r.h, thy) {
                bottom = Some(s.bottom);
                thy = (s.bottom - (r.y + r.h)).abs();
            } else if inside && ry == RZ_LEFT && is_equal_t(s.top, r.y, thy) {
                top = Some(s.top);
                thy = (s.top - r.y).abs();
            } else if ry == RZ_RIGHT && is_equal_t(s.top, r.y + r.h, thy) {
                bottom = Some(s.top);
                thy = (s.top - (r.y + r.h)).abs();
            }
        }
    }
    if let Some(l) = left {
        r.w = r.w + r.x - l + bd.left;
        r.x = l - bd.left;
    }
    if let Some(t) = top {
        r.h = r.h + r.y - t + bd.top;
        r.y = t - bd.top;
    }
    if let Some(rr) = right {
        r.w = rr - r.x + bd.right;
    }
    if let Some(b) = bottom {
        r.h = b - r.y + bd.bottom;
    }
}

// Restore flags stored on snapped windows (snap.c).
pub const SNAPPED: u32 = 1;
pub const ROLLED: u32 = 2;
pub const SNLEFT: u32 = 1 << 2;
pub const SNRIGHT: u32 = 1 << 3;
pub const SNTOP: u32 = 1 << 4;
pub const SNBOTTOM: u32 = 1 << 5;
#[allow(dead_code)]
pub const SNMAXH: u32 = 1 << 6;
#[allow(dead_code)]
pub const SNMAXW: u32 = 1 << 7;
pub const SNCLEAR: u32 = 1 << 8;
#[allow(dead_code)]
pub const TORESIZE: u32 = 1 << 9;
#[allow(dead_code)]
pub const SNTHENROLLED: u32 = 1 << 10;
#[allow(dead_code)]
pub const SNZONE: u32 = 1 << 11;
#[allow(dead_code)]
pub const SNMIN: u32 = 1 << 12;
#[allow(dead_code)]
pub const SNAPPEDSIDE: u32 = SNLEFT | SNRIGHT | SNTOP | SNBOTTOM;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aero {
    Inside,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Top,
    Bottom,
    Left,
    Right,
}

/// Which Aero zone of the work area `mon` the cursor is in (AeroMoveSnap).
pub fn aero_zone(pt: Pt, mon: &Rect, th: i32) -> Aero {
    let (pl, pr, pt_, pb) = (mon.left + th, mon.right - th, mon.top + th, mon.bottom - th);
    let (l, r, t, b) = (pl + th, pr - th, pt_ + th, pb - th);
    if Rect::new(pl, pt_, pr, pb).contains(pt) {
        return Aero::Inside;
    }
    match () {
        _ if pt.y < t && pt.x < l => Aero::TopLeft,
        _ if pt.y < t && r < pt.x => Aero::TopRight,
        _ if b < pt.y && pt.x < l => Aero::BottomLeft,
        _ if b < pt.y && r < pt.x => Aero::BottomRight,
        _ if pt.y < pt_ => Aero::Top,
        _ if pt.y > pb => Aero::Bottom,
        _ if pt.x < pl => Aero::Left,
        _ if pt.x > pr => Aero::Right,
        _ => Aero::Inside,
    }
}

/// Visible rectangle and restore flag of an Aero zone. `half` gives the
/// left/right widths and top/bottom heights (AeroHoffset/AeroVoffset),
/// already clamped. `Aero::Top` here means "top half", not maximize.
pub fn aero_rect(zone: Aero, mon: &Rect, half: [i32; 4], cw: impl Fn(i32) -> i32, ch: impl Fn(i32) -> i32) -> Option<(Xywh, u32)> {
    let [lw, rw, th, bh] = half;
    let (mw, mh) = (mon.w(), mon.h());
    let r = |x, y, w, h| Xywh { x, y, w, h };
    Some(match zone {
        Aero::Inside => return None,
        Aero::TopLeft => (r(mon.left, mon.top, lw, th), SNTOP | SNLEFT),
        Aero::TopRight => (r(mon.right - rw, mon.top, rw, th), SNTOP | SNRIGHT),
        Aero::BottomLeft => (r(mon.left, mon.bottom - bh, lw, bh), SNBOTTOM | SNLEFT),
        Aero::BottomRight => (r(mon.right - rw, mon.bottom - bh, rw, bh), SNBOTTOM | SNRIGHT),
        Aero::Top => {
            let w = cw(mw);
            (r(mon.left + mw / 2 - w / 2, mon.top, w, th), SNTOP)
        }
        Aero::Bottom => {
            let w = cw(mw);
            (r(mon.left + mw / 2 - w / 2, mon.bottom - bh, w, bh), SNBOTTOM)
        }
        Aero::Left => {
            let h = ch(mh);
            (r(mon.left, mon.top + mh / 2 - h / 2, lw, h), SNLEFT)
        }
        Aero::Right => {
            let h = ch(mh);
            (r(mon.right - rw, mon.top + mh / 2 - h / 2, rw, h), SNRIGHT)
        }
    })
}

/// SetEdgeAndOffsetCF: nine-box split of the window by `centerfrac` percent.
fn edge_cf(wnd: &Rect, pt: Pt, centerfrac: i32) -> (u8, u8, Pt) {
    let sides = (100 - centerfrac) / 2;
    let center = 100 - sides;
    let axis = |p: i32, lo: i32, hi: i32, len: i32| {
        if p - lo < len * sides / 100 {
            (RZ_LEFT, p - lo)
        } else if p - lo < len * center / 100 {
            (RZ_CENTER, p)
        } else {
            (RZ_RIGHT, hi - p)
        }
    };
    let (rx, ox) = axis(pt.x, wnd.left, wnd.right, wnd.w());
    let (ry, oy) = axis(pt.y, wnd.top, wnd.bottom, wnd.h());
    (rx, ry, Pt { x: ox, y: oy })
}

/// SetEdgeToClosestSide: uses the diagonals to pick one side; changes one axis only.
fn edge_closest_side(wnd: &Rect, pt: Pt, e: &mut (u8, u8, Pt)) {
    let (w, h) = (i64::from(wnd.w()), i64::from(wnd.h()));
    let (x, y) = (i64::from(pt.x - wnd.left), i64::from(pt.y - wnd.top));
    let tr = y * w <= h * x;
    let tl = (h - y) * w >= h * x;
    match (tr, tl) {
        (true, true) => (e.1, e.2.y) = (RZ_LEFT, pt.y - wnd.top),
        (true, false) => (e.0, e.2.x) = (RZ_RIGHT, wnd.right - pt.x),
        (false, true) => (e.0, e.2.x) = (RZ_LEFT, pt.x - wnd.left),
        (false, false) => (e.1, e.2.y) = (RZ_RIGHT, wnd.bottom - pt.y),
    }
}

/// SetEdgeAndOffset + the ResizeCenter handling of ActionResize.
/// Returns (rx, ry, offset, switch_to_move).
pub fn resize_edges(wnd: &Rect, pt: Pt, centerfrac: u8, sidesfrac: u8, resize_center: u8) -> (u8, u8, Pt, bool) {
    let (cf, sf) = (i32::from(centerfrac), i32::from(sidesfrac));
    let mut e = edge_cf(wnd, pt, cf);
    if sf != cf && (e.0 != RZ_CENTER || e.1 != RZ_CENTER) {
        e = edge_cf(wnd, pt, sf);
        if sf > cf {
            edge_closest_side(wnd, pt, &mut e);
        }
    }
    if e.0 == RZ_CENTER && e.1 == RZ_CENTER {
        match resize_center {
            0 => e = (RZ_RIGHT, RZ_RIGHT, Pt { x: wnd.right - pt.x, y: wnd.bottom - pt.y }),
            2 => return (e.0, e.1, e.2, true),
            3 => edge_closest_side(wnd, pt, &mut e),
            _ => {}
        }
    }
    (e.0, e.1, e.2, false)
}

/// Per-frame resize state (the resize branch of MouseMoveNow).
#[derive(Clone, Copy, Debug, Default)]
pub struct ResizeCtx {
    pub rx: u8,
    pub ry: u8,
    pub offset: Pt,
    /// Right/bottom of the window when the drag started (fixed edges).
    pub origin_right: i32,
    pub origin_bottom: i32,
    pub min: Pt,
    pub max: Pt,
}

impl ResizeCtx {
    pub const fn cw(&self, w: i32) -> i32 {
        clamp(self.min.x, w, self.max.x)
    }
    pub const fn ch(&self, h: i32) -> i32 {
        clamp(self.min.y, h, self.max.y)
    }

    /// New outer rect for cursor `pt`, given the current target rect `wnd`.
    pub fn step(&mut self, wnd: &Rect, mut pt: Pt, shift_x: Option<i32>) -> Xywh {
        let mut r = Xywh::default();
        if self.rx == RZ_CENTER && self.ry == RZ_CENTER {
            // All-directions mode: grow symmetrically around the center.
            if let Some(x) = shift_x {
                pt.x = x;
            }
            let (dx, dy) = (pt.x - self.offset.x, pt.y - self.offset.y);
            let (w, h) = (wnd.w() + 2 * dx, wnd.h() + 2 * dy);
            let (cw, ch) = (self.cw(w), self.ch(h));
            r.x = wnd.left - dx + (w - cw) / 2;
            r.y = wnd.top - dy + (h - ch) / 2;
            r.w = cw;
            r.h = ch;
            self.offset = pt;
            return r;
        }
        match self.ry {
            RZ_LEFT => {
                r.h = self.ch(wnd.bottom - pt.y + self.offset.y);
                r.y = self.origin_bottom - r.h;
            }
            RZ_RIGHT => {
                r.y = wnd.top;
                r.h = pt.y - r.y + self.offset.y;
            }
            _ => {
                r.y = wnd.top;
                r.h = wnd.h();
            }
        }
        match self.rx {
            RZ_LEFT => {
                r.w = self.cw(wnd.right - pt.x + self.offset.x);
                r.x = self.origin_right - r.w;
            }
            RZ_RIGHT => {
                r.x = wnd.left;
                r.w = pt.x - r.x + self.offset.x;
            }
            _ => {
                r.x = wnd.left;
                r.w = wnd.w();
            }
        }
        r.w = self.cw(r.w);
        r.h = self.ch(r.h);
        r
    }
}

/// RestoreOldWin: keep the cursor at the same relative spot when a window
/// changes size (maximized or snapped window restored to `origin` size).
pub fn proportional_offset(pt: Pt, wnd: &Rect, origin_w: i32, origin_h: i32) -> Pt {
    let f = |o: i32, d: i32, len: i32| (i64::from(o) * i64::from(d.min(len)) / i64::from(len.max(1))) as i32;
    Pt {
        x: f(origin_w, pt.x - wnd.left, wnd.w()),
        y: f(origin_h, pt.y - wnd.top, wnd.h()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fullscreen_detection() {
        let mon = Rect::new(0, 0, 2560, 1440);
        // Borderless game measured live (WS_POPUP, exactly the monitor).
        assert!(is_fullscreen_rect(0x9400_0000, false, mon, mon));
        // Borderless window overhanging the monitor by a pixel.
        assert!(is_fullscreen_rect(0x9400_0000, false, Rect::new(-1, -1, 2561, 1441), mon));
        // Maximized captioned window with its invisible borders.
        assert!(!is_fullscreen_rect(0x16CF_0000, true, Rect::new(-8, -8, 2568, 1400), mon));
        // Captionless maximized window with an auto-hide taskbar: not fullscreen.
        assert!(!is_fullscreen_rect(0x9600_0000, true, Rect::new(-8, -8, 2568, 1448), mon));
        // Captioned window covering the monitor (exact rect): not fullscreen.
        assert!(!is_fullscreen_rect(0x14CF_0000, false, mon, mon));
        // Small captionless popup.
        assert!(!is_fullscreen_rect(0x9400_0000, false, Rect::new(10, 10, 300, 200), mon));
    }

    const MON: Rect = Rect::new(0, 0, 1920, 1040);

    #[test]
    fn move_snaps_to_monitor_edge_with_invisible_borders() {
        let bd = Rect::new(7, 0, 7, 7);
        // Visible left edge at 12px from the monitor edge: within 20px threshold.
        let p = move_snap(Pt { x: 5, y: 300 }, (814, 607), &bd, &[MON], &[], 20, 2);
        assert_eq!(p, Pt { x: -7, y: 300 });
        // Snapping off: unchanged.
        let p = move_snap(Pt { x: 5, y: 300 }, (814, 607), &bd, &[MON], &[], 20, 0);
        assert_eq!(p, Pt { x: 5, y: 300 });
    }

    #[test]
    fn move_snaps_to_closest_window_and_respects_hidden_borders() {
        let other = SnapWnd { rc: Rect::new(100, 100, 500, 500), flag: 0 };
        // Our left edge at 510 snaps to its right edge (500).
        let p = move_snap(Pt { x: 510, y: 200 }, (300, 200), &Rect::default(), &[], &[other], 20, 2);
        assert_eq!(p.x, 500);
        let hidden = SnapWnd { flag: BD_HIDDEN_R, ..other };
        let p = move_snap(Pt { x: 510, y: 200 }, (300, 200), &Rect::default(), &[], &[hidden], 20, 2);
        assert_eq!(p.x, 510);
    }

    #[test]
    fn covered_window_is_not_a_snap_target() {
        let top = SnapWnd { rc: Rect::new(0, 0, 1000, 1000), flag: 0 };
        assert!(snap_target(Rect::new(10, 10, 100, 100), &[top]).is_none());
        let half = SnapWnd { rc: Rect::new(0, 0, 50, 1000), flag: 0 };
        let t = snap_target(Rect::new(10, 10, 100, 100), &[half]).unwrap();
        assert_eq!(t.flag, BD_HIDDEN_L);
    }

    #[test]
    fn resize_snaps_only_dragged_edge() {
        let mut r = Xywh { x: 100, y: 100, w: 1805, h: 400 };
        resize_snap(&mut r, RZ_RIGHT, RZ_NONE, &Rect::default(), &[MON], &[], 20, 2);
        assert_eq!(r, Xywh { x: 100, y: 100, w: 1820, h: 400 });
    }

    #[test]
    fn aero_zones() {
        let th = 5;
        assert_eq!(aero_zone(Pt { x: 500, y: 500 }, &MON, th), Aero::Inside);
        assert_eq!(aero_zone(Pt { x: 1, y: 1 }, &MON, th), Aero::TopLeft);
        assert_eq!(aero_zone(Pt { x: 900, y: 1 }, &MON, th), Aero::Top);
        assert_eq!(aero_zone(Pt { x: 1919, y: 500 }, &MON, th), Aero::Right);
        assert_eq!(aero_zone(Pt { x: 1919, y: 1039 }, &MON, th), Aero::BottomRight);
        let id = |v| v;
        let (r, f) = aero_rect(Aero::Left, &MON, [960, 960, 520, 520], id, id).unwrap();
        assert_eq!((r, f), (Xywh { x: 0, y: 0, w: 960, h: 1040 }, SNLEFT));
    }

    #[test]
    fn nine_box_edges() {
        let wnd = Rect::new(0, 0, 1000, 1000);
        let (rx, ry, off, mv) = resize_edges(&wnd, Pt { x: 10, y: 990 }, 24, 24, 1);
        assert_eq!((rx, ry, off, mv), (RZ_LEFT, RZ_RIGHT, Pt { x: 10, y: 10 }, false));
        let (rx, ry, _, mv) = resize_edges(&wnd, Pt { x: 500, y: 500 }, 24, 24, 1);
        assert_eq!((rx, ry, mv), (RZ_CENTER, RZ_CENTER, false));
        let (rx, ry, _, _) = resize_edges(&wnd, Pt { x: 500, y: 500 }, 24, 24, 0);
        assert_eq!((rx, ry), (RZ_RIGHT, RZ_RIGHT));
        assert!(resize_edges(&wnd, Pt { x: 500, y: 500 }, 24, 24, 2).3);
    }

    #[test]
    fn resize_step_clamps_and_keeps_opposite_edge() {
        let wnd = Rect::new(100, 100, 600, 500);
        let mut c = ResizeCtx {
            rx: RZ_LEFT,
            ry: RZ_NONE,
            offset: Pt { x: 0, y: 0 },
            origin_right: 600,
            origin_bottom: 500,
            min: Pt { x: 200, y: 100 },
            max: Pt { x: 4000, y: 4000 },
        };
        // Drag left edge far right: clamped to min width, right edge fixed.
        let r = c.step(&wnd, Pt { x: 590, y: 300 }, None);
        assert_eq!(r, Xywh { x: 400, y: 100, w: 200, h: 400 });
    }

    #[test]
    fn pt_pack_roundtrip() {
        for p in [Pt { x: -1, y: 5 }, Pt { x: i32::MIN, y: i32::MAX }, Pt::default()] {
            assert_eq!(Pt::unpack(p.pack()), p);
        }
    }

    #[test]
    fn clamp_never_panics_on_inverted_bounds() {
        assert_eq!(clamp(10, 5, 2), 10);
        assert_eq!(clamp(0, 5, 10), 5);
    }

    #[test]
    fn proportional_offset_scales() {
        let p = proportional_offset(Pt { x: 960, y: 10 }, &Rect::new(0, 0, 1920, 1040), 800, 600);
        assert_eq!(p, Pt { x: 400, y: 5 });
        let p = proportional_offset(Pt { x: 5, y: 5 }, &Rect::new(0, 0, 0, 0), 800, 600);
        assert_eq!(p, Pt { x: 0, y: 0 });
    }
}
