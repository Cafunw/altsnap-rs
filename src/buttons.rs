//! Mouse button / wheel / title-bar action slots ([Input] `LMB`, `LMBB`,
//! `ScrollT`, `MoveUp`...), the other S3 input settings, and the pure rules
//! of the input hooks (event decoding, title-bar areas, key counting).
#![forbid(unsafe_code)]

use crate::action::{Ac, Action};
use crate::blacklist::Blacklist;
use crate::config::Ini;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_XBUTTONDOWN, WM_XBUTTONUP,
};

pub const NROWS: usize = 27;
pub const ROW_SCROLL: usize = 20; // 21 ScrollUp, 22 HScroll, 23 HScrollUp
pub const ROW_GRAB: usize = 24;
pub const ROW_MOVEUP: usize = 25;
pub const ROW_RESIZEUP: usize = 26;
/// `Ctx::button` / `action_button` for a keyboard trigger: `KEY_TRIGGER | vk`.
pub const KEY_TRIGGER: usize = 0x100;

pub const ROW_NAMES: [&str; NROWS] = [
    "LMB", "RMB", "MMB", "MB4", "MB5", "MB6", "MB7", "MB8", "MB9", "MB10", "MB11", "MB12", "MB13", "MB14", "MB15", "MB16", "MB17",
    "MB18", "MB19", "MB20", "Scroll", "ScrollUp", "HScroll", "HScrollUp", "GrabWithAlt", "MoveUp", "ResizeUp",
];
/// Slot suffixes: plain, ModKey (B), title bar (T, TB), while Moving (M, MB), while Resizing (R, RB).
pub const SUFFIX: [&str; 8] = ["", "B", "T", "TB", "M", "MB", "R", "RB"];

/// Shipped AltSnap.dni values of the action keys that are not Nothing.
pub fn dni_default(key: &str) -> &'static str {
    match key {
        "LMB" => "Move",
        "RMB" => "Resize",
        "MMB" => "Menu",
        "MMBB" => "AltTabList",
        "MMBT" => "Lower",
        "LMBR" => "SideSnap",
        "MMBR" => "ExtendTNEdge",
        "ScrollB" => "Volume",
        "ScrollT" => "Roll",
        "ScrollM" => "NPStacked2",
        "ScrollR" => "Zoom",
        _ => "Nothing",
    }
}

/// Every action slot: `rows[row][slot]`, row per `ROW_NAMES`, slot per `SUFFIX`.
#[derive(Clone, Debug, Default)]
pub struct ButtonActions {
    rows: [[Action; 8]; NROWS],
}

impl ButtonActions {
    pub fn load(ini: &Ini) -> Self {
        let mut rows = [[Action::NOTHING; 8]; NROWS];
        let mut key = String::with_capacity(16);
        for (row, name) in ROW_NAMES.iter().enumerate() {
            for (slot, suf) in SUFFIX.iter().enumerate() {
                key.clear();
                key.push_str(name);
                key.push_str(suf);
                rows[row][slot] = ini.action("Input", &key, dni_default(&key));
            }
        }
        // An unset ScrollUp / HScrollUp slot uses the Scroll / HScroll one (hooks.c:6535).
        for up in [ROW_SCROLL + 1, ROW_SCROLL + 3] {
            let down = rows[up - 1];
            for (a, d) in rows[up].iter_mut().zip(down) {
                if a.is_nothing() {
                    *a = d;
                }
            }
        }
        ButtonActions { rows }
    }
    /// Out of range (e.g. a `KEY_TRIGGER` button) gives Nothing.
    pub fn get(&self, row: usize, slot: usize) -> Action {
        self.rows.get(row).and_then(|r| r.get(slot)).copied().unwrap_or_default()
    }
    /// Primary action of a button / wheel row (`modk`: a ModKey is held).
    pub fn normal(&self, row: usize, modk: bool) -> Action {
        self.get(row, usize::from(modk))
    }
    /// Title-bar action (T / TB).
    pub fn title(&self, row: usize, modk: bool) -> Action {
        self.get(row, 2 + usize::from(modk))
    }
    /// Combo action of `button` during a `drag` (M / MB, R / RB); also the
    /// double-click action of a Move / Resize button.
    pub fn while_dragging(&self, button: usize, drag: Action, modk: bool) -> Action {
        match drag.ac {
            Ac::Move => self.get(button, 4 + usize::from(modk)),
            Ac::Resize => self.get(button, 6 + usize::from(modk)),
            _ => Action::NOTHING,
        }
    }
    /// GrabWithAlt / GrabWithAltB.
    pub fn grab(&self, modk: bool) -> Action {
        self.get(ROW_GRAB, usize::from(modk))
    }
    /// Hotkey release ends the running action (C HotkeyUp: a GrabWithAlt slot
    /// is set and one of them is Nothing, Move or Resize).
    pub fn grab_finishes_on_release(&self) -> bool {
        let (g0, g1) = (self.grab(false), self.grab(true));
        let mouvement = |a: Action| matches!(a.ac, Ac::Nothing | Ac::Move | Ac::Resize);
        (!g0.is_nothing() || !g1.is_nothing()) && (mouvement(g0) || mouvement(g1))
    }
    /// MoveUp / ResizeUp (+B, T, TB): action of a Move / Resize click released without a drag.
    pub fn up_action(&self, drag: Action, modk: bool, in_title: bool) -> Action {
        let row = match drag.ac {
            Ac::Move => ROW_MOVEUP,
            Ac::Resize => ROW_RESIZEUP,
            _ => return Action::NOTHING,
        };
        self.get(row, usize::from(modk) + 2 * usize::from(in_title))
    }
    /// A title-bar slot of a button or wheel row is set.
    pub fn any_title(&self) -> bool {
        self.rows[..ROW_GRAB].iter().any(|r| !r[2].is_nothing() || !r[3].is_nothing())
    }
}

