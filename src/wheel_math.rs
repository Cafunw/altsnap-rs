//! Pure wheel math: delta scaling, notches, the Zoom plan, alpha steps,
//! volume keys, stacked rects and the WM_MOUSEHWHEEL parameters.
#![forbid(unsafe_code)]

use crate::geom::{clamp, Pt, Rect, Xywh, RZ_CENTER, RZ_LEFT, RZ_RIGHT};

pub const WHEEL_DELTA: i32 = 120;

/// ScaleDeltaAndAccum (hooks.c:3211): `tar * delta / 120`; a step too small
/// for a fine wheel accumulates in `acc` until it makes a whole one.
pub fn scale_delta(acc: &mut i32, delta: i32, tar: i32) -> i32 {
    if tar == 0 {
        return 0; // C kept accumulating (and overflowed its short)
    }
    let step = tar * delta / WHEEL_DELTA;
    if step != 0 {
        return step;
    }
    *acc += delta;
    let step = tar * *acc / WHEEL_DELTA;
    if step != 0 {
        *acc = 0;
    }
    step
}

/// Signed count of whole notches (120 units) for the discrete actions, so a
/// hi-res wheel or a touchpad runs them once per notch, not once per event.
pub fn notches(acc: &mut i32, delta: i32) -> i32 {
    if acc.signum() * delta.signum() < 0 {
        *acc = 0; // direction change
    }
    *acc += delta;
    let n = *acc / WHEEL_DELTA;
    *acc -= n * WHEEL_DELTA;
    n
}

/// Inputs of one Zoom step (ActionZoom, hooks.c:3649).
pub struct ZoomIn {
    /// Outer window rect.
    pub rc: Rect,
    pub pt: Pt,
    /// Edges from `geom::resize_edges` (RZ_LEFT / RZ_RIGHT / RZ_CENTER).
    pub rx: u8,
    pub ry: u8,
    pub grow: bool,
    /// Zoom2 (center mode); Ctrl flips it.
    pub center: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub frac: i32,
    pub frac_shift: i32,
    pub snap_threshold: i32,
    pub auto_snap: u8,
}

/// The zoomed rect, the edges that moved (for snapping and WM_SIZING) and the
/// starting snap thresholds, kept below the step so a notch can leave a snap.
#[derive(Debug, PartialEq, Eq)]
pub struct ZoomPlan {
    pub r: Xywh,
    pub rx: u8,
    pub ry: u8,
    pub thx: i32,
    pub thy: i32,
}

/// Cursor in a side column/row: the opposite edge moves. Middle column/row:
/// in center mode both edges move around the cursor, else that axis stays.
pub fn zoom_plan(z: &ZoomIn) -> ZoomPlan {
    let div = if z.shift { z.frac_shift } else { z.frac }.max(1);
    let ct = z.center != z.ctrl || (z.rx == RZ_CENTER && z.ry == RZ_CENTER);
    let t = if z.shift || z.auto_snap == 0 || (ct && (z.rx == RZ_CENTER || z.ry == RZ_CENTER)) { 1 } else { z.snap_threshold / 2 + 1 };
    // (low edge step, high edge step, edge left to snap)
    let axis = |e: u8, lo: i32, hi: i32, p: i32| match e {
        RZ_LEFT => (0, ((hi - lo) / div).max(t), RZ_RIGHT),
        RZ_RIGHT => (((hi - lo) / div).max(t), 0, RZ_LEFT),
        RZ_CENTER if ct => (((p - lo) / div).max(t), ((hi - p) / div).max(t), e),
        _ => (0, 0, e),
    };
    let (l, r, rx) = axis(z.rx, z.rc.left, z.rc.right, z.pt.x);
    let (top, b, ry) = axis(z.ry, z.rc.top, z.rc.bottom, z.pt.y);
    let s = if z.grow { -1 } else { 1 };
    let out = Rect::new(z.rc.left + s * l, z.rc.top + s * top, z.rc.right - s * r, z.rc.bottom - s * b);
    // C passed these as UCHAR: an unchanged axis (-1) is never snapped, so 0 is equivalent.
    let th = |a: i32, b: i32| (a.max(b) - 1).min(z.snap_threshold).max(0);
    ZoomPlan { r: Xywh { x: out.left, y: out.top, w: out.w(), h: out.h() }, rx, ry, thx: th(l, r), thy: th(top, b) }
}

