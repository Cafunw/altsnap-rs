//! The single action type of the whole program (C `action_t`), the ini name
//! parser (C `MapActionW`), the `-a` / WM_AS_ACTION packing, and `dispatch`,
//! which sends an action to the module and thread that owns it.
#![forbid(unsafe_code)]
#![allow(dead_code)] // contract API: later waves use parts of it (CONTRACT.md); drop once wave 2 lands

use crate::config::{strtoi, Config};
use crate::geom::Pt;
use crate::win::Hwnd;
use std::sync::Arc;

/// Action kind. The discriminant is the C ACTION_MAP index (hooks.h:103-159):
/// `Action::pack` puts it on the wire, so never reorder.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Ac {
    #[default]
    Nothing,
    Move,
    Resize,
    Restore,
    Menu,
    Minimize,
    Maximize,
    Center,
    Center2,
    AlwaysOnTop,
    Close,
    Lower,
    Focus,
    Borderless,
    Kill,
    Pause,
    Resume,
    RevealExe,
    MaximizeHV,
    MinAllOther,
    Mute,
    SideSnap,
    ExtendSnap,
    ExtendTNEdge,
    MoveTNEdge,
    NStacked,
    NStacked2,
    PStacked,
    PStacked2,
    StackList,
    StackList2,
    AltTabList,
    AltTabFullList,
    ASOnOff,
    MoveOnOff,
    MZone,
    XZone,
    Step,
    NLayout,
    PLayout,
    Shrt,
    NPLayout,
    Roll,
    AltTab,
    Volume,
    Transparency,
    HScroll,
    Zoom,
    Zoom2,
    NPStacked,
    NPStacked2,
    /// Action menu item "Send original click" (C AC_ORICLICK). No ini name.
    OriClick,
}

const ALL: [Ac; 52] = {
    use Ac::*;
    [
        Nothing, Move, Resize, Restore, Menu, Minimize, Maximize, Center, Center2, AlwaysOnTop, Close, Lower, Focus,
        Borderless, Kill, Pause, Resume, RevealExe, MaximizeHV, MinAllOther, Mute, SideSnap, ExtendSnap, ExtendTNEdge,
        MoveTNEdge, NStacked, NStacked2, PStacked, PStacked2, StackList, StackList2, AltTabList, AltTabFullList, ASOnOff,
        MoveOnOff, MZone, XZone, Step, NLayout, PLayout, Shrt, NPLayout, Roll, AltTab, Volume, Transparency, HScroll,
        Zoom, Zoom2, NPStacked, NPStacked2, OriClick,
    ]
};

/// Exact, case-sensitive ini spellings, index == discriminant (OriClick has none).
pub const NAMES: [&str; 51] = [
    "Nothing", "Move", "Resize", "Restore", "Menu", "Minimize", "Maximize", "Center", "Center2", "AlwaysOnTop", "Close",
    "Lower", "Focus", "Borderless", "Kill", "Pause", "Resume", "RevealExe", "MaximizeHV", "MinAllOther", "Mute",
    "SideSnap", "ExtendSnap", "ExtendTNEdge", "MoveTNEdge", "NStacked", "NStacked2", "PStacked", "PStacked2", "StackList",
    "StackList2", "AltTabList", "AltTabFullList", "ASOnOff", "MoveOnOff", "MZone", "XZone", "Step", "NLayout", "PLayout",
    "Shrt", "NPLayout", "Roll", "AltTab", "Volume", "Transparency", "HScroll", "Zoom", "Zoom2", "NPStacked", "NPStacked2",
];

/// Legacy zone names documented in the dni (dni:119); C never parsed them.
const ZONE_ALIASES: [(&str, Ac, u8); 8] = [
    ("MLZone", Ac::MZone, LEFT),
    ("MTZone", Ac::MZone, UP),
    ("MRZone", Ac::MZone, RIGHT),
    ("MBZone", Ac::MZone, DOWN),
    ("XLZone", Ac::XZone, LEFT),
    ("XTZone", Ac::XZone, UP),
    ("XRZone", Ac::XZone, RIGHT),
    ("XBZone", Ac::XZone, DOWN),
];