/// [Input]/[General]/[Advanced]/[Blacklist] keys only the hooks read.
#[derive(Clone, Debug, Default)]
pub struct InputConf {
    pub actions: ButtonActions,
    /// Bit 0: title-bar actions without the hotkey; bit 1: with it.
    pub ttb_actions: u8,
    /// Two different hotkeys must be held.
    pub key_combo: bool,
    /// Bit 0 on: suspended while Scroll Lock is off (bit 1 clear) / on (bit 1 set).
    pub scroll_lock_state: u8,
    pub long_click_move: bool,
    /// Button codes (row + 2) that act as a hotkey.
    pub hotclicks: Vec<u8>,
    /// Keys that act as MB6, MB7... in list order.
    pub xxbuttons: Vec<u8>,
    pub esc_keys: Vec<u8>,
    /// Bit 0: Move + Resize button maximizes; bit 1: Alt+click restores a maximized window at once.
    pub mm_maximize: u8,
    pub piercing_click: bool,
    pub drag_sends_alt_ctrl: bool,
    pub max_keys_num: u8,
    pub ablock_hotclick: bool,
    /// Rows (`bl_bit`) for which caption buttons / the top border are not title bar.
    pub bl_cap_buttons: u32,
    pub bl_upper_border: u32,
    /// ms; 0 = the double-click time.
    pub long_click_delay: u32,
    pub nchittest: Blacklist,
    pub mmblower: Blacklist,
    /// The mouse hook stays installed (title-bar actions without hotkey, hotclicks, long click).
    pub keep_mousehook: bool,
}

impl InputConf {
    pub fn load(ini: &Ini) -> Self {
        let actions = ButtonActions::load(ini);
        let ttb_actions = ini.byte("Input", "TTBActions", 0);
        let hotclicks = ini.keys("Input", "Hotclicks", "");
        let long_click_move = ini.flag("Input", "LongClickMove", false);
        InputConf {
            keep_mousehook: (ttb_actions & 1 != 0 && actions.any_title()) || !hotclicks.is_empty() || long_click_move,
            actions,
            ttb_actions,
            key_combo: ini.flag("Input", "KeyCombo", false),
            scroll_lock_state: ini.byte("Input", "ScrollLockState", 0),
            long_click_move,
            hotclicks,
            xxbuttons: ini.keys("Input", "XXButtons", ""),
            esc_keys: ini.keys("Input", "ESCKeys", "1B"),
            mm_maximize: ini.byte("General", "MMMaximize", 1),
            piercing_click: ini.flag("Advanced", "PiercingClick", false),
            drag_sends_alt_ctrl: ini.flag("Advanced", "DragSendsAltCtrl", false),
            max_keys_num: ini.byte("Advanced", "MaxKeysNum", 0),
            ablock_hotclick: ini.flag("Advanced", "AblockHotclick", false),
            bl_cap_buttons: ini.num("Advanced", "BLCapButtons", 3) as u32,
            bl_upper_border: ini.num("Advanced", "BLUpperBorder", 3) as u32,
            long_click_delay: ini.num("Advanced", "LongClickMoveDelay", 0).max(0) as u32,
            nchittest: ini.list("Blacklist", "NCHittest", "*|ApplicationFrameWindow"),
            mmblower: ini.list("Blacklist", "MMBLower", "*|CASCADIA_HOSTING_WINDOW_CLASS,*|MozillaDialogClass"),
        }
    }
}

