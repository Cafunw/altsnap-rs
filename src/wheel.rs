//! Hook side of the wheel actions (C DoWheelActions' checks and the wheel
//! branch of init_movement_and_actions) and the wheel settings. The action
//! slots (Scroll, ScrollUp, HScroll, HScrollUp x B/T/TB/M/MB/R/RB) live in
//! `buttons::ButtonActions` (S3): the hook picks the slot, locks MV/RZ/CL
//! combos and calls `on_wheel`.
#![forbid(unsafe_code)]

use crate::action::{self, Ac, Action, Ctx, Source};
use crate::blacklist::Blacklist;
use crate::buttons::ROW_SCROLL;
use crate::config::{Config, Ini};
use crate::gate::{self, Names};
use crate::geom::Pt;
use crate::wheel_math::{notches, WHEEL_DELTA};
use crate::win::{self, Hwnd, Prop};
use std::sync::Arc;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_MOUSEHWHEEL;

/// [Advanced] MinAlpha, AlphaDelta, AlphaDeltaShift, ZoomFrac, ZoomFracShift;
/// [Blacklist] Scroll, IScroll.
#[derive(Clone, Debug, Default)]
pub struct WheelConf {
    /// Lowest opacity Transparency reaches, 1..=255.
    pub min_alpha: u8,
    /// Alpha change per notch (negative inverts the wheel), and with Shift.
    pub alpha_delta: i8,
    pub alpha_delta_shift: i8,
    /// Zoom step = size / ZoomFrac (Shift: ZoomFracShift), 2..=255.
    pub zoom_frac: u8,
    pub zoom_frac_shift: u8,
    /// Windows on which every wheel action passes through.
    pub scroll: Blacklist,
    /// Controls HScroll leaves alone.
    pub iscroll: Blacklist,
}

impl WheelConf {
    pub fn load(ini: &Ini) -> Self {
        let signed = |key, def: i8| i8::try_from(ini.num("Advanced", key, def.into())).unwrap_or(def);
        WheelConf {
            min_alpha: ini.byte("Advanced", "MinAlpha", 32).max(1),
            alpha_delta: signed("AlphaDelta", 64),
            alpha_delta_shift: signed("AlphaDeltaShift", 8),
            zoom_frac: ini.byte("Advanced", "ZoomFrac", 16).max(2),
            zoom_frac_shift: ini.byte("Advanced", "ZoomFracShift", 64).max(2),
            scroll: ini.list("Blacklist", "Scroll", ""),
            iscroll: ini.list("Blacklist", "IScroll", "*|ApplicationFrameWindow"),
        }
    }
}

/// One wheel event as the hook sees it.
#[derive(Clone, Copy, Debug)]
pub struct WheelIn {
    /// Action of the slot S3 picked (row by msg and delta sign, slot by ModKey /
    /// title bar / ongoing drag).
    pub action: Action,
    /// WM_MOUSEWHEEL or WM_MOUSEHWHEEL.
    pub msg: u32,
    pub delta: i16,
    pub pt: Pt,
    /// A hotkey (or hotclick) is held.
    pub alt: bool,
    pub shift: bool,
    pub ctrl: bool,
    /// Title-bar hit test (TTBActions), else 0.
    pub hittest: i32,
    /// The window being dragged, for wheel combos during a drag.
    pub drag: Option<Hwnd>,
}

/// What the hook must do after `on_wheel`.
#[derive(Clone, Copy, Debug, Default)]
pub struct WheelOut {
    /// Swallow the wheel event.
    pub block: bool,
    /// The dragged window changed: stop following the cursor (send Cmd::Lock).
    /// Never set here: the hook already locks MV/RZ/CL combos (C LockMovement).
    pub lock: bool,
    /// An action ran: no click forwarding at release.
    pub acted: bool,
    /// Mask the hotkey release with EndSendKey.
    pub blockaltup: bool,
}