// ActionInfo bits (hooks.h:180-199): what an action does to the window.
pub const INFO_MOVE: u8 = 1;
pub const INFO_RESIZE: u8 = 2;
pub const INFO_ZORDER: u8 = 4;
pub const INFO_CLOSE: u8 = 8;

// First-parameter letters (C ACFL_*): `_L _U _R _D _S _T`.
pub const LEFT: u8 = 1;
pub const UP: u8 = 2;
pub const RIGHT: u8 = 3;
pub const DOWN: u8 = 4;
pub const SET: u8 = 5;
pub const TOGGLE: u8 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Up,
    Right,
    Down,
}

impl Ac {
    pub fn from_index(i: u8) -> Option<Ac> {
        ALL.get(usize::from(i)).copied()
    }
    pub fn name(self) -> &'static str {
        NAMES.get(self as usize).copied().unwrap_or("OriClick")
    }
    /// ActionInfo (INFO_* bits).
    pub const fn info(self) -> u8 {
        const MV: u8 = INFO_MOVE;
        const MR: u8 = INFO_MOVE | INFO_RESIZE;
        const ZO: u8 = INFO_ZORDER;
        const CL: u8 = INFO_CLOSE;
        use Ac::*;
        match self {
            Move | Resize | Restore | Minimize | Maximize | Center | Center2 | MaximizeHV | SideSnap | ExtendSnap
            | ExtendTNEdge | MZone | XZone | Step | Roll | Zoom | Zoom2 => MR,
            MoveTNEdge => MV,
            AlwaysOnTop | Lower | Focus | RevealExe | NStacked | NStacked2 | PStacked | PStacked2 | AltTab | NPStacked
            | NPStacked2 => ZO,
            Menu | Close | Kill | Pause | Resume | StackList | StackList2 | AltTabList | AltTabFullList | ASOnOff
            | MoveOnOff => CL,
            Nothing | Borderless | MinAllOther | Mute | NLayout | PLayout | Shrt | NPLayout | Volume | Transparency
            | HScroll | OriClick => 0,
        }
    }
}

/// C `action_t`: kind plus two parameters (`Name_P1_P2`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Action {
    pub ac: Ac,
    /// First parameter: LEFT..TOGGLE for a letter, else a number (u8, wrapping like C).
    pub fl: u8,
    /// Second parameter (C strtoi, truncated to i16).
    pub wp: i16,
}

impl From<Ac> for Action {
    fn from(ac: Ac) -> Self {
        Action { ac, fl: 0, wp: 0 }
    }
}

impl Action {
    pub const NOTHING: Action = Action { ac: Ac::Nothing, fl: 0, wp: 0 };
    pub const MOVE: Action = Action { ac: Ac::Move, fl: 0, wp: 0 };
    pub const RESIZE: Action = Action { ac: Ac::Resize, fl: 0, wp: 0 };

    pub const fn new(ac: Ac, fl: u8, wp: i16) -> Self {
        Action { ac, fl, wp }
    }
    pub const fn is_nothing(self) -> bool {
        matches!(self.ac, Ac::Nothing)
    }
    /// Move or Resize: a drag the worker follows.
    pub const fn is_drag(self) -> bool {
        matches!(self.ac, Ac::Move | Ac::Resize)
    }
    /// Runs once on a click / key (C `ac > AC_RESIZE`).
    pub const fn is_click(self) -> bool {
        !matches!(self.ac, Ac::Nothing | Ac::Move | Ac::Resize)
    }
    pub const fn info(self) -> u8 {
        self.ac.info()
    }
    /// Only meaningful on the wheel; a button or key binding does nothing.
    pub const fn is_wheel_only(self) -> bool {
        matches!(self.ac, Ac::AltTab | Ac::Volume | Ac::HScroll | Ac::Zoom | Ac::Zoom2 | Ac::NPStacked | Ac::NPStacked2 | Ac::NPLayout)
    }
    /// `fl` as a direction (1..=4), for Focus, Step, MZone, ExtendTNEdge...
    pub const fn dir(self) -> Option<Dir> {
        match self.fl {
            LEFT => Some(Dir::Left),
            UP => Some(Dir::Up),
            RIGHT => Some(Dir::Right),
            DOWN => Some(Dir::Down),
            _ => None,
        }
    }