// ------------------------------------------------------------ pure hook rules

/// Row and down/up of a button or wheel message (wheels only go down).
/// X buttons: hi 1 MB4, 2 MB5, 3..=17 the XXButtons keys (MB6..MB20).
pub fn decode(msg: u32, hi: u16) -> Option<(usize, bool)> {
    Some(match msg {
        WM_LBUTTONDOWN => (0, true),
        WM_LBUTTONUP => (0, false),
        WM_RBUTTONDOWN => (1, true),
        WM_RBUTTONUP => (1, false),
        WM_MBUTTONDOWN => (2, true),
        WM_MBUTTONUP => (2, false),
        WM_XBUTTONDOWN | WM_XBUTTONUP if (1..=17).contains(&hi) => (2 + usize::from(hi), msg == WM_XBUTTONDOWN),
        WM_MOUSEWHEEL => (ROW_SCROLL + usize::from(hi as i16 > 0), true),
        WM_MOUSEHWHEEL => (ROW_SCROLL + 2 + usize::from(hi as i16 > 0), true),
        _ => return None,
    })
}

pub const fn is_wheel_row(row: usize) -> bool {
    ROW_SCROLL <= row && row < ROW_GRAB
}

/// Bit of a row in BLCapButtons / BLUpperBorder, as the dni documents it
/// (vertical wheel 2^20, horizontal 2^21).
pub const fn bl_bit(row: usize) -> u32 {
    match row {
        0..=19 => 1 << row,
        20 | 21 => 1 << 20,
        22 | 23 => 1 << 21,
        _ => 0,
    }
}

/// Row (MB6 = 5 ...) of an XXButtons key.
pub fn xx_row(vk: u8, list: &[u8]) -> Option<usize> {
    list.iter().take(15).position(|&k| k == vk).map(|i| 5 + i)
}

/// Letters always disarm the hotkey (Alt+letter menu accelerators).
pub fn is_killkey(vk: u8, list: &[u8]) -> bool {
    vk.is_ascii_uppercase() || list.contains(&vk)
}

/// TotNumberOfKeysDown: keys down in a GetKeyboardState snapshot, without
/// mouse buttons, generic Shift/Ctrl/Alt and unassigned codes.
pub fn count_keys(ks: &[u8; 256]) -> u8 {
    let skip = |i: usize| matches!(i, 0x3A..=0x40 | 0x5E | 0x88..=0x8F | 0x97..=0x9F | 0xB8..=0xB9 | 0xC1..=0xDA | 0xE0 | 0xE8);
    (0x13..0xFF).filter(|&i| !skip(i) && ks[i] & 0x80 != 0).count() as u8
}

/// ScrollLockState: bit 0 enables, bit 1 says which Scroll Lock state suspends.
pub const fn scroll_lock_suspends(cfg: u8, scroll_on: bool) -> bool {
    cfg & 1 != 0 && scroll_on == (cfg & 2 != 0)
}

// WM_NCHITTEST areas.
pub const HTTRANSPARENT: i32 = -1;
pub const HTCAPTION: i32 = 2;
pub const HTSYSMENU: i32 = 3;
pub const HTHSCROLL: i32 = 6;
pub const HTVSCROLL: i32 = 7;
pub const HTMINBUTTON: i32 = 8;
pub const HTMAXBUTTON: i32 = 9;
pub const HTTOP: i32 = 12;
pub const HTTOPRIGHT: i32 = 14;
pub const HTCLOSE: i32 = 20;
pub const HTHELP: i32 = 21;