/// Hook thread, synchronous and non-blocking: gate (gate::target with
/// wheel = true, or the dragged window), MoveOnOff, the Scroll list and the
/// per-action pass rules, then `action::dispatch` with `Ctx::delta` set:
/// Volume, Transparency and HScroll get the raw delta (they scale it), the
/// other actions run once per whole notch accumulated in `acc` (hook state).
pub fn on_wheel(c: &Arc<Config>, i: &WheelIn, acc: &mut i32) -> WheelOut {
    let mut o = WheelOut::default();
    let mut a = i.action;
    // A 0-delta event has no direction (C toggled Roll on it); Move/Resize on
    // the wheel would start a drag with no button held.
    if i.delta == 0 || !a.is_click() {
        return o;
    }
    let (h, names) = match i.drag {
        Some(h) => (h, Names::of(h)),
        None => match gate::target_for(i.pt, c, i.hittest, true, gate::hung_ok(a.ac)) {
            Some(t) => (t.hwnd, t.names),
            None => return o,
        },
    };
    if gate::move_off(h) {
        return o;
    }
    o.acted = true; // C DoWheelActions records the action before its own checks
    if names.listed(&c.wheel.scroll) {
        return o;
    }
    let child = if a.ac == Ac::HScroll { hscroll_target(c, i.pt) } else { Hwnd::NULL };
    let pass = match a.ac {
        Ac::Transparency => names.listed(&c.windows),
        Ac::HScroll => child.is_null(),
        Ac::Zoom | Ac::Zoom2 => gate::resizable(c, win::style(h), win::prop_get(h, Prop::Style) != 0, &names) & 1 == 0,
        _ => false,
    };
    if pass {
        return o;
    }
    o.block = true;
    o.blockaltup = i.alt;
    let row = ROW_SCROLL + 2 * usize::from(i.msg == WM_MOUSEHWHEEL) + usize::from(i.delta > 0);
    let ctx = Ctx {
        hwnd: h,
        child,
        pt: i.pt,
        delta: i.delta,
        shift: i.shift,
        ctrl: i.ctrl,
        button: row,
        hittest: i.hittest,
        source: Source::Wheel,
        conf: Arc::clone(c),
    };
    if matches!(a.ac, Ac::Volume | Ac::Transparency | Ac::HScroll) {
        action::dispatch(a, ctx);
        return o;
    }
    let n = notches(acc, i32::from(i.delta));
    if a.ac == Ac::Shrt && n < 0 {
        a.fl = a.fl.saturating_add(1); // Shrt_X on wheel up, Shrt_X+1 on wheel down
    }
    let delta = if n > 0 { WHEEL_DELTA as i16 } else { -WHEEL_DELTA as i16 };
    for _ in 0..n.unsigned_abs() {
        action::dispatch(a, Ctx { delta, ..ctx.clone() });
    }
    o
}

/// HScroll target: the deepest window under the cursor, unless it is in
/// IScroll or the foreground window is in [Blacklist] Windows.
fn hscroll_target(c: &Config, pt: Pt) -> Hwnd {
    let child = win::window_from_point(pt);
    let fg = win::foreground();
    let refused = child.is_null() || Names::of(child).listed(&c.wheel.iscroll) || (!fg.is_null() && Names::of(fg).listed(&c.windows));
    if refused { Hwnd::NULL } else { child }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_defaults_and_limits() {
        let w = WheelConf::load(&Ini::default());
        assert_eq!((w.min_alpha, w.alpha_delta, w.alpha_delta_shift, w.zoom_frac, w.zoom_frac_shift), (32, 64, 8, 16, 64));
        assert!(w.scroll.is_empty() && !w.iscroll.is_empty());
        let w = WheelConf::load(&Ini::from_text("[Advanced]\nMinAlpha=0\nZoomFrac=1\nZoomFracShift=300\nAlphaDelta=200\nAlphaDeltaShift=-16\n"));
        assert_eq!((w.min_alpha, w.zoom_frac, w.zoom_frac_shift, w.alpha_delta, w.alpha_delta_shift), (1, 2, 64, 64, -16));
    }

    #[test]
    fn template_matches_defaults() {
        let t = WheelConf::load(&Ini::from_text(crate::config::TEMPLATE));
        assert_eq!(format!("{t:?}"), format!("{:?}", WheelConf::load(&Ini::default())));
        let (t, d) = (Config::from_ini(&Ini::from_text(crate::config::TEMPLATE)), Config::default());
        for row in ROW_SCROLL..ROW_SCROLL + 4 {
            for slot in 0..8 {
                assert_eq!(t.input.actions.get(row, slot), d.input.actions.get(row, slot), "row {row} slot {slot}");
            }
        }
    }
}
