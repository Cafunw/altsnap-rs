//! Pure geometry and decisions of the click actions: Restore placement,
//! Center, MaximizeHV, Step, Borderless style, tiled Focus pick, Roll.
//! No Win32, no unsafe; `actions.rs` feeds it window and monitor rects.
#![forbid(unsafe_code)]

use crate::action::Dir;
use crate::geom::{Pt, Rect, Xywh};

/// DoubleClamp (hooks.c:5040): start of a restored window of length `len`
/// so the click point `p` (on lo..hi) stays on it: near an edge it keeps
/// that edge, else `p` lands at 2/5 of the window.
pub fn double_clamp(p: i32, lo: i32, hi: i32, len: i32) -> i32 {
    let c = len.min(hi - lo);
    if hi - p < c / 2 {
        hi - len
    } else if p - lo < c / 2 {
        lo
    } else {
        p - 2 * len / 5
    }
}

/// CenterWindow (hooks.c:4078): outer rect of a `w` x `h` window centred on
/// `area`, its invisible borders `bd` left out of the centring. `trim`
/// shrinks a window larger than the area to fit it.
pub fn center_rect(area: Rect, w: i32, h: i32, bd: Rect, trim: bool) -> Xywh {
    let mut r = Xywh {
        x: area.left + (area.w() - (w - bd.left - bd.right)) / 2 - bd.left,
        y: area.top + (area.h() - (h - bd.top - bd.bottom)) / 2 - bd.top,
        w,
        h,
    };
    if trim && r.x < area.left - bd.left {
        r.x = area.left - bd.left;
        r.w = area.w() + bd.left + bd.right;
    }
    if trim && r.y < area.top - bd.top {
        r.y = area.top - bd.top;
        r.h = area.h() + bd.top + bd.bottom;
    }
    r
}

/// MaximizeHV (hooks.c:4427): full area height keeping x and width, or
/// (`horizontal`) full width keeping y and height.
pub fn maximize_hv(wnd: Rect, area: Rect, bd: Rect, horizontal: bool) -> Xywh {
    if horizontal {
        Xywh { x: area.left - bd.left, y: wnd.top, w: area.w() + bd.left + bd.right, h: wnd.h() }
    } else {
        Xywh { x: wnd.left, y: area.top - bd.top, w: wnd.w(), h: area.h() + bd.top + bd.bottom }
    }
}

/// ActionBorderless (hooks.c:4046): style without caption and sizing border
/// (`shift`: keep the sizing border), or WS_OVERLAPPEDWINDOW added to a
/// window that has neither.
pub fn borderless_style(s: u32, shift: bool) -> u32 {
    const WS_CAPTION: u32 = 0x00C0_0000;
    const WS_THICKFRAME: u32 = 0x0004_0000;
    const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
    if s & WS_CAPTION == WS_CAPTION || s & WS_THICKFRAME != 0 {
        s & !(if shift { WS_CAPTION } else { WS_CAPTION | WS_THICKFRAME })
    } else {
        s | WS_OVERLAPPEDWINDOW
    }
}

/// Undoing Borderless: the saved style, but with the window's current state
/// bits (maximized, minimized, visible, disabled); C wrote back stale ones,
/// so a window maximized while borderless lost its maximized state.
pub fn restored_style(saved: u32, cur: u32) -> u32 {
    const STATE: u32 = 0x0100_0000 | 0x2000_0000 | 0x1000_0000 | 0x0800_0000; // WS_MAXIMIZE WS_MINIMIZE WS_VISIBLE WS_DISABLED
    (saved & !STATE) | (cur & STATE)
}

/// StepWindow (hooks.c:4534): signed offset, vertical axis, snap threshold
/// `min(|step| - 1, SnapThreshold)` (so a step can leave a snap). None for a
/// zero step (C snapped within 255 px then).
pub fn step_params(dir: Dir, px: i16, snap_threshold: i32) -> Option<(i32, bool, i32)> {
    let px = i32::from(px);
    if px == 0 {
        return None;
    }
    let s = if matches!(dir, Dir::Left | Dir::Up) { -px } else { px };
    Some((s, matches!(dir, Dir::Up | Dir::Down), (s.abs() - 1).min(snap_threshold)))
}

/// IsRectInMonitors (hooks.c:4522): more than 8 px of `r` overlap one area.
pub fn rect_in_monitors(r: &Rect, mons: &[Rect]) -> bool {
    mons.iter().any(|m| m.left < r.right - 8 && r.left + 8 < m.right && m.top < r.bottom - 8 && r.top + 8 < m.bottom)
}

fn centre(r: &Rect) -> Pt {
    Pt { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 }
}

