//! [KBShortcuts] global hotkeys (RegisterHotKey on the app window, C
//! registerAllHotkeys hooks.c:6597), WM_HOTKEY and WM_AS_ACTION (`-af` /
//! `-ap`) handling (C HooksWinPorc hooks.c:6184). Main thread.
#![forbid(unsafe_code)]

use crate::action::{dispatch, Ac, Action, Ctx, Source};
use crate::app::WM_AS_ACTION;
use crate::buttons::KEY_TRIGGER;
use crate::config::{strtoi, Config, Ini};
use crate::inputseq::{self, Seq};
use crate::win::{self, hk, Hwnd};
use std::cell::RefCell;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_HOTKEY;

/// [KBShortcuts] UsePtWindow and the `Action[_P1[_P2]]=N` lines
/// (`ini.lines("KBShortcuts")`, duplicates kept); [Input] Shrt0..ShrtZ.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KbConf {
    /// Shortcuts act on the window under the cursor, not the foreground one.
    pub use_pt_window: bool,
    /// (action, MOD_* bits, vk) of every usable binding, in file order.
    pub bindings: Vec<(Action, u8, u8)>,
    /// Shrt sequences by index; trailing undefined ones are absent, empty = undefined.
    pub shrt: Vec<Seq>,
}

impl KbConf {
    pub fn load(ini: &Ini) -> Self {
        KbConf {
            use_pt_window: ini.flag("KBShortcuts", "UsePtWindow", false),
            bindings: parse_kb(ini.lines("KBShortcuts")),
            shrt: inputseq::load(ini),
        }
    }
}

/// `Name[_P1[_P2]]=N`, N = vk + 256 Alt + 512 Ctrl + 1024 Shift + 2048 Win.
/// Unknown names (UsePtWindow too), lines without `=`, and N without a key
/// or without a modifier are skipped: plain keys are never grabbed.
fn parse_kb(lines: &[String]) -> Vec<(Action, u8, u8)> {
    lines
        .iter()
        .filter_map(|l| {
            let a = Action::parse(l);
            let (_, v) = l.split_once('=')?;
            let hk = strtoi(v) as u16; // C: WORD HK = strtoi(..)
            let (vk, mods) = (hk as u8, (hk >> 8) as u8);
            (!a.is_nothing() && vk != 0 && mods != 0).then_some((a, mods, vk))
        })
        .collect()
}

/// Hotkey ids are 0xC001 + registration index, like C.
const ID0: usize = 0xC001;
/// C KBShortcutsList size: at most 64 hotkeys register.
const MAX: usize = 64;

thread_local! {
    /// Action of each registered hotkey, index = id - ID0. Main thread.
    static REG: RefCell<Vec<Action>> = const { RefCell::new(Vec::new()) };
}

/// Registers bindings with `register(id, mods, vk)` until MAX succeed; a
/// failing one (combination taken) uses no id. Returns the registered actions.
fn register_all(bindings: &[(Action, u8, u8)], mut register: impl FnMut(i32, u8, u8) -> bool) -> Vec<Action> {
    let mut reg = Vec::new();
    for &(a, mods, vk) in bindings {
        if reg.len() == MAX {
            break;
        }
        if register((ID0 + reg.len()) as i32, mods, vk) {
            reg.push(a);
        }
    }
    reg
}

/// Index into REG of a WM_HOTKEY id; system ids (IDHOT_*) and stale ids give None.
fn hotkey_index(wp: usize, registered: usize) -> Option<usize> {
    wp.checked_sub(ID0).filter(|&i| i < registered)
}

/// Registers every binding (S3's hooks::enable calls it). Main thread.
pub fn enable(app: Hwnd, c: &Config) {
    disable(app); // RegisterHotKey keeps duplicate (hwnd, id) pairs: always clear first
    if app.is_null() {
        return; // a NULL owner would make thread hotkeys nobody handles
    }
    let reg = register_all(&c.kb.bindings, |id, mods, vk| hk::register_hotkey(app, id, mods.into(), vk.into()));
    REG.set(reg);
}

/// Unregisters them (hooks::disable). Main thread.
pub fn disable(app: Hwnd) {
    let reg = REG.take();
    for i in 0..reg.len() {
        hk::unregister_hotkey(app, (ID0 + i) as i32);
    }
}

/// WM_HOTKEY and WM_AS_ACTION: target pick, `gate::allowed`, `action::dispatch`
/// with `Source::Keyboard`. Main thread.
pub fn on_message(_h: Hwnd, msg: u32, wp: usize, lp: isize) -> Option<isize> {
    match msg {
        WM_HOTKEY => {
            let a = REG.with_borrow(|r| hotkey_index(wp, r.len()).map(|i| r[i]))?;
            let c = crate::hooks::conf();
            // lp: LOWORD modifiers, HIWORD vk.
            run(a, c.kb.use_pt_window, KEY_TRIGGER | ((lp as usize >> 16) & 0xFF), c);
            Some(0)
        }
        WM_AS_ACTION => {
            // Disabled from the tray: `-a` is ignored like the shortcuts (C unloads its hooks window proc).
            if let Some(a) = Action::unpack(lp).filter(|_| crate::hooks::is_enabled()) {
                run(a, wp == 1, KEY_TRIGGER, crate::hooks::conf());
            }
            Some(0)
        }
        _ => None,
    }
}

