//! Identify window (config.c FindWindowProc): drag the finder icon onto a
//! window to fill the Blacklist page's Identify fields with its data.
#![forbid(unsafe_code)]

use super::ids::*;
use crate::geom::Pt;
use crate::win::ui::{self as wui, Dlg};
use crate::win::{self, Hwnd};
use std::cell::Cell;
use windows_sys::Win32::UI::WindowsAndMessaging::{MA_NOACTIVATE, WM_ERASEBKGND, WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEACTIVATE, WM_RBUTTONUP};

thread_local! {
    static OVERLAY: Cell<isize> = const { Cell::new(0) };
    static PAGE: Cell<isize> = const { Cell::new(0) };
}

/// Click on the finder icon: cover the screen with the invisible overlay
/// (finder cursor) and hide the icon so it looks picked up.
pub fn start(page: Dlg) {
    if OVERLAY.get() != 0 {
        return;
    }
    if let Some(h) = wui::create_finder_overlay(IDI_FIND) {
        OVERLAY.set(h.as_isize());
        PAGE.set(page.0.as_isize());
        page.show(IDC_FINDWINDOW, false);
    }
}

/// The page is going away: drop the overlay.
pub fn cancel() {
    let h = OVERLAY.replace(0);
    if h != 0 {
        wui::destroy_finder(Hwnd::from_isize(h));
    }
}

/// `AltSnapRs-Finder` window procedure: the next button release picks
/// (left) or cancels (right, middle).
pub(crate) fn on_message(h: Hwnd, msg: u32) -> Option<isize> {
    match msg {
        WM_LBUTTONUP | WM_MBUTTONUP | WM_RBUTTONUP => {
            let pt = win::message_pos();
            let page = Dlg(Hwnd::from_isize(PAGE.get()));
            if page.item_rect(IDC_FINDWINDOW).is_some_and(|r| r.contains(pt)) {
                return Some(0); // release of the click that started the tool
            }
            wui::hide(h); // or WindowFromPoint finds the overlay
            if msg == WM_LBUTTONUP {
                fill(page, pt);
            }
            page.show(IDC_FINDWINDOW, true);
            cancel();
            Some(0)
        }
        WM_ERASEBKGND => Some(1),
        // Clicks must not activate the overlay: when it is destroyed the
        // settings window would lose the activation (and fall behind the target).
        WM_MOUSEACTIVATE => Some(MA_NOACTIVATE as isize),
        _ => None,
    }
}

fn fill(page: Dlg, pt: Pt) {
    let child = win::window_from_point(pt);
    let root = win::root(child);
    page.set_text(IDC_NEWRULE, &format!("{}|{}", win::window_text(root), win::class_name(root)));
    // UWP: win::exe_name reports the hosted app, not ApplicationFrameHost.exe.
    let exe = win::exe_name(root);
    if !exe.is_empty() {
        page.set_text(IDC_NEWPROGNAME, &exe);
    }
    page.set_text(IDC_GWLSTYLE, &format!("{:X}", win::style(root)));
    page.set_text(IDC_GWLEXSTYLE, &format!("{:X}", win::exstyle(root)));
    page.set_text(IDC_NCHITTEST, &format!("{}/{}", hit_test(child, pt), hit_test(root, pt)));
    let in_buttons = win::input::caption_buttons_rect(root).is_some_and(|r| r.contains(pt));
    page.set_text(IDC_DWMCAPBUTTON, if in_buttons { "Yes" } else { "No" });
    if let Some(r) = win::visible_rect(root) {
        let gap = super::num("Advanced", "SnapGap", 0).clamp(-128, 127);
        page.set_text(IDC_RECT, &super::rect_str(super::inflate(r, gap)));
    }
    let owner = win::owner(root);
    page.set_text(IDC_WINHANDLES, &format!("Hwnd: {:X}, Root: {:X}, Owner: {:X}", child.as_isize(), root.as_isize(), owner.as_isize()));
}

/// WM_NCHITTEST (255 ms timeout), going up through HTTRANSPARENT children:
/// 0 when a window does not answer, -1 when no parent answers.
fn hit_test(mut h: Hwnd, pt: Pt) -> i32 {
    const HTTRANSPARENT: i32 = -1;
    loop {
        match win::input::nc_hit_test(h, pt, 255) {
            None => return 0,
            Some(HTTRANSPARENT) => {
                h = win::parent(h);
                if h.is_null() {
                    return HTTRANSPARENT;
                }
            }
            Some(r) => return r,
        }
    }
}