/// FindTiledWindow (hooks.c:4770): index of the candidate nearest to `origin`
/// in direction `d`, by window centres. First a beam as wide as half the
/// window, then (nothing found) a 45 degree cone. Candidates are in Z-order,
/// top first; on a tie the higher one wins.
pub fn find_tiled(origin: Rect, cands: &[Rect], d: Dir) -> Option<usize> {
    let o = centre(&origin);
    let beam = (origin.w() / 2).min(origin.h() / 2);
    let mut best = None;
    let mut dist = (0x7fff_fff0, 0x7fff_fff0); // (|dx|, |dy|) of the best so far
    for diagonal in [false, true] {
        for (i, c) in cands.iter().enumerate() {
            let p = centre(c);
            let (dx, dy) = (p.x - o.x, p.y - o.y);
            let (ax, ay) = (dx.abs(), dy.abs());
            // (right side, distance along d, distance across, best along, best across)
            let (side, along, across, b_along, b_across) = match d {
                Dir::Left => (dx < 0, ax, ay, dist.0, dist.1),
                Dir::Right => (dx > 0, ax, ay, dist.0, dist.1),
                Dir::Up => (dy < 0, ay, ax, dist.1, dist.0),
                Dir::Down => (dy > 0, ay, ax, dist.1, dist.0),
            };
            let in_cone = if diagonal { across <= along } else { across < beam };
            if side && in_cone && (along < b_along || (along == b_along && across < b_across)) {
                dist = (ax, ay);
                best = Some(i);
            }
        }
        if best.is_some() {
            break;
        }
    }
    best
}

/// What Roll does (RollWindow, hooks.c:3598).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RollOp {
    Nothing,
    /// Shrink to the caption height; `save`: store the height first.
    Shrink { save: bool },
    /// Back to the saved height.
    Unroll,
    /// Maximized and rolled: minimize then maximize again.
    Remaximize,
}

/// `delta` > 0 roll, < 0 unroll, 0 toggle. `mx_rolled`: a maximized window
/// lower than a quarter of its work area (IsMXRolled); `rolled`: ROLLED flag.
pub fn roll_op(zoomed: bool, mx_rolled: bool, rolled: bool, delta: i32) -> RollOp {
    if zoomed {
        if delta <= 0 && mx_rolled {
            RollOp::Remaximize
        } else if delta >= 0 && !mx_rolled {
            RollOp::Shrink { save: false }
        } else {
            RollOp::Nothing
        }
    } else if rolled && delta <= 0 {
        RollOp::Unroll
    } else if (!rolled && delta == 0) || delta > 0 {
        RollOp::Shrink { save: !rolled }
    } else {
        RollOp::Nothing
    }
}

