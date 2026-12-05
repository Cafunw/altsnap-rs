//! Title-bar hit test (InTitlebar / HitTestTimeoutbl, hooks.c:597-623,
//! 5232-5256; HitTestTimeoutL, unfuck.h:1595).

use super::{modk, St};
use crate::buttons::{self, HTCAPTION, HTMINBUTTON, HTTRANSPARENT};
use crate::config::Config;
use crate::gate::Names;
use crate::geom::Pt;
use crate::win::{self, input, Hwnd};

/// Per WM_NCHITTEST wait. The hook blocks all input meanwhile, and a
/// timed-out window just gets no title-bar action (C waited 200-255 ms per window).
const TIMEOUT_MS: u32 = 100;

/// Title-bar area for a button / wheel down at `pt` when its T slot applies,
/// else 0. Call it on a copy of the state, before taking the state for the
/// event: the hook may be re-entered while the hit test waits.
pub(super) fn prehit(s: &St, c: &Config, row: usize, pt: Pt) -> i32 {
    let ttb = c.input.ttb_actions;
    if ttb == 0 {
        return 0;
    }
    let mk = modk(c);
    let acts = &c.input.actions;
    if acts.title(row, mk).is_nothing() || (!s.action.is_nothing() && s.action.ac != acts.grab(mk).ac) {
        return 0; // no T action, or the combo path takes the click
    }
    let armed = s.alt != 0;
    if !((ttb & 1 != 0 && !armed) || (ttb & 2 != 0 && armed)) {
        return 0;
    }
    let w = win::window_from_point(pt);
    if w.is_null() {
        return 0;
    }
    let area = hit_test_bl(c, w, pt);
    if buttons::titlebar_accepts(area, row, c.input.bl_cap_buttons, c.input.bl_upper_border) { area } else { 0 }
}

/// HitTestTimeoutbl: MMBLower windows have no title bar; NCHittest ones
/// (UWP frames) are asked at the root; HTCAPTION over the caption buttons
/// (Win10 bug) reads as a button. Any thread; blocks up to a few timeouts.
pub(super) fn hit_test_bl(c: &Config, w: Hwnd, pt: Pt) -> i32 {
    let root = win::root(w);
    let names = Names::of(root);
    if names.listed(&c.input.mmblower) {
        return 0;
    }
    let mut area = None;
    if w != root && names.listed(&c.input.nchittest) {
        match input::nc_hit_test(root, pt, TIMEOUT_MS) {
            None => return 0, // busy: do not wait again on the child
            Some(HTCAPTION) => area = Some(HTCAPTION),
            Some(_) => {}
        }
    }
    let area = area.unwrap_or_else(|| hit_test_chain(w, pt));
    if area == HTCAPTION && input::caption_buttons_rect(root).is_some_and(|b| b.contains(pt)) {
        return HTMINBUTTON;
    }
    area
}

/// WM_NCHITTEST, climbing parents while the answer is HTTRANSPARENT.
fn hit_test_chain(mut w: Hwnd, pt: Pt) -> i32 {
    let mut area = 0;
    while !w.is_null() {
        match input::nc_hit_test(w, pt, TIMEOUT_MS) {
            Some(HTTRANSPARENT) => area = HTTRANSPARENT,
            Some(a) => return a,
            None => break,
        }
        w = win::parent(w);
    }
    area
}
