//! MDI children as targets (C MDIorNOT, GetMDInfo). Inside a drag every rect
//! stays in screen coordinates; `to_parent` converts at the Win32 write boundary.
#![forbid(unsafe_code)]

use crate::blacklist::Blacklist;
use crate::gate::Names;
use crate::geom::{Pt, Rect, Xywh};
use crate::win::{self, wm, Hwnd};
use windows_sys::Win32::UI::WindowsAndMessaging::WS_EX_MDICHILD;

/// The MDIClient a child lives in: origin of its client area and the area itself.
#[derive(Clone, Copy, Debug, Default)]
pub struct Mdi {
    pub client: Hwnd,
    pub origin: Pt,
    pub area: Rect,
}

impl Mdi {
    /// Screen rect to MDIClient client coordinates (SetWindowPos, rcNormalPosition).
    pub fn to_parent(self, r: Xywh) -> Xywh {
        Xywh { x: r.x - self.origin.x, y: r.y - self.origin.y, ..r }
    }
    /// Direct children of the client (documents), topmost first.
    pub fn children(&self, mut f: impl FnMut(Hwnd)) {
        let client = self.client;
        win::enum_child_windows(client, |h| {
            if win::parent(h) == client {
                f(h);
            }
            true
        });
    }
}

/// `to_parent` for an optional MDI client (identity for top-level windows).
pub fn to_parent(m: Option<&Mdi>, r: Xywh) -> Xywh {
    m.map_or(r, |m| m.to_parent(r))
}

/// Target for a click on `hit`: (root window, None), or (MDI child, Some(MDIClient))
/// unless the root is in `mdis`. Message-free: called by `gate::target` on the hook thread.
pub fn pick(hit: Hwnd, mdis: &Blacklist) -> (Hwnd, Option<Hwnd>) {
    let root = win::root(hit);
    let mut h = hit;
    while h != root {
        let p = win::parent(h);
        if p.is_null() {
            break;
        }
        if p == h {
            return (h, None); // C quirk kept
        }
        if win::exstyle(h) & WS_EX_MDICHILD != 0 {
            // Name lookups only once an MDI child was found.
            return if Names::of(root).listed(mdis) { (root, None) } else { (h, Some(p)) };
        }
        h = p;
    }
    (root, None)
}

/// Worker thread.
pub fn info(client: Hwnd) -> Option<Mdi> {
    let area = wm::client_rect_screen(client)?;
    Some(Mdi { client, origin: Pt { x: area.left, y: area.top }, area })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_coordinates() {
        let m = Mdi { client: Hwnd::NULL, origin: Pt { x: 100, y: 50 }, area: Rect::new(100, 50, 900, 650) };
        let r = Xywh { x: 120, y: 60, w: 300, h: 200 };
        assert_eq!(m.to_parent(r), Xywh { x: 20, y: 10, w: 300, h: 200 });
        assert_eq!(to_parent(None, r), r);
        assert_eq!(to_parent(Some(&m), r).x, 20);
    }
}