/// IsMXRolled (hooks.c:3589).
pub const fn is_mx_rolled(h: i32, work_h: i32) -> bool {
    h < work_h / 4
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: Rect = Rect::new(0, 0, 1920, 1040);
    const BD: Rect = Rect::new(7, 0, 7, 7);

    #[test]
    fn double_clamp_edges() {
        assert_eq!(double_clamp(990, 0, 1000, 400), 600); // near the right edge
        assert_eq!(double_clamp(10, 0, 1000, 400), 0); // near the left edge
        assert_eq!(double_clamp(500, 0, 1000, 400), 340); // p - 2/5 len
        assert_eq!(double_clamp(150, 100, 300, 800), 100); // longer than the window: c = 200
        assert_eq!(double_clamp(250, 100, 300, 800), -500);
    }

    #[test]
    fn center_with_borders_and_trim() {
        // The visible 800 x 600 part is centred: (1920 - 800) / 2 - 7, (1040 - 600) / 2.
        assert_eq!(center_rect(MON, 814, 607, BD, false), Xywh { x: 553, y: 220, w: 814, h: 607 });
        let off = Rect::new(1920, 0, 3840, 1040);
        assert_eq!(center_rect(off, 814, 607, BD, false).x, 1920 + 553);
        // Larger than the area: untrimmed it hangs over, trimmed it fits exactly.
        assert_eq!(center_rect(MON, 2014, 1207, BD, false), Xywh { x: -47, y: -80, w: 2014, h: 1207 });
        assert_eq!(center_rect(MON, 2014, 1207, BD, true), Xywh { x: -7, y: 0, w: 1934, h: 1047 });
        assert_eq!(center_rect(MON, 2014, 600, BD, true), Xywh { x: -7, y: 223, w: 1934, h: 600 });
    }

    #[test]
    fn maximize_hv_axes() {
        let wnd = Rect::new(100, 200, 900, 800);
        assert_eq!(maximize_hv(wnd, MON, BD, false), Xywh { x: 100, y: 0, w: 800, h: 1047 });
        assert_eq!(maximize_hv(wnd, MON, BD, true), Xywh { x: -7, y: 200, w: 1934, h: 600 });
    }

    #[test]
    fn borderless_styles() {
        const OVERLAPPED: u32 = 0x00CF_0000;
        const POPUP: u32 = 0x8000_0000;
        const VISIBLE: u32 = 0x1000_0000;
        assert_eq!(borderless_style(OVERLAPPED | VISIBLE, false), 0x000B_0000 | VISIBLE); // sysmenu+min+max stay
        assert_eq!(borderless_style(OVERLAPPED, true), 0x000F_0000); // thick frame kept
        assert_eq!(borderless_style(POPUP | 0x0004_0000, false), POPUP); // thick frame only
        assert_eq!(borderless_style(POPUP, false), POPUP | OVERLAPPED); // frameless gets a frame
        assert_eq!(borderless_style(0x0080_0000, false), 0x0080_0000 | OVERLAPPED); // WS_BORDER alone
        // Undo: saved frame bits, current state bits.
        const MAXIMIZE: u32 = 0x0100_0000;
        let saved = OVERLAPPED | VISIBLE;
        let cur = borderless_style(saved, false) | MAXIMIZE;
        assert_eq!(restored_style(saved, cur), saved | MAXIMIZE);
        assert_eq!(restored_style(saved | MAXIMIZE, borderless_style(saved, false)), saved);
    }

    #[test]
    fn step_threshold_and_axis() {
        assert_eq!(step_params(Dir::Left, 10, 20), Some((-10, false, 9)));
        assert_eq!(step_params(Dir::Down, 50, 20), Some((50, true, 20)));
        assert_eq!(step_params(Dir::Up, -5, 20), Some((5, true, 4)));
        assert_eq!(step_params(Dir::Right, 1, 20), Some((1, false, 0)));
        assert_eq!(step_params(Dir::Right, 0, 20), None);
        assert_eq!(step_params(Dir::Up, i16::MIN, 255), Some((32768, true, 255)));
    }

    #[test]
    fn monitors_overlap_by_more_than_8px() {
        let mons = [MON, Rect::new(1920, 0, 3840, 1080)];
        assert!(rect_in_monitors(&Rect::new(100, 100, 500, 500), &mons));
        assert!(rect_in_monitors(&Rect::new(-391, 100, 9, 500), &mons)); // 9 px in
        assert!(!rect_in_monitors(&Rect::new(-392, 100, 8, 500), &mons)); // 8 px: off
        assert!(!rect_in_monitors(&Rect::new(100, 1032, 500, 1400), &mons));
        assert!(rect_in_monitors(&Rect::new(3000, -200, 3500, 100), &mons));
    }

    #[test]
    fn tiled_neighbours_on_a_grid() {
        // 2x2 grid: 0 top-left, 1 top-right, 2 bottom-left, 3 bottom-right.
        let g = [Rect::new(0, 0, 960, 520), Rect::new(960, 0, 1920, 520), Rect::new(0, 520, 960, 1040), Rect::new(960, 520, 1920, 1040)];
        let pick = |from: usize, d| {
            let others: Vec<usize> = (0..4).filter(|&i| i != from).collect();
            let rects: Vec<Rect> = others.iter().map(|&i| g[i]).collect();
            find_tiled(g[from], &rects, d).map(|i| others[i])
        };
        assert_eq!(pick(0, Dir::Right), Some(1));
        assert_eq!(pick(0, Dir::Down), Some(2));
        assert_eq!(pick(0, Dir::Left), None);
        assert_eq!(pick(0, Dir::Up), None);
        assert_eq!(pick(3, Dir::Left), Some(2));
        assert_eq!(pick(3, Dir::Up), Some(1));
        assert_eq!(pick(1, Dir::Down), Some(3));
        assert_eq!(pick(2, Dir::Right), Some(3));
    }

    #[test]
    fn tiled_beam_then_diagonal_and_ties() {
        let o = Rect::new(0, 0, 400, 400); // centre 200,200, beam 200
        // Only a diagonal neighbour to the right: missed by the beam, found by the cone.
        let diag = [Rect::new(500, 300, 900, 700)]; // centre 700,500: dx 500, dy 300
        assert_eq!(find_tiled(o, &diag, Dir::Right), Some(0));
        assert_eq!(find_tiled(o, &diag, Dir::Down), None); // dy < dx: outside the down cone
        // Beam hit wins over a closer diagonal one.
        let both = [Rect::new(300, 300, 500, 700), Rect::new(800, 0, 1200, 400)]; // centres 400,500 and 1000,200
        assert_eq!(find_tiled(o, &both, Dir::Right), Some(1));
        // Same distance: the first (topmost) stays.
        let tie = [Rect::new(500, 0, 900, 400), Rect::new(500, 0, 900, 400)];
        assert_eq!(find_tiled(o, &tie, Dir::Right), Some(0));
        // Same along-distance: the one closer across wins.
        let across = [Rect::new(500, 100, 900, 500), Rect::new(500, 0, 900, 400)];
        assert_eq!(find_tiled(o, &across, Dir::Right), Some(1));
    }

    #[test]
    fn roll_decisions() {
        use RollOp::*;
        assert_eq!(roll_op(false, false, false, 0), Shrink { save: true });
        assert_eq!(roll_op(false, false, true, 0), Unroll);
        assert_eq!(roll_op(false, false, false, 120), Shrink { save: true });
        assert_eq!(roll_op(false, false, true, 120), Shrink { save: false });
        assert_eq!(roll_op(false, false, false, -120), Nothing);
        assert_eq!(roll_op(false, false, true, -1), Unroll);
        assert_eq!(roll_op(true, false, false, 0), Shrink { save: false });
        assert_eq!(roll_op(true, true, false, 0), Remaximize);
        assert_eq!(roll_op(true, true, false, 120), Nothing);
        assert_eq!(roll_op(true, false, false, -120), Nothing);
        assert!(is_mx_rolled(39, 1040) && !is_mx_rolled(260, 1040));
    }
}
