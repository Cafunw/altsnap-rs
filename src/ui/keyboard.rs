//! Keyboard page (config.c KeyboardPageDialogProc): GrabWithAlt, ModKey,
//! hotkeys, and the [KBShortcuts] editor with its pick-keys cover.
#![forbid(unsafe_code)]

use super::ids::*;
use super::sheet::{self, opt, Acts, Kind::*, Opt};
use crate::config::strtoi;
use crate::lang::{self, Sid};
use crate::win::ui::{self as wui, Dlg, DlgMsg};
use crate::win::{self, Hwnd};
use std::cell::Cell;
use windows_sys::Win32::UI::Controls::{PSN_APPLY, PSN_SETACTIVE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    VK_APPS, VK_CONTROL, VK_DELETE, VK_DIVIDE, VK_DOWN, VK_INSERT, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_NUMLOCK, VK_PRIOR,
    VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BN_CLICKED, CBN_EDITCHANGE, CBN_SELCHANGE, DLGC_WANTALLKEYS, EN_UPDATE, WM_CHAR, WM_DEADCHAR, WM_DESTROY, WM_GETDLGCODE, WM_KEYUP,
    WM_KILLFOCUS, WM_LBUTTONDOWN, WM_SYSCHAR, WM_SYSDEADCHAR, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

const KB: [(&str, Sid); 15] = [
    ("Move", Sid::InputActionMove),
    ("Resize", Sid::InputActionResize),
    ("Close", Sid::InputActionClose),
    ("Minimize", Sid::InputActionMinimize),
    ("Maximize", Sid::InputActionMaximize),
    ("Lower", Sid::InputActionLower),
    ("Roll", Sid::InputActionRoll),
    ("AlwaysOnTop", Sid::InputActionAlwaysOnTop),
    ("Borderless", Sid::InputActionBorderless),
    ("Center", Sid::InputActionCenter),
    ("Center2", Sid::InputActionCenter2),
    ("MaximizeHV", Sid::InputActionMaximizeHV),
    ("MinAllOther", Sid::InputActionMinAllOther),
    ("Menu", Sid::InputActionMenu),
    ("Nothing", Sid::InputActionNothing),
];
const MODKEYS: [(&str, Sid); 13] = [
    ("", Sid::InputActionNothing),
    ("A4 A5", Sid::InputHotkeysAlt),
    ("5B 5C", Sid::InputHotkeysWinkey),
    ("A2 A3", Sid::InputHotkeysCtrl),
    ("A0 A1", Sid::InputHotkeysShift),
    ("A4", Sid::InputHotkeysLeftAlt),
    ("A5", Sid::InputHotkeysRightAlt),
    ("5B", Sid::InputHotkeysLeftWinkey),
    ("5C", Sid::InputHotkeysRightWinkey),
    ("A2", Sid::InputHotkeysLeftCtrl),
    ("A3", Sid::InputHotkeysRightCtrl),
    ("A0", Sid::InputHotkeysLeftShift),
    ("A1", Sid::InputHotkeysRightShift),
];
const HOTKEYS: [(i32, u32); 6] =
    [(IDC_LEFTALT, 0xA4), (IDC_RIGHTALT, 0xA5), (IDC_LEFTWINKEY, 0x5B), (IDC_RIGHTWINKEY, 0x5C), (IDC_LEFTCTRL, 0xA2), (IDC_RIGHTCTRL, 0xA3)];
/// Shortcut modifier checkboxes and their MOD_* bits (MOD_ALT 1, MOD_CONTROL 2, MOD_SHIFT 4, MOD_WIN 8).
const MODS: [(i32, u16); 4] = [(IDC_ALT, 1), (IDC_CONTROL, 2), (IDC_SHIFT, 4), (IDC_WINKEY, 8)];

const OPTS: [Opt; 4] = [
    opt(IDC_SCROLLLOCKSTATE, Bit(0), "Input", "ScrollLockState", "0"),
    opt(IDC_UNIKEYHOLDMENU, Bool, "Input", "UniKeyHoldMenu", "0"),
    opt(IDC_KEYCOMBO, Bool, "Input", "KeyCombo", "0"),
    opt(IDC_USEPTWINDOW, Bool, "KBShortcuts", "UsePtWindow", "0"),
];

const LABELS: [(i32, Sid); 24] = [
    (IDC_KEYBOARD_BOX, Sid::ConfigTabKeyboard),
    (IDC_SCROLLLOCKSTATE, Sid::InputScrollLockState),
    (IDC_UNIKEYHOLDMENU, Sid::InputUniKeyHoldMenu),
    (IDC_HOTKEYS_BOX, Sid::InputHotkeysBox),
    (IDC_MODKEY_H, Sid::InputHotkeysModKey),
    (IDC_ALT, Sid::InputHotkeysAlt),
    (IDC_SHIFT, Sid::InputHotkeysShift),
    (IDC_CONTROL, Sid::InputHotkeysCtrl),
    (IDC_WINKEY, Sid::InputHotkeysWinkey),
    (IDC_SHORTCUTS_H, Sid::InputHotkeysShortcuts),
    (IDC_SHORTCUTS_PICK, Sid::InputHotkeysShortcutsPick),
    (IDC_SHORTCUTS_CLEAR, Sid::InputHotkeysShortcutsClear),
    (IDC_SHORTCUTS_SET, Sid::InputHotkeysShortcutsSet),
    (IDC_USEPTWINDOW, Sid::InputHotkeysUsePtWindow),
    (IDC_LEFTALT, Sid::InputHotkeysLeftAlt),
    (IDC_RIGHTALT, Sid::InputHotkeysRightAlt),
    (IDC_LEFTWINKEY, Sid::InputHotkeysLeftWinkey),
    (IDC_RIGHTWINKEY, Sid::InputHotkeysRightWinkey),
    (IDC_LEFTCTRL, Sid::InputHotkeysLeftCtrl),
    (IDC_RIGHTCTRL, Sid::InputHotkeysRightCtrl),
    (IDC_HOTKEYS_MORE, Sid::InputHotkeysMore),
    (IDC_KEYCOMBO, Sid::InputKeyCombo),
    (IDC_GRABWITHALT_H, Sid::InputGrabWithAlt),
    (IDC_GRABWITHALTB_H, Sid::InputGrabWithAltB),
];

/// The combos of the page: (control, [Input] key, list, default).
const COMBOS: [(i32, &str, &Acts, &str); 3] =
    [(IDC_GRABWITHALT, "GrabWithAlt", &KB, "Nothing"), (IDC_GRABWITHALTB, "GrabWithAltB", &KB, "Nothing"), (IDC_MODKEY, "ModKey", &MODKEYS, "")];

thread_local! {
    static DIRTY: Cell<bool> = const { Cell::new(false) };
    static GEN: Cell<u32> = const { Cell::new(0) };
    /// The pick-keys cover exists (it is destroyed once, whatever ends it).
    static PICKING: Cell<bool> = const { Cell::new(false) };
}

pub fn proc_(d: Dlg, m: DlgMsg) -> isize {
    match m {
        DlgMsg::Init => sheet::loading(|| init(d)),
        DlgMsg::Command { id, code } => command(d, id, code),
        DlgMsg::Notify { code: PSN_SETACTIVE, .. } => sheet::loading(|| {
            enable_rules(d);
            if GEN.get() != lang::generation() {
                relabel(d);
            }
        }),
        DlgMsg::Notify { code: PSN_APPLY, .. } if DIRTY.get() => apply(d),
        _ => {}
    }
    0
}

fn init(d: Dlg) {
    DIRTY.set(false);
    sheet::read_opts(d, &OPTS);
    let hk = super::get("Input", "Hotkeys").unwrap_or_else(|| "A4 A5".into());
    for (id, vk) in HOTKEYS {
        d.check(id, sheet::hex_has(&hk, vk));
    }
    sheet::label(d, &LABELS);
    for (id, key, list, def) in COMBOS {
        sheet::fill_combo(d, id, list, &super::get("Input", key).unwrap_or_else(|| def.to_string()));
    }
    // Every configured shortcut, in file order.
    for line in win::ini_section(&super::ini_path(), "KBShortcuts") {
        let name = line.split_once('=').map_or("", |(k, _)| k.trim());
        if !name.is_empty() && !name.eq_ignore_ascii_case("UsePtWindow") && d.cb_find_exact(IDC_SHORTCUTS_AC, name) < 0 {
            d.cb_add(IDC_SHORTCUTS_AC, name);
        }
    }
    d.cb_set_sel(IDC_SHORTCUTS_AC, 0);
    load_shortcut(d, &d.cb_text(IDC_SHORTCUTS_AC));
    enable_rules(d);
    GEN.set(lang::generation());
}

/// The B (ModKey) action needs a ModKey (as saved in the ini).
fn enable_rules(d: Dlg) {
    let on = !super::get("Input", "ModKey").unwrap_or_default().trim().is_empty();
    d.enable(IDC_GRABWITHALTB_H, on);
    d.enable(IDC_GRABWITHALTB, on);
}

fn relabel(d: Dlg) {
    sheet::label(d, &LABELS);
    for (id, _, list, _) in COMBOS {
        let v = sheet::read_combo(d, id, list);
        sheet::fill_combo(d, id, list, &v);
    }
    GEN.set(lang::generation());
}

fn command(d: Dlg, id: i32, code: u32) {
    // The shortcut editor (IDC_SHORTCUTS..=IDC_SHORTCUTS_CLEAR) writes on Save, not on Apply.
    if !(IDC_SHORTCUTS..=IDC_SHORTCUTS_CLEAR).contains(&id)
        && matches!(code, BN_CLICKED | EN_UPDATE | CBN_SELCHANGE | CBN_EDITCHANGE)
        && sheet::edited(d)
    {
        DIRTY.set(true);
    }
    match (id, code) {
        (IDC_ALT | IDC_WINKEY | IDC_CONTROL | IDC_SHIFT, BN_CLICKED) => d.enable(IDC_SHORTCUTS_SET, true),
        (IDC_SHORTCUTS_VK, EN_UPDATE) => {
            let vk = vk_of(&d.text(IDC_SHORTCUTS_VK));
            d.set_text(IDC_SHORTCUTS, &wui::key_name(key_lparam(vk, wui::scan_code(vk))));
            d.enable(IDC_SHORTCUTS_SET, true);
        }
        (IDC_SHORTCUTS_AC, CBN_SELCHANGE | CBN_EDITCHANGE) => load_shortcut(d, &d.cb_text(IDC_SHORTCUTS_AC)),
        (IDC_SHORTCUTS_SET, BN_CLICKED) => save(d),
        (IDC_SHORTCUTS_PICK, BN_CLICKED) => {
            if let Some(c) = wui::create_pick_window(d) {
                PICKING.set(true);
                d.enable_children(false);
                wui::enable_window(c, true);
                wui::set_focus(c);
            }
        }
        (IDC_SHORTCUTS_CLEAR, BN_CLICKED) => {
            for (id, _) in MODS {
                d.check(id, false);
            }
            d.set_text(IDC_SHORTCUTS_VK, "");
            d.enable(IDC_SHORTCUTS_SET, true);
        }
        (IDC_ADVANCEDBT_AC, BN_CLICKED) => {
            if let Some(s) = super::action_dlg::run(d).filter(|s| !s.is_empty()) {
                let mut i = d.cb_find_exact(IDC_SHORTCUTS_AC, &s);
                if i < 0 {
                    i = d.cb_add(IDC_SHORTCUTS_AC, &s);
                }
                d.cb_set_sel(IDC_SHORTCUTS_AC, i);
                load_shortcut(d, &s);
                d.focus(IDC_SHORTCUTS_AC);
            }
        }
        _ => {}
    }
}

/// Shows `[KBShortcuts] name` (vk | mods << 8) in the editor.
fn load_shortcut(d: Dlg, name: &str) {
    let w = super::get("KBShortcuts", name.trim()).map_or(0, |v| strtoi(&v)) as u16;
    d.set_text(IDC_SHORTCUTS_VK, &format!("{:X}", w & 0xFF));
    for (id, bit) in MODS {
        d.check(id, w >> 8 & bit != 0);
    }
    d.enable(IDC_SHORTCUTS_SET, false);
}

/// Writes the edited shortcut at once (0 deletes it), then applies the page (C APPLY_ALL).
fn save(d: Dlg) {
    let mods = MODS.iter().filter(|m| d.checked(m.0)).fold(0, |a, m| a | m.1);
    let w = u16::from(vk_of(&d.text(IDC_SHORTCUTS_VK))) | mods << 8;
    let name = d.text(IDC_SHORTCUTS_AC);
    let name = &canonical(name.trim());
    if !name.is_empty() {
        // The profile API keeps the first matching key's spelling: drop a miscased `maximize` key first.
        let old = win::ini_section(&super::ini_path(), "KBShortcuts").into_iter().find_map(|l| l.split_once('=').map(|(k, _)| k.trim().to_string()).filter(|k| k.eq_ignore_ascii_case(name)));
        if old.is_some_and(|k| k != *name) {
            super::write("KBShortcuts", name, None);
        }
        super::write("KBShortcuts", name, (w != 0).then(|| w.to_string()).as_deref());
        if d.cb_find_exact(IDC_SHORTCUTS_AC, name) < 0 {
            d.cb_add(IDC_SHORTCUTS_AC, name);
        }
    }
    d.enable(IDC_SHORTCUTS_SET, false);
    d.focus(IDC_SHORTCUTS_AC);
    apply(d);
}

fn apply(d: Dlg) {
    DIRTY.set(false);
    for (id, key, list, _) in COMBOS {
        super::write("Input", key, Some(&sheet::read_combo(d, id, list)));
    }
    sheet::write_opts(d, &OPTS);
    let mut hk = super::get("Input", "Hotkeys").unwrap_or_else(|| "A4 A5".into());
    for (id, vk) in HOTKEYS {
        hk = sheet::hex_set(&hk, vk, d.checked(id));
    }
    super::write("Input", "Hotkeys", Some(&hk));
    super::reload();
}

/// The pick-keys cover: the next key-up of a non-modifier key (Alt
/// combinations too: WM_SYSKEYUP, C ignored it) becomes the shortcut, with
/// the modifiers held at that moment; a click or losing the focus cancels.
pub(crate) fn pick_on_message(h: Hwnd, msg: u32, wp: usize) -> Option<isize> {
    match msg {
        WM_GETDLGCODE => Some(DLGC_WANTALLKEYS as isize), // Tab, Enter, Esc reach us too
        WM_KEYUP | WM_SYSKEYUP => {
            let vk = wp as u8;
            if !is_modifier(vk) {
                let p = Dlg(win::parent(h));
                p.set_text(IDC_SHORTCUTS_VK, &format!("{vk:X}"));
                let down = |k: u16| win::key_state(k as u8) & 0x8000 != 0;
                p.check(IDC_SHIFT, down(VK_SHIFT));
                p.check(IDC_CONTROL, down(VK_CONTROL));
                p.check(IDC_WINKEY, down(VK_LWIN) || down(VK_RWIN));
                p.check(IDC_ALT, down(VK_MENU));
                end_pick(h);
            }
            Some(0)
        }
        // Swallowed so the sheet does not enter menu mode or beep.
        WM_CHAR | WM_DEADCHAR | WM_SYSKEYDOWN | WM_SYSCHAR | WM_SYSDEADCHAR => Some(0),
        WM_LBUTTONDOWN | WM_KILLFOCUS => {
            end_pick(h);
            Some(0)
        }
        WM_DESTROY => {
            PICKING.set(false);
            let p = Dlg(win::parent(h));
            p.enable_children(true);
            enable_rules(p);
            p.enable(IDC_SHORTCUTS_SET, true);
            p.focus(IDC_SHORTCUTS_SET);
            Some(0)
        }
        _ => None,
    }
}

fn end_pick(h: Hwnd) {
    if PICKING.replace(false) {
        wui::destroy_window(h);
    }
}

fn is_modifier(vk: u8) -> bool {
    [VK_CONTROL, VK_LCONTROL, VK_RCONTROL, VK_SHIFT, VK_LSHIFT, VK_RSHIFT, VK_MENU, VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN].contains(&u16::from(vk))
}

/// `maximize_2` -> `Maximize_2`: Action::parse needs the exact name; unknown names are kept.
fn canonical(name: &str) -> String {
    let (base, rest) = name.split_at(name.find('_').unwrap_or(name.len()));
    crate::action::NAMES.iter().find(|n| n.eq_ignore_ascii_case(base)).map_or_else(|| name.to_string(), |n| format!("{n}{rest}"))
}

/// The VK edit: up to two hex digits (C read 2 chars); bad text is 0.
fn vk_of(text: &str) -> u8 {
    let t = text.trim();
    u8::from_str_radix(t.get(..2).unwrap_or(t), 16).unwrap_or(0)
}

/// GetKeyNameTextW lParam for `vk`: scan code, plus the extended bit for the
/// keys that need it (arrows would read as numpad keys otherwise).
fn key_lparam(vk: u8, scan: u32) -> i32 {
    let v = u16::from(vk);
    let ext = (VK_PRIOR..=VK_DOWN).contains(&v) || [VK_INSERT, VK_DELETE, VK_LWIN, VK_RWIN, VK_APPS, VK_DIVIDE, VK_NUMLOCK, VK_RCONTROL, VK_RMENU].contains(&v);
    ((scan & 0x1FF) << 16 | u32::from(ext) << 24) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_words() {
        // Ctrl+Alt+F4: vk 0x73, MOD_ALT | MOD_CONTROL.
        let mods = 1 | 2;
        assert_eq!(u16::from(vk_of("73")) | mods << 8, 883);
        // dni example 2644 = 'T' + Ctrl + Win.
        let w: u16 = 2644;
        assert_eq!(w & 0xFF, 0x54);
        assert_eq!(MODS.iter().filter(|m| w >> 8 & m.1 != 0).map(|m| m.0).collect::<Vec<_>>(), [IDC_CONTROL, IDC_WINKEY]);
        assert_eq!(vk_of("1b2"), 0x1B);
        assert_eq!(vk_of(""), 0);
        assert_eq!(vk_of("zz"), 0);
        assert_eq!((canonical("maximize"), canonical("step_L_10"), canonical("Shrt5"), canonical("")), ("Maximize".into(), "Step_L_10".into(), "Shrt5".into(), String::new()));
    }

    #[test]
    fn key_name_params() {
        assert_eq!(key_lparam(0x25, 0x4B), 0x4B << 16 | 1 << 24); // Left arrow: extended
        assert_eq!(key_lparam(0x41, 0x1E), 0x1E << 16); // 'A'
        assert!(is_modifier(0xA4) && !is_modifier(0x73));
    }
}