    /// MapActionW: `Name`, `Name_P1`, `Name_P1_P2`, optionally followed by
    /// `=value` (raw [KBShortcuts] lines). Unknown names give NOTHING.
    /// Fix over C: the whole name must match, so `AltTab` is not `AltTabList`.
    pub fn parse(s: &str) -> Action {
        let s = s.trim();
        let b = s.as_bytes();
        // ShrtX, X in '0'..='Z' (legacy form of Shrt_N); ':'..'@' map to 3..9 like C.
        if b.len() >= 5 && &b[..4] == b"Shrt" && (b'0'..=b'Z').contains(&b[4]) && (b.len() == 5 || b[5] == b'=') {
            let c = b[4];
            let num = if c <= b'9' { c - b'0' } else { c.wrapping_sub(b'A').wrapping_add(10) };
            return Action { ac: Ac::Shrt, fl: num.min(35), wp: 0 };
        }
        let end = s.find(['_', '=']).unwrap_or(s.len());
        let (base, rest) = s.split_at(end);
        if let Some(&(_, ac, fl)) = ZONE_ALIASES.iter().find(|(n, _, _)| *n == base) {
            return Action { ac, fl, wp: 0 };
        }
        let Some(i) = NAMES.iter().position(|n| *n == base) else { return Action::NOTHING };
        let mut a = Action { ac: ALL[i], fl: 0, wp: 0 };
        let Some(p) = rest.strip_prefix('_').filter(|p| !p.is_empty()) else { return a };
        let letter = match p.as_bytes()[0] {
            b'L' => LEFT,
            b'U' => UP,
            b'R' => RIGHT,
            b'D' => DOWN,
            b'S' => SET,
            b'T' => TOGGLE,
            _ => 0,
        };
        let p = if letter != 0 {
            a.fl = letter;
            &p[1..]
        } else {
            // C accumulates any character as a digit (no check), wrapping in a byte.
            let n = p.find(['_', '=']).unwrap_or(p.len());
            a.fl = p[..n].chars().fold(0u8, |acc, c| (u32::from(acc) * 10).wrapping_add((c as u32).wrapping_sub(48)) as u8);
            &p[n..]
        };
        if let Some(q) = p.strip_prefix('_').filter(|q| !q.is_empty()) {
            a.wp = strtoi(q) as i16;
        }
        a
    }

    /// `ac << 24 | fl << 16 | wp as u16` (C PACK_ACTION; wp masked, C sign-extended it).
    pub const fn pack(self) -> isize {
        ((self.ac as u32) << 24 | (self.fl as u32) << 16 | self.wp as u16 as u32) as isize
    }
    pub fn unpack(lp: isize) -> Option<Action> {
        let v = lp as u32;
        Some(Action { ac: Ac::from_index((v >> 24) as u8)?, fl: (v >> 16) as u8, wp: v as u16 as i16 })
    }
}

// ---------------------------------------------------------------- context and dispatch

/// What triggered the action.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Source {
    #[default]
    Mouse,
    Wheel,
    /// [KBShortcuts] hotkey or `-af`/`-ap`; `pointed`: target is the window
    /// under the cursor (UsePtWindow=1, `-ap`), else the foreground window.
    Keyboard { pointed: bool },
    /// Chosen from the action menu.
    Menu,
}

/// Everything an action needs besides the Action. Cheap to clone (one Arc).
#[derive(Clone, Debug)]
pub struct Ctx {
    /// Target window, already through `gate` (root window or MDI child).
    pub hwnd: Hwnd,
    /// Deepest window under the cursor (HScroll); NULL when not needed.
    pub child: Hwnd,
    /// Cursor point of the click, wheel event or hotkey (GetMessagePos).
    pub pt: Pt,
    /// Wheel delta (+-120 per notch, sign = direction); 0 for clicks, keys, menus.
    pub delta: i16,
    /// A Shiftkeys key is held (always false from the keyboard, C parity).
    pub shift: bool,
    /// A real Ctrl key is held (not AltGr's fake LCtrl; false from the keyboard).
    pub ctrl: bool,
    /// Trigger row (`buttons::ROW_*`) or `buttons::KEY_TRIGGER | vk`.
    pub button: usize,
    /// WM_NCHITTEST area when triggered on the title bar, else 0.
    pub hittest: i32,
    pub source: Source,
    pub conf: Arc<Config>,
}

