//! MoveTrans: window alpha while dragging, restored exactly at the end.
//! Worker thread only: SetWindowLongPtr sends WM_STYLECHANGING/ED to the window.
#![forbid(unsafe_code)]

use crate::win::{self, wm, Hwnd};
use windows_sys::Win32::UI::WindowsAndMessaging::{LWA_ALPHA, WS_EX_LAYERED, WS_EX_NOREDIRECTIONBITMAP};

/// What to put back at the end of the drag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Saved {
    /// We added WS_EX_LAYERED.
    Added(Hwnd),
    /// It was layered already: (colour key, alpha, LWA flags).
    Attrs(Hwnd, u32, u8, u32),
}

#[derive(Debug, PartialEq, Eq)]
enum Plan {
    AddLayered,
    /// Keep the colour key and flags, add LWA_ALPHA.
    SetAttrs(u32, u32),
}

/// Per-pixel-alpha windows (UpdateLayeredWindow: layered without attributes)
/// and DirectComposition ones (WS_EX_NOREDIRECTIONBITMAP) would vanish or
/// turn black if made layered: left alone.
fn plan(exstyle: u32, attrs: Option<(u32, u8, u32)>) -> Option<Plan> {
    if exstyle & WS_EX_NOREDIRECTIONBITMAP != 0 {
        return None;
    }
    if exstyle & WS_EX_LAYERED == 0 {
        return Some(Plan::AddLayered);
    }
    attrs.map(|(k, _, f)| Plan::SetAttrs(k, f | LWA_ALPHA))
}

pub fn apply(h: Hwnd, alpha: u8) -> Option<Saved> {
    let ex = win::exstyle(h);
    let attrs = if ex & WS_EX_LAYERED != 0 { win::layered_attrs(h) } else { None };
    match plan(ex, attrs)? {
        Plan::AddLayered => {
            if !win::set_exstyle(h, ex | WS_EX_LAYERED) {
                return None;
            }
            if !win::set_layered_attrs(h, 0, alpha, LWA_ALPHA) {
                win::set_exstyle(h, ex);
                return None;
            }
            Some(Saved::Added(h))
        }
        Plan::SetAttrs(k, f) => {
            let (_, a, of) = attrs?;
            win::set_layered_attrs(h, k, alpha, f).then_some(Saved::Attrs(h, k, a, of))
        }
    }
}

pub fn restore(s: Saved) {
    match s {
        Saved::Added(h) if win::is_window(h) => {
            if wm::responds(h, wm::ALIVE_MS) {
                win::set_exstyle(h, win::exstyle(h) & !WS_EX_LAYERED);
            } else {
                // Frozen: changing the style would block on it; at least make it opaque.
                win::set_layered_attrs(h, 0, 255, LWA_ALPHA);
            }
        }
        Saved::Attrs(h, k, a, f) if win::is_window(h) => {
            win::set_layered_attrs(h, k, a, f);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::LWA_COLORKEY;

    #[test]
    fn plans() {
        assert_eq!(plan(0, None), Some(Plan::AddLayered));
        assert_eq!(plan(WS_EX_LAYERED, Some((0xFF00FF, 0, LWA_COLORKEY))), Some(Plan::SetAttrs(0xFF00FF, LWA_COLORKEY | LWA_ALPHA)));
        assert_eq!(plan(WS_EX_LAYERED, None), None);
        assert_eq!(plan(WS_EX_NOREDIRECTIONBITMAP, None), None);
    }
}