/// Runs a shortcut action on the foreground window, or on the one under the
/// cursor when `pointed` (C HooksWinPorc WM_HOTKEY branch).
fn run(a: Action, pointed: bool, button: usize, c: std::sync::Arc<Config>) {
    let pt = win::message_pos(); // before anything that could touch the message queue
    mask_alt_win(&c); // the hotkey swallowed its key whatever it is bound to
    // Drags, wheel-only actions and the menu-only OriClick do nothing from a key (C: no SClickActions case).
    if !a.is_click() || a.is_wheel_only() || a.ac == Ac::OriClick {
        return;
    }
    crate::menus::close_menus(); // C KillAltSnapMenu
    let h = match a.ac {
        // C "noinitactions": no gate; Kill/Pause/Resume take the raw window (child under the cursor).
        Ac::ASOnOff => Hwnd::NULL,
        Ac::Kill | Ac::Pause | Ac::Resume => {
            let h = if pointed { win::window_from_point(pt) } else { win::foreground() };
            // Never ourselves: with the tray menu open the hidden app window is the foreground.
            if !win::is_window(h) || win::window_pid(h) == win::current_pid() {
                return;
            }
            h
        }
        // Pointed: the window under the cursor (MDI child when MDI applies), like the mouse path and C MDIorNOT.
        // A frozen window (or its ghost, which reads as hung too) takes the actions the mouse path allows on it.
        _ if pointed => match crate::gate::target_for(pt, &c, 0, false, crate::gate::hung_ok(a.ac)) {
            Some(t) => t.hwnd,
            None => return,
        },
        _ => match crate::gate::allowed(win::foreground(), &c, crate::gate::hung_ok(a.ac)) {
            Some(t) => t.hwnd,
            None => return,
        },
    };
    let mut ctx = Ctx::new(h, pt, c); // shift = ctrl = false, hittest 0 (C resets them)
    ctx.button = button;
    ctx.source = Source::Keyboard { pointed };
    dispatch(a, ctx);
}

/// The hotkey's key-down never reaches the active app, which then sees a lone
/// Alt (focuses its menu bar on release) or a lone Win (opens Start): tap
/// EndSendKey while either is held. Not in C (its dni asks Shrt users for FF.2).
fn mask_alt_win(c: &Config) {
    const VK_MENU: u8 = 0x12;
    const VK_LWIN: u8 = 0x5B;
    const VK_RWIN: u8 = 0x5C;
    if c.end_send_key != 0 && [VK_MENU, VK_LWIN, VK_RWIN].into_iter().any(win::async_key_down) {
        win::send_key_tap(c.end_send_key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parse_kb_rules() {
        let b = parse_kb(&lines(&[
            "UsePtWindow=1",
            "Maximize=883",
            "Kill=0",
            "Menu=18",
            "Lower=2048",
            "Foo=883",
            "noequals",
            "Maximize=2644",
            "Step_L_20=2597 ; Ctrl+Win+Left",
            "Shrt3=-1",
        ]));
        assert_eq!(
            b,
            [
                (Action::from(Ac::Maximize), 3, 0x73),
                (Action::from(Ac::Maximize), 10, 0x54),
                (Action::new(Ac::Step, crate::action::LEFT, 20), 10, 0x25),
                (Action::new(Ac::Shrt, 3, 0), 0xFF, 0xFF), // -1 wraps like C's WORD; RegisterHotKey rejects it
            ]
        );
    }

    #[test]
    fn registration_ids_and_cap() {
        let a = Action::from(Ac::Close);
        let bindings = vec![(a, 2, 0x41); 140];
        let mut ids = Vec::new();
        // Every second attempt fails: failures use no id, 64 succeed.
        let reg = register_all(&bindings, |id, _, _| {
            ids.push(id);
            ids.len() % 2 == 0
        });
        assert_eq!(reg.len(), MAX);
        assert_eq!(ids.len(), 128);
        assert_eq!((ids[0], ids[1], ids[2], ids[127]), (0xC001, 0xC001, 0xC002, 0xC001 + 63));
        assert!(register_all(&bindings[..3], |_, _, _| false).is_empty());
    }

    #[test]
    fn hotkey_ids() {
        assert_eq!(hotkey_index(0xC001, 2), Some(0));
        assert_eq!(hotkey_index(0xC002, 2), Some(1));
        assert_eq!(hotkey_index(0xC003, 2), None);
        assert_eq!(hotkey_index(0xC000, 2), None);
        assert_eq!(hotkey_index(usize::MAX - 1, 2), None); // IDHOT_SNAPDESKTOP
        assert_eq!(hotkey_index(6, 2), None);
    }

    #[test]
    fn template_and_dni_defaults() {
        let t = KbConf::load(&Ini::from_text(crate::config::TEMPLATE));
        assert_eq!(t, KbConf::default());
        let c = KbConf::load(&Ini::from_text("[KBShortcuts]\nusePtWindow = 1\nMaximize=883\n[Input]\nShrt1=FF.2 12.u\n"));
        assert!(c.use_pt_window);
        assert_eq!(c.bindings.len(), 1);
        assert_eq!(c.shrt.len(), 2);
    }
}