impl Ctx {
    pub fn new(hwnd: Hwnd, pt: Pt, conf: Arc<Config>) -> Self {
        Ctx { hwnd, child: Hwnd::NULL, pt, delta: 0, shift: false, ctrl: false, button: 0, hittest: 0, source: Source::Mouse, conf }
    }
    /// Keyboard foreground mode: the cursor point says nothing about the target.
    pub fn ignore_pt(&self) -> bool {
        self.source == (Source::Keyboard { pointed: false })
    }
}

/// Runs action `a` on `ctx.hwnd` in the module and thread that own it.
/// Callable from any thread; never blocks (it only queues work). The caller
/// has already applied `gate` and decided block/pass. Nothing/Move/Resize are
/// drags (the hooks' business) and are ignored here.
pub fn dispatch(a: Action, ctx: Ctx) {
    use crate::{actions, app, hooks, inputseq, menus, wheel_act, winlist, worker, zone_move, zone_ui};
    match a.ac {
        Ac::Nothing | Ac::Move | Ac::Resize => {}
        // Main thread: they own menus / hook state. Queued, so never inside a hook callback.
        Ac::Menu => app::post(move || menus::action_menu(ctx)),
        Ac::OriClick => app::post(move || menus::ori_click(ctx)),
        Ac::ASOnOff => app::post(hooks::toggle_suspend),
        Ac::NLayout | Ac::PLayout => app::post(move || zone_ui::step_layout(&ctx.conf, a.ac == Ac::NLayout)),
        Ac::NPLayout => {
            if ctx.delta != 0 {
                app::post(move || zone_ui::step_layout(&ctx.conf, ctx.delta > 0));
            }
        }
        // Lists are built on the worker (WM_GETICON can wait on a hung app), shown on the main thread.
        Ac::StackList | Ac::StackList2 | Ac::AltTabList | Ac::AltTabFullList => winlist::track(a, ctx),
        Ac::MZone | Ac::XZone => worker::run(move || zone_move::run(a, &ctx)),
        Ac::SideSnap | Ac::ExtendSnap | Ac::ExtendTNEdge | Ac::MoveTNEdge => worker::run(move || worker::snap_corner(a, &ctx)),
        Ac::Shrt => worker::run(move || inputseq::play(&ctx.conf, a.fl)),
        // Wheel forms and the shared stacked-window cycling (C ActionAltTab).
        Ac::Mute | Ac::Transparency | Ac::AltTab | Ac::Volume | Ac::HScroll | Ac::Zoom | Ac::Zoom2 | Ac::NPStacked
        | Ac::NPStacked2 | Ac::NStacked | Ac::NStacked2 | Ac::PStacked | Ac::PStacked2 => worker::run(move || wheel_act::run(a, &ctx)),
        // Every other click/keyboard action (Roll/Lower/Maximize also read ctx.delta for their wheel forms).
        Ac::Restore | Ac::Minimize | Ac::Maximize | Ac::Center | Ac::Center2 | Ac::AlwaysOnTop | Ac::Close | Ac::Lower
        | Ac::Focus | Ac::Borderless | Ac::Kill | Ac::Pause | Ac::Resume | Ac::RevealExe | Ac::MaximizeHV | Ac::MinAllOther
        | Ac::MoveOnOff | Ac::Step | Ac::Roll => {
            worker::run(move || actions::run(a, &ctx))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_variants() {
        for (i, n) in NAMES.iter().enumerate() {
            assert_eq!(format!("{:?}", ALL[i]), *n);
            assert_eq!(ALL[i] as usize, i);
        }
        assert_eq!(Ac::OriClick as usize, 51);
        assert_eq!(Ac::from_index(52), None);
    }

    #[test]
    fn parse_names_and_params() {
        assert_eq!(Action::parse("Resize"), Action::RESIZE);
        assert_eq!(Action::parse(" Move "), Action::MOVE);
        assert_eq!(Action::parse("Menu").ac, Ac::Menu);
        assert_eq!(Action::parse("menu"), Action::NOTHING); // case-sensitive like C
        assert_eq!(Action::parse("Bogus"), Action::NOTHING);
        assert_eq!(Action::parse(""), Action::NOTHING);
        assert_eq!(Action::parse("Brightness"), Action::NOTHING);
        assert_eq!(Action::parse("Roll_U"), Action::new(Ac::Roll, UP, 0));
        assert_eq!(Action::parse("Roll_Up"), Action::new(Ac::Roll, UP, 0));
        assert_eq!(Action::parse("Transparency_S_128"), Action::new(Ac::Transparency, SET, 128));
        assert_eq!(Action::parse("Transparency_D_-32"), Action::new(Ac::Transparency, DOWN, -32));
        assert_eq!(Action::parse("Step_L_10"), Action::new(Ac::Step, LEFT, 10));
        assert_eq!(Action::parse("Focus_D").dir(), Some(Dir::Down));
        assert_eq!(Action::parse("Lower_x").ac, Ac::Lower); // ignored params, as in C
        assert_eq!(Action::parse("Shrt_12").fl, 12);
        assert_eq!(Action::parse("MZone_3"), Action::new(Ac::MZone, 3, 0));
        // Exact names: no AltTab -> AltTabList prefix match (C bug).
        assert_eq!(Action::parse("AltTab").ac, Ac::AltTab);
        assert_eq!(Action::parse("AltTab_x").ac, Ac::AltTab);
        assert_eq!(Action::parse("Center2").ac, Ac::Center2);
        assert_eq!(Action::parse("OriClick"), Action::NOTHING);
        // Trailing underscore alone: no parameter.
        assert_eq!(Action::parse("Roll_"), Action::new(Ac::Roll, 0, 0));
        // Number parameter wraps in a byte, unchecked chars like C.
        assert_eq!(Action::parse("Shrt_300").fl, 44);
        assert_eq!(Action::parse("Step_U_99999").wp, 99999i32 as i16);
    }

    #[test]
    fn parse_kb_lines_and_aliases() {
        assert_eq!(Action::parse("Step_L_10=1234"), Action::new(Ac::Step, LEFT, 10));
        assert_eq!(Action::parse("Maximize=883"), Action::from(Ac::Maximize));
        assert_eq!(Action::parse("UsePtWindow=1"), Action::NOTHING);
        assert_eq!(Action::parse("Shrt3"), Action::new(Ac::Shrt, 3, 0));
        assert_eq!(Action::parse("ShrtZ=600"), Action::new(Ac::Shrt, 35, 0));
        assert_eq!(Action::parse("Shrt:"), Action::new(Ac::Shrt, 3, 0));
        assert_eq!(Action::parse("ShrtA"), Action::new(Ac::Shrt, 10, 0));
        assert_eq!(Action::parse("Shrtz"), Action::NOTHING);
        assert_eq!(Action::parse("MLZone"), Action::new(Ac::MZone, LEFT, 0));
        assert_eq!(Action::parse("XBZone"), Action::new(Ac::XZone, DOWN, 0));
    }

    #[test]
    fn pack_roundtrip_masks_wp() {
        for a in [Action::new(Ac::Step, LEFT, -10), Action::new(Ac::NPStacked2, 255, i16::MIN), Action::MOVE] {
            assert_eq!(Action::unpack(a.pack()), Some(a));
        }
        let p = Action::new(Ac::Step, DOWN, -1).pack();
        assert_eq!(p >> 24, Ac::Step as isize); // sign of wp does not leak into ac
        assert_eq!(Action::unpack(200 << 24), None);
    }

    #[test]
    fn info_and_kinds() {
        assert_eq!(Ac::MoveTNEdge.info(), INFO_MOVE);
        assert_eq!(Ac::Center.info(), INFO_MOVE | INFO_RESIZE);
        assert_eq!(Ac::Lower.info(), INFO_ZORDER);
        assert_eq!(Ac::Kill.info(), INFO_CLOSE);
        assert_eq!(Ac::Volume.info(), 0);
        assert!(Action::MOVE.is_drag() && !Action::MOVE.is_click());
        assert!(Action::from(Ac::Restore).is_click());
        assert!(!Action::NOTHING.is_click());
        assert!(Action::from(Ac::Zoom).is_wheel_only());
    }
}