/// Clamps to the min/max track size: a moving left/top edge keeps the
/// opposite edge fixed; a centered axis out of bounds goes back to `orc`
/// (no drift at the limits).
pub fn zoom_finish(r: Xywh, rx: u8, ry: u8, orc: &Rect, min: Pt, max: Pt) -> Xywh {
    let (cw, ch) = (clamp(min.x, r.w, max.x), clamp(min.y, r.h, max.y));
    let pos = |e: u8, p: i32, len: i32, clamped: i32, orig: i32| match e {
        RZ_LEFT => p + len - clamped,
        RZ_CENTER if clamped != len => orig,
        _ => p,
    };
    Xywh { x: pos(rx, r.x, r.w, cw, orc.left), y: pos(ry, r.y, r.h, ch, orc.top), w: cw, h: ch }
}

/// Transparency wheel step, floor `min_alpha` (at least 1).
pub fn wheel_alpha(cur: u8, step: i32, min_alpha: u8) -> u8 {
    clamp(i32::from(min_alpha.max(1)), i32::from(cur) + step, 255) as u8
}

/// ActionTransparency2: `Transparency_S_n` set, `_U_n` / `_D_n` step,
/// `_T_n` toggle n / 255, none: re-apply. Clamped to [MinAlpha, 255].
pub fn click_alpha(fl: u8, wp: i16, cur: u8, min_alpha: u8) -> u8 {
    use crate::action::{DOWN, SET, TOGGLE, UP};
    let (cur, wp) = (i32::from(cur), i32::from(wp));
    let a = match fl {
        SET => wp,
        UP => cur + wp,
        DOWN => cur - wp,
        TOGGLE if cur == 255 => wp,
        TOGGLE => 255,
        _ => cur,
    };
    clamp(i32::from(min_alpha.max(1)), a, 255) as u8
}

pub const VK_VOLUME_MUTE: u8 = 0xAD;
pub const VK_VOLUME_DOWN: u8 = 0xAE;
pub const VK_VOLUME_UP: u8 = 0xAF;

/// ActionVolume: which key to tap how often for `n` steps. `state` = (current
/// endpoint step, muted). Going down to 0 mutes instead (keeps the channel
/// balance); going up while muted only unmutes.
pub fn volume_keys(n: u32, up: bool, state: Option<(u32, bool)>) -> (u8, u32) {
    if let Some((step, muted)) = state.filter(|s| s.0 != 0) {
        if !up && n >= step {
            return (VK_VOLUME_MUTE, u32::from(!muted));
        }
        if up && muted {
            return (VK_VOLUME_MUTE, 1);
        }
    }
    (if up { VK_VOLUME_UP } else { VK_VOLUME_DOWN }, n)
}

/// RectInRectT (unfuck.h:1676): `w` inside `big` with tolerance `t`.
fn rect_in_rect_t(big: &Rect, w: &Rect, t: i32) -> bool {
    w.left + t >= big.left && w.top + t >= big.top && w.right <= big.right + t && w.bottom <= big.bottom + t
}

/// StackedRectsT: one rect inside the other, tolerance `t`.
pub fn stacked(a: &Rect, b: &Rect, t: i32) -> bool {
    rect_in_rect_t(a, b, t) || rect_in_rect_t(b, a, t)
}

pub fn inflate(r: Rect, d: i32) -> Rect {
    Rect::new(r.left - d, r.top - d, r.right + d, r.bottom + d)
}

/// MK_* flags from [L, R, Shift, Ctrl, M, X1, X2] (MK_LBUTTON = 1 .. MK_XBUTTON2 = 0x40).
pub fn mk_flags(down: [bool; 7]) -> usize {
    down.iter().enumerate().fold(0, |m, (i, &d)| m | usize::from(d) << i)
}

/// WM_MOUSE(H)WHEEL wParam: delta in the high word, MK_* flags in the low one.
pub fn wheel_wparam(delta: i16, mk: usize) -> usize {
    usize::from(delta as u16) << 16 | mk
}

