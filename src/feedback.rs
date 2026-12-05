//! Pure helpers for the cursor window (UseCursor) and the hollow frame.
#![forbid(unsafe_code)]

use crate::action::{Ac, Action};
use crate::geom::{Pt, Rect, Xywh, RZ_CENTER, RZ_LEFT, RZ_RIGHT};
use crate::win::overlay::CursorShape;

/// Shape for a drag starting with `action` and resize `edges` (rx, ry, offset);
/// None = no cursor window. Called by the hook at drag start (C CursorToDraw).
pub fn cursor_shape(use_cursor: u8, action: Action, edges: Option<(u8, u8, Pt)>) -> Option<CursorShape> {
    use CursorShape::*;
    if use_cursor == 0 || !action.is_drag() {
        return None;
    }
    if use_cursor == 3 {
        return Some(Arrow);
    }
    if action.ac == Ac::Move {
        return Some(match use_cursor {
            4 => SizeAll,
            1 => Hand,
            _ => Arrow,
        });
    }
    let (rx, ry) = edges.map_or((RZ_CENTER, RZ_CENTER), |e| (e.0, e.1));
    Some(match (rx, ry) {
        (RZ_LEFT, RZ_LEFT) | (RZ_RIGHT, RZ_RIGHT) => SizeNwse,
        (RZ_RIGHT, RZ_LEFT) | (RZ_LEFT, RZ_RIGHT) => SizeNesw,
        (RZ_CENTER, RZ_LEFT | RZ_RIGHT) => SizeNs,
        (RZ_LEFT | RZ_RIGHT, RZ_CENTER) => SizeWe,
        _ => SizeAll,
    })
}

/// Win32 MulDiv: `a * b / c` rounded half away from zero; -1 when `c` is 0.
pub fn mul_div(a: i32, b: i32, c: i32) -> i32 {
    if c == 0 {
        return -1;
    }
    let (n, c) = (i64::from(a) * i64::from(b), i64::from(c));
    let q = (n.abs() + c.abs() / 2) / c.abs();
    (if (n < 0) != (c < 0) { -q } else { q }) as i32
}

/// Visible rect of outer rect `outer` with invisible borders `bd`, its size
/// scaled by (new, old) DPI when Windows will rescale the window on drop.
pub fn frame_rect(outer: Xywh, bd: Rect, scale: Option<(u32, u32)>) -> Rect {
    let (x, y) = (outer.x + bd.left, outer.y + bd.top);
    let (mut w, mut h) = (outer.w - bd.left - bd.right, outer.h - bd.top - bd.bottom);
    if let Some((n, o)) = scale {
        let (n, o) = (n as i32, o as i32);
        (w, h) = (mul_div(w, n, o), mul_div(h, n, o));
    }
    Rect::new(x, y, x + w, y + h)
}

/// The four `t`-pixel strips of the outline frame: top, left, bottom, right.
pub fn strips(r: Rect, t: i32) -> [Xywh; 4] {
    let (x, y, w, h) = (r.left, r.top, r.w(), r.h());
    [Xywh { x, y, w, h: t }, Xywh { x, y, w: t, h }, Xywh { x, y: y + h - t, w, h: t }, Xywh { x: x + w - t, y, w: t, h }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_table() {
        let mv = Action::MOVE;
        let rz = |rx, ry| (Action::RESIZE, Some((rx, ry, Pt::default())));
        assert_eq!(cursor_shape(0, mv, None), None);
        assert_eq!(cursor_shape(1, Action::NOTHING, None), None);
        assert_eq!(cursor_shape(1, mv, None), Some(CursorShape::Hand));
        assert_eq!(cursor_shape(2, mv, None), Some(CursorShape::Arrow));
        assert_eq!(cursor_shape(4, mv, None), Some(CursorShape::SizeAll));
        let expect = [
            ((RZ_LEFT, RZ_LEFT), CursorShape::SizeNwse),
            ((RZ_RIGHT, RZ_RIGHT), CursorShape::SizeNwse),
            ((RZ_RIGHT, RZ_LEFT), CursorShape::SizeNesw),
            ((RZ_LEFT, RZ_RIGHT), CursorShape::SizeNesw),
            ((RZ_CENTER, RZ_LEFT), CursorShape::SizeNs),
            ((RZ_CENTER, RZ_RIGHT), CursorShape::SizeNs),
            ((RZ_LEFT, RZ_CENTER), CursorShape::SizeWe),
            ((RZ_RIGHT, RZ_CENTER), CursorShape::SizeWe),
            ((RZ_CENTER, RZ_CENTER), CursorShape::SizeAll),
        ];
        for ((rx, ry), shape) in expect {
            let (a, e) = rz(rx, ry);
            for u in [1, 2, 4] {
                assert_eq!(cursor_shape(u, a, e), Some(shape));
            }
            assert_eq!(cursor_shape(3, a, e), Some(CursorShape::Arrow));
            assert_eq!(cursor_shape(0, a, e), None);
        }
    }

    #[test]
    fn frame_geometry() {
        let outer = Xywh { x: 93, y: 100, w: 1015, h: 607 };
        let bd = Rect::new(7, 0, 7, 7);
        assert_eq!(frame_rect(outer, bd, None), Rect::new(100, 100, 1101, 700));
        assert_eq!(frame_rect(outer, bd, Some((144, 96))).w(), 1502); // 1001 * 1.5 rounded
        assert_eq!(mul_div(-3, 1, 2), -2);
        assert_eq!(mul_div(5, 1, 0), -1);
        let s = strips(Rect::new(10, 20, 110, 70), 4);
        assert_eq!(s[0], Xywh { x: 10, y: 20, w: 100, h: 4 });
        assert_eq!(s[1], Xywh { x: 10, y: 20, w: 4, h: 50 });
        assert_eq!(s[2], Xywh { x: 10, y: 66, w: 100, h: 4 });
        assert_eq!(s[3], Xywh { x: 106, y: 20, w: 4, h: 50 });
    }
}