const fn is_cap_button(a: i32) -> bool {
    matches!(a, HTMINBUTTON | HTMAXBUTTON | HTCLOSE | HTHELP)
}
pub const fn is_any_cap(a: i32) -> bool {
    a == HTCAPTION || a == HTSYSMENU || is_cap_button(a)
}
pub const fn is_top_rz(a: i32) -> bool {
    HTTOP <= a && a <= HTTOPRIGHT
}
/// Areas where a long click is the app's (caption buttons, scroll bars, system menu).
pub const fn is_long_clickable(a: i32) -> bool {
    is_cap_button(a) || matches!(a, HTHSCROLL | HTVSCROLL | HTSYSMENU)
}
/// InTitlebar: the caption, plus caption buttons / the top border for rows
/// not listed in BLCapButtons / BLUpperBorder.
pub const fn titlebar_accepts(area: i32, row: usize, bl_cap: u32, bl_up: u32) -> bool {
    area == HTCAPTION || (bl_cap & bl_bit(row) == 0 && is_any_cap(area)) || (bl_up & bl_bit(row) == 0 && is_top_rz(area))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(t: &str) -> ButtonActions {
        ButtonActions::load(&Ini::from_text(t))
    }

    #[test]
    fn slots_and_fallback() {
        let b = load("[Input]\nMMB=Nothing\nScroll=Volume\nHScrollUp=Zoom\nScrollUp=Move\nScrollUpT=Nothing\n");
        assert_eq!(b.normal(0, false), Action::MOVE);
        assert!(b.normal(2, false).is_nothing());
        assert_eq!(b.get(2, 1).ac, Ac::AltTabList); // MMBB dni default
        assert_eq!(b.normal(ROW_SCROLL + 1, false), Action::MOVE); // explicit ScrollUp kept
        assert_eq!(b.normal(ROW_SCROLL + 3, false).ac, Ac::Zoom);
        assert_eq!(b.get(ROW_SCROLL + 1, 2).ac, Ac::Roll); // ScrollUpT <- ScrollT
        assert_eq!(b.normal(ROW_SCROLL + 2, true).ac, Ac::Nothing);
        assert!(b.get(99, 0).is_nothing());
    }

    #[test]
    fn slot_selection() {
        let b = load("[Input]\nLMBB=Resize\nMMBTB=Close\nRMBM=Minimize\nRMBMB=Center\nRMBRB=Kill\nGrabWithAltB=Move\nResizeUpTB=Lower\nMoveUp=Close\n");
        assert_eq!(b.normal(0, true), Action::RESIZE);
        assert_eq!(b.title(2, false).ac, Ac::Lower);
        assert_eq!(b.title(2, true).ac, Ac::Close);
        assert_eq!(b.while_dragging(1, Action::MOVE, false).ac, Ac::Minimize);
        assert_eq!(b.while_dragging(1, Action::MOVE, true).ac, Ac::Center);
        assert_eq!(b.while_dragging(0, Action::RESIZE, false).ac, Ac::SideSnap);
        assert_eq!(b.while_dragging(1, Action::RESIZE, true).ac, Ac::Kill);
        assert!(b.while_dragging(1, Action::NOTHING, false).is_nothing());
        assert!(b.while_dragging(KEY_TRIGGER | 0xA4, Action::MOVE, false).is_nothing());
        assert_eq!(b.grab(true), Action::MOVE);
        assert!(b.grab(false).is_nothing());
        assert_eq!(b.up_action(Action::RESIZE, true, true).ac, Ac::Lower);
        assert_eq!(b.up_action(Action::MOVE, false, false).ac, Ac::Close);
        assert!(b.up_action(Action::MOVE, false, true).is_nothing());
        assert!(b.any_title());
    }

    #[test]
    fn grab_release_rule() {
        let g = |a: &str, b: &str| load(&format!("[Input]\nGrabWithAlt={a}\nGrabWithAltB={b}\n")).grab_finishes_on_release();
        assert!(g("Move", "Nothing"));
        assert!(g("Minimize", "Nothing")); // C quirk: Nothing counts as a movement
        assert!(!g("Minimize", "Close"));
        assert!(!g("Nothing", "Nothing"));
    }

    #[test]
    fn input_conf_defaults() {
        let c = InputConf::load(&Ini::default());
        assert_eq!((c.ttb_actions, c.mm_maximize, c.bl_cap_buttons, c.bl_upper_border), (0, 1, 3, 3));
        assert_eq!(c.esc_keys, vec![0x1B]);
        assert!(c.hotclicks.is_empty() && !c.keep_mousehook);
        assert!(c.mmblower.matches("x.exe", "t", "CASCADIA_HOSTING_WINDOW_CLASS"));
        let c = InputConf::load(&Ini::from_text("[Input]\nTTBActions=1\nESCKeys=\n[Advanced]\nBLCapButtons=-1\n"));
        assert!(c.keep_mousehook && c.esc_keys.is_empty());
        assert_eq!(c.bl_cap_buttons, u32::MAX);
        assert!(InputConf::load(&Ini::from_text("[Input]\nHotclicks=05\n")).keep_mousehook);
        assert!(!InputConf::load(&Ini::from_text("[Input]\nTTBActions=2\n")).keep_mousehook);
        // The shipped template says the same as the built-in defaults.
        let t = InputConf::load(&Ini::from_text(crate::config::TEMPLATE));
        let d = InputConf::load(&Ini::default());
        let key = |c: &InputConf| {
            (c.ttb_actions, c.key_combo, c.scroll_lock_state, c.long_click_move, c.hotclicks.clone(), c.xxbuttons.clone(), c.esc_keys.clone())
        };
        assert_eq!(key(&t), key(&d));
        let adv = |c: &InputConf| {
            (c.mm_maximize, c.piercing_click, c.drag_sends_alt_ctrl, c.max_keys_num, c.ablock_hotclick, c.bl_cap_buttons, c.bl_upper_border, c.long_click_delay, c.keep_mousehook)
        };
        assert_eq!(adv(&t), adv(&d));
        assert_eq!(t.actions.grab(false), d.actions.grab(false));
    }

    #[test]
    fn decoding() {
        assert_eq!(decode(WM_XBUTTONDOWN, 1), Some((3, true)));
        assert_eq!(decode(WM_XBUTTONUP, 2), Some((4, false)));
        assert_eq!(decode(WM_XBUTTONDOWN, 3), Some((5, true)));
        assert_eq!(decode(WM_XBUTTONDOWN, 0), None);
        assert_eq!(decode(WM_XBUTTONDOWN, 18), None);
        assert_eq!(decode(WM_MOUSEWHEEL, 120), Some((21, true)));
        assert_eq!(decode(WM_MOUSEWHEEL, 0xFF88), Some((20, true)));
        assert_eq!(decode(WM_MOUSEHWHEEL, 120), Some((23, true)));
        assert_eq!(decode(WM_MOUSEHWHEEL, 0xFF88), Some((22, true)));
        assert_eq!(decode(WM_LBUTTONUP, 0), Some((0, false)));
        assert!(is_wheel_row(20) && is_wheel_row(23) && !is_wheel_row(19) && !is_wheel_row(24));
    }

    #[test]
    fn small_rules() {
        assert_eq!((bl_bit(0), bl_bit(4), bl_bit(19)), (1, 16, 1 << 19));
        assert_eq!((bl_bit(20), bl_bit(21), bl_bit(22), bl_bit(23)), (1 << 20, 1 << 20, 1 << 21, 1 << 21));
        let xx: Vec<u8> = (0x7C..0x7C + 16).collect();
        assert_eq!((xx_row(0x7C, &xx), xx_row(0x7C + 14, &xx), xx_row(0x7C + 15, &xx), xx_row(1, &xx)), (Some(5), Some(19), None, None));
        assert!(is_killkey(b'A', &[]) && is_killkey(b'Z', &[]) && is_killkey(0x09, &[0x09, 0x2E]));
        assert!(!is_killkey(0x70, &[0x09, 0x2E]) && !is_killkey(0x09, &[]));
        let mut ks = [0u8; 256];
        ks[0xA4] = 0x80;
        assert_eq!(count_keys(&ks), 1);
        let mut ks = [0u8; 256];
        for i in [0x01, 0x12, 0x3A, 0x5E, 0x88, 0xC1, 0xE0, 0xE8, 0xFF] {
            ks[i] = 0x81;
        }
        assert_eq!(count_keys(&ks), 0);
        ks[0x13] = 0x80;
        ks[0xFE] = 0x80;
        assert_eq!(count_keys(&ks), 2);
        assert!(!scroll_lock_suspends(0, false) && !scroll_lock_suspends(2, true));
        assert!(scroll_lock_suspends(1, false) && !scroll_lock_suspends(1, true));
        assert!(scroll_lock_suspends(3, true) && !scroll_lock_suspends(3, false));
    }

    #[test]
    fn title_areas() {
        assert!([2, 3, 8, 9, 20, 21].iter().all(|&a| is_any_cap(a)) && !is_any_cap(1));
        assert!(is_top_rz(12) && is_top_rz(14) && !is_top_rz(15));
        assert!([3, 6, 7, 8, 9, 20, 21].iter().all(|&a| is_long_clickable(a)) && !is_long_clickable(2));
        assert!(titlebar_accepts(HTCAPTION, 0, 3, 3));
        assert!(!titlebar_accepts(HTCLOSE, 0, 3, 3));
        assert!(titlebar_accepts(HTCLOSE, 2, 3, 3));
        assert!(titlebar_accepts(HTTOP, 2, 3, 3));
        assert!(!titlebar_accepts(HTTOP, 0, 3, 3));
        assert!(!titlebar_accepts(1, 2, 0, 0));
        assert!(!titlebar_accepts(HTCLOSE, 2, u32::MAX, 0));
    }
}