/// MAKELPARAM(x, y) of screen coordinates (GET_X_LPARAM sign-extends them back).
pub fn makelparam(x: i32, y: i32) -> isize {
    (u32::from(y as u16) << 16 | u32::from(x as u16)) as isize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::{DOWN, SET, TOGGLE, UP};

    #[test]
    fn scale_and_accumulate() {
        let mut acc = 0;
        assert_eq!(scale_delta(&mut acc, 120, 64), 64);
        assert_eq!(scale_delta(&mut acc, -120, 8), -8);
        assert_eq!(scale_delta(&mut acc, 240, 5), 10);
        let steps: Vec<i32> = [30, 30, 30, 30].iter().map(|&d| scale_delta(&mut acc, d, 1)).collect();
        assert_eq!((steps, acc), (vec![0, 0, 0, 1], 0));
        assert_eq!(scale_delta(&mut acc, 60, 0), 0);
        assert_eq!(acc, 0);
        assert_eq!((scale_delta(&mut acc, 60, 1), scale_delta(&mut acc, -60, 1), acc), (0, 0, 0));
    }

    #[test]
    fn whole_notches() {
        let mut acc = 0;
        assert_eq!(notches(&mut acc, 120), 1);
        assert_eq!([40, 40, 40].map(|d| notches(&mut acc, d)), [0, 0, 1]);
        assert_eq!((notches(&mut acc, 240), acc), (2, 0));
        assert_eq!((notches(&mut acc, 60), notches(&mut acc, -60), acc), (0, 0, -60));
        assert_eq!(notches(&mut acc, -60), -1);
        assert_eq!((notches(&mut acc, -130), acc), (-1, -10));
        assert_eq!((notches(&mut acc, 120), acc), (1, 0)); // a direction change drops the leftover
    }

    fn zin(pt: Pt, rx: u8, ry: u8) -> ZoomIn {
        ZoomIn {
            rc: Rect::new(100, 100, 900, 700),
            pt,
            rx,
            ry,
            grow: true,
            center: false,
            ctrl: false,
            shift: false,
            frac: 16,
            frac_shift: 64,
            snap_threshold: 20,
            auto_snap: 2,
        }
    }

    #[test]
    fn zoom_sides() {
        let p = zoom_plan(&zin(Pt { x: 890, y: 400 }, RZ_RIGHT, RZ_CENTER));
        assert_eq!(p, ZoomPlan { r: Xywh { x: 50, y: 100, w: 850, h: 600 }, rx: RZ_LEFT, ry: RZ_CENTER, thx: 20, thy: 0 });
        let p = zoom_plan(&ZoomIn { grow: false, ..zin(Pt { x: 890, y: 400 }, RZ_RIGHT, RZ_CENTER) });
        assert_eq!((p.r.x, p.r.w), (150, 750));
        let p = zoom_plan(&zin(Pt { x: 110, y: 400 }, RZ_LEFT, RZ_CENTER));
        assert_eq!((p.r.x, p.r.w, p.rx), (100, 850, RZ_RIGHT));
    }

    #[test]
    fn zoom_center_modes() {
        let pt = Pt { x: 890, y: 260 };
        let z2 = zoom_plan(&ZoomIn { center: true, ..zin(pt, RZ_RIGHT, RZ_CENTER) });
        // T = 1 in center mode; y around the cursor: (260-100)/16 = 10 up, (700-260)/16 = 27 down.
        assert_eq!((z2.r.x, z2.r.y, z2.r.h), (50, 90, 637));
        assert_eq!(zoom_plan(&ZoomIn { ctrl: true, ..zin(pt, RZ_RIGHT, RZ_CENTER) }), z2);
        let z = zoom_plan(&zin(pt, RZ_RIGHT, RZ_CENTER));
        assert_eq!(zoom_plan(&ZoomIn { center: true, ctrl: true, ..zin(pt, RZ_RIGHT, RZ_CENTER) }), z);
        // Center cell: both axes around the cursor even for Zoom.
        let c = zoom_plan(&zin(Pt { x: 500, y: 400 }, RZ_CENTER, RZ_CENTER));
        assert_eq!(c.r, Xywh { x: 75, y: 82, w: 850, h: 636 });
    }

    #[test]
    fn zoom_steps() {
        let pt = Pt { x: 890, y: 400 };
        assert_eq!(zoom_plan(&ZoomIn { shift: true, ..zin(pt, RZ_RIGHT, RZ_CENTER) }).r.x, 88); // 800/64 = 12
        let tiny = ZoomIn { rc: Rect::new(0, 0, 20, 20), ..zin(Pt { x: 19, y: 10 }, RZ_RIGHT, RZ_CENTER) };
        assert_eq!(zoom_plan(&tiny).r.x, -11); // at least SnapThreshold/2 + 1
        assert_eq!(zoom_plan(&ZoomIn { auto_snap: 0, ..tiny }).r.x, -1);
    }

    #[test]
    fn zoom_clamps() {
        let orc = Rect::new(100, 100, 900, 700);
        let (min, max) = (Pt { x: 200, y: 100 }, Pt { x: 820, y: 2000 });
        // Left edge moving: the right edge stays at 900.
        let r = zoom_finish(Xywh { x: 50, y: 100, w: 850, h: 600 }, RZ_LEFT, RZ_CENTER, &orc, min, max);
        assert_eq!(r, Xywh { x: 80, y: 100, w: 820, h: 600 });
        // Centered axis past the limit: back to the original position.
        let r = zoom_finish(Xywh { x: 50, y: 90, w: 900, h: 620 }, RZ_CENTER, RZ_CENTER, &orc, min, max);
        assert_eq!((r.x, r.y, r.w), (100, 90, 820));
        assert_eq!(zoom_finish(Xywh { x: 0, y: 0, w: 10, h: 10 }, RZ_RIGHT, RZ_RIGHT, &orc, min, max), Xywh { x: 0, y: 0, w: 200, h: 100 });
    }

    #[test]
    fn alphas() {
        assert_eq!(wheel_alpha(255, 64, 32), 255);
        assert_eq!(wheel_alpha(255, -64, 32), 191);
        assert_eq!(wheel_alpha(40, -64, 32), 32);
        assert_eq!(wheel_alpha(5, -64, 0), 1);
        assert_eq!(click_alpha(SET, 100, 255, 32), 100);
        assert_eq!(click_alpha(UP, 32, 200, 32), 232);
        assert_eq!(click_alpha(DOWN, 32, 40, 32), 32);
        assert_eq!(click_alpha(TOGGLE, 128, 255, 32), 128);
        assert_eq!(click_alpha(TOGGLE, 128, 128, 32), 255);
        assert_eq!(click_alpha(0, 0, 77, 32), 77);
        assert_eq!(click_alpha(SET, 1000, 0, 32), 255);
    }

    #[test]
    fn volume() {
        assert_eq!(volume_keys(1, false, Some((1, false))), (VK_VOLUME_MUTE, 1));
        assert_eq!(volume_keys(1, false, Some((1, true))), (VK_VOLUME_MUTE, 0));
        assert_eq!(volume_keys(1, true, Some((10, true))), (VK_VOLUME_MUTE, 1));
        assert_eq!(volume_keys(5, false, Some((25, false))), (VK_VOLUME_DOWN, 5));
        assert_eq!(volume_keys(1, false, None), (VK_VOLUME_DOWN, 1));
        assert_eq!(volume_keys(5, true, Some((0, true))), (VK_VOLUME_UP, 5));
    }

    #[test]
    fn rects() {
        let big = Rect::new(0, 0, 100, 100);
        assert!(stacked(&big, &Rect::new(10, 10, 105, 90), 5));
        assert!(!stacked(&big, &Rect::new(10, 10, 106, 90), 5));
        assert!(stacked(&Rect::new(-4, 10, 50, 50), &big, 5)); // big contains it within t, either order
        let w = inflate(Rect::new(10, 10, 20, 20), 5);
        assert_eq!(w, Rect::new(5, 5, 25, 25));
        assert!(w.contains(Pt { x: 5, y: 24 }) && !w.contains(Pt { x: 25, y: 10 }));
    }

    #[test]
    fn message_params() {
        // L + Ctrl + X2 = MK_LBUTTON | MK_CONTROL (8, WinUser.h) | MK_XBUTTON2.
        assert_eq!(mk_flags([true, false, false, true, false, false, true]), 0x49);
        assert_eq!(wheel_wparam(-120, 8) & 0xFFFF_FFFF, 0xFF88_0008);
        let lp = makelparam(-5, 10);
        assert_eq!((lp as u16 as i16, (lp >> 16) as u16 as i16), (-5, 10));
    }
}
